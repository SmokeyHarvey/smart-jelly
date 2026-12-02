//! Push notifications for the paired phones. Tasks and Jelly's questions live on this Mac, so
//! this is where a new one is noticed: something newly ready for the
//! person's OK, or a new question for them, as the phone's Tasks shows them
//! (`phone::answer("home")`). A question is Dream's, or Jelly's own about
//! how something away from the screen went (`checkin.rs`), which the notch
//! is the only other place for. Each new one goes to the line as a "notify"
//! frame; the line object pushes it to the phones that turned push on, and
//! keeps it to one push per event (jellysync-proxy push_store.ts). Agents'
//! own jobs are pushed from the Worker, where they run.
//!
//! What was already there when this first runs is not pushed: only what
//! arrives after. The Mac app has no quiet hours of its own to respect.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

/// Task id (with its kind) -> when this Mac first saw it waiting.
const SEEN_KEY: &str = "phone_push_seen";
/// A change is looked at after this, so a burst of changes is one look.
const SETTLE_S: u64 = 30;

static WAITING: AtomicBool = AtomicBool::new(false);

/// Something may have changed (a task, Dream's work, an agent): one look
/// soon, off the caller's thread. Never waits on anything here.
pub fn soon(app: &AppHandle) {
    if WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(SETTLE_S)).await;
        WAITING.store(false, Ordering::SeqCst);
        check(&app).await;
    });
}

async fn check(app: &AppHandle) {
    if !crate::line::line_socket_open() {
        return;
    }
    let a = app.clone();
    let (on, seen_raw) = match tauri::async_runtime::spawn_blocking(move || {
        let storage = a.state::<Storage>();
        (crate::features::enabled(&storage, "phone"), storage.get_string_setting(SEEN_KEY, ""))
    })
    .await
    {
        Ok(v) => v,
        Err(_) => return,
    };
    if !on {
        return;
    }
    let home: Value = serde_json::from_str(&crate::phone::answer(app, "home", &json!({})).await).unwrap_or(Value::Null);
    if home.get("error").is_some() || !home.is_object() {
        return;
    }
    let first = seen_raw.is_empty();
    let seen: HashMap<String, i64> = serde_json::from_str(&seen_raw).unwrap_or_default();
    let (events, next) = new_events(&home, &seen, crate::jobs::now_ms());
    // The first look only learns what is already waiting. Otherwise what
    // was seen is kept only once the phone was actually told: a push sent
    // into a dropped socket was marked seen and never sent again
    // (found 2026-11-27).
    if !first && !events.is_empty() {
        if !crate::line::send_frame_public(json!({ "type": "notify", "events": events })) {
            println!("[phone-push] {} new for the phone, not sent: the line is down; tried again on its return", events.len());
            return;
        }
        println!("[phone-push] {} new for the phone", events.len());
    }
    let a = app.clone();
    let saved = serde_json::to_string(&next).unwrap_or_default();
    let _ = tauri::async_runtime::spawn_blocking(move || a.state::<Storage>().set_string_setting(SEEN_KEY, &saved)).await;
}

fn clip(s: &str, n: usize) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(n).collect()
}

/// Kept with the seen items once done tasks have been looked at.
const DONE_LEARNED: &str = "done:*";

/// Pure, for the tests: the events for what waits now and was not waiting
/// at the last look, and what to remember. An item that leaves and comes
/// back later is new again.
pub fn new_events(home: &Value, seen: &HashMap<String, i64>, now: i64) -> (Vec<Value>, HashMap<String, i64>) {
    let mut events = Vec::new();
    let mut next = HashMap::new();
    // Done tasks were not looked at before 2026-11-27: the first look at
    // them only learns what is already done, as the first look of all does.
    let learning_done = !seen.contains_key(DONE_LEARNED);
    if home.get("done").is_some_and(|d| d.is_array()) {
        next.insert(DONE_LEARNED.to_string(), now);
    }
    // A task Jelly or an agent finished, with the proof it closed on, is
    // pushed once too; one the person closed themself has no proof and
    // is not.
    for (list, kind) in [("ready", "ok"), ("input", "input"), ("done", "done")] {
        for it in home.get(list).and_then(|v| v.as_array()).into_iter().flatten() {
            let Some(id) = it.get("task_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else { continue };
            if kind == "done" && it.get("sub").and_then(|v| v.as_str()).is_none_or(|s| s.trim().is_empty()) {
                continue;
            }
            let key = format!("{kind}:{id}");
            if next.contains_key(&key) {
                continue;
            }
            // An agent's own work (its job waiting for the person's OK, its
            // question, its job done) is pushed where it runs, on the
            // server, under the job's own key; pushing it from here too sent
            // the same thing twice under two keys (found 2026-11-27).
            // Remembered, so it isn't pushed later either.
            let agents_own = it.get("agent_id").and_then(|v| v.as_str()).is_some_and(|a| !a.is_empty());
            // Work that ended unfinished is listed, and is not an approval
            // to push to the phone as one.
            let agents_own = agents_own || it.pointer("/work/state").and_then(|v| v.as_str()) == Some("stopped");
            let since = match seen.get(&key) {
                Some(at) => *at,
                None if kind == "done" && learning_done => now,
                None if agents_own => now,
                None => {
                    let mut e = json!({
                        "key": format!("task:{id}:{kind}:{now}"),
                        "kind": kind,
                        "id": id,
                        "title": clip(it.get("title").and_then(|v| v.as_str()).unwrap_or(""), 80),
                    });
                    if let Some(a) = it.get("agent_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        e["agent_id"] = json!(a);
                    }
                    events.push(e);
                    now
                }
            };
            next.insert(key, since);
        }
    }
    (events, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_jelly_finished_is_pushed_once_and_one_they_closed_is_not() {
        let at = |done: Value| json!({ "ready": [], "input": [], "done": done });
        // Already done before this was looked at: learned, not pushed.
        let (ev, seen) = new_events(&at(json!([{ "task_id": "d0", "title": "Old", "sub": "Sent" }])), &HashMap::new(), 1);
        assert!(ev.is_empty());
        let (ev, seen) = new_events(&at(json!([{ "task_id": "d1", "title": "Send the deck", "sub": "Sent in Gmail" }, { "task_id": "d2", "title": "Mine", "sub": "" }])), &seen, 2);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["kind"], "done");
        assert_eq!(ev[0]["id"], "d1");
        let (ev, _) = new_events(&at(json!([{ "task_id": "d1", "title": "Send the deck", "sub": "Sent in Gmail" }])), &seen, 3);
        assert!(ev.is_empty());
    }

    fn home(ready: &[(&str, Option<&str>)], input: &[&str]) -> Value {
        json!({
            "ready": ready.iter().map(|(id, a)| json!({ "task_id": id, "title": format!("Task  {id}\n"), "agent_id": a })).collect::<Vec<_>>(),
            "input": input.iter().map(|id| json!({ "task_id": id, "title": "A question" })).collect::<Vec<_>>(),
            "working": [], "fresh": [], "agents": [], "live": [],
        })
    }

    #[test]
    fn only_what_newly_waits_is_pushed_once() {
        let (ev, seen) = new_events(&home(&[("t1", None)], &[]), &HashMap::new(), 100);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["kind"], "ok");
        assert_eq!(ev[0]["key"], "task:t1:ok:100");
        assert_eq!(ev[0]["title"], "Task t1");
        assert!(ev[0].get("agent_id").is_none());
        // Still waiting: nothing new.
        let (ev, seen) = new_events(&home(&[("t1", None)], &["q1"]), &seen, 200);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["kind"], "input");
        assert_eq!(seen.get("ok:t1"), Some(&100));
        // Gone, then back later: new again, with a new key.
        let (_, seen) = new_events(&home(&[], &["q1"]), &seen, 300);
        let (ev, seen) = new_events(&home(&[("t1", None)], &["q1"]), &seen, 400);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["key"], "task:t1:ok:400");
        // An agent's own job waiting for their OK is pushed by the server,
        // under the job's key: not again from here, now or later.
        let (ev, seen) = new_events(&home(&[("t1", None), ("t2", Some("ag"))], &["q1"]), &seen, 500);
        assert!(ev.is_empty());
        assert_eq!(seen.get("ok:t2"), Some(&500));
        let (ev, _) = new_events(&home(&[("t1", None), ("t2", Some("ag"))], &["q1"]), &seen, 600);
        assert!(ev.is_empty());
    }

    /// What the phone's own Tasks answer holds is what is pushed: Jelly's
    /// question about how something away from the screen went goes out once,
    /// with the loop it is about, so a tap opens that loop.
    #[test]
    fn a_new_question_from_jelly_is_pushed_once_with_its_loop() {
        use crate::loop_owner::LoopState;
        let s = crate::storage::Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let t = s.insert_task("Meet Sinead for coffee", None, None, "WhatsApp", Some("Sinead Bhatt"), "[You] see you at 11", Some(now - 3_600_000), None, "high", None);
        s.save_checkin_judgement(&t.id, true, "Coffee with Sinead?", "Back from coffee?", "How did coffee with Sinead go?", now - 3_600_000, now);
        let states = vec![LoopState { task_id: t.id.clone(), state: "open", owner: None, why: None, app: None, did_not_finish: None, ..Default::default() }];
        let view = |asked: &[crate::storage::CheckIn]| serde_json::to_value(crate::phone::home_view(&s.list_tasks(), &states, &[], &[], asked, &HashMap::new(), now)).unwrap();
        // Nothing is asked yet: the first look has only an open loop to learn.
        let (ev, seen) = new_events(&view(&[]), &HashMap::new(), now);
        // (Only the note that done tasks were looked at is kept.)
        assert!(ev.is_empty() && seen.keys().all(|k| k == DONE_LEARNED), "{seen:?}");
        s.set_checkin_state(&t.id, "ready");
        let home = view(&s.list_checkins_open(now));
        let (ev, seen) = new_events(&home, &seen, now);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0]["kind"], "input");
        assert_eq!(ev[0]["id"], t.id);
        assert_eq!(ev[0]["title"], "Meet Sinead for coffee");
        // Still unanswered at the next look: not asked again.
        assert!(new_events(&home, &seen, now + 60_000).0.is_empty());
    }

    #[test]
    fn nothing_from_an_answer_that_is_not_the_phone_home() {
        let (ev, seen) = new_events(&json!({ "error": "asleep" }), &HashMap::new(), 1);
        assert!(ev.is_empty() && seen.is_empty());
    }
}

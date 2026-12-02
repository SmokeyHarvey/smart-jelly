//! The reconciliation pass: what a daily "dreaming" step does for the
//! world model.
//!
//! Three things, in order of what was most wrong:
//!
//! 1. **Read episodes and meetings into the world model.** The digest
//!    only ever ran on chat threads (`KIND_WORLD_DIGEST` is queued with a
//!    `conversation_id` and nothing else), so the world model knew only
//!    who the reader messaged. A week in an editor, a document read end
//!    to end, a call with three people -- none of it reached the graph.
//!    That is the single reason Memory reads thin: it was built from a
//!    tenth of what was observed.
//! 2. **Generalise sightings into tastes.** `leisure_sightings` records
//!    what happened. Several of them, read together, support a taste;
//!    one never does. The inference lives here and nowhere else.
//! 3. **Prune.** An `informational` status is news for a day and noise
//!    for a month.
//!
//! Each source is read once (`world_digested`), so this is cheap when
//! idle: a few indexed reads and no model call.

use tauri::{AppHandle, Manager};

use crate::storage::{FactSource, Storage};

/// Episodes read per pass. Bounded so a backfill cannot run one pass for
/// an hour; the rest are picked up on the next tick.
const EPISODES_PER_PASS: i64 = 8;
const MEETINGS_PER_PASS: usize = 4;

/// Tastes are re-derived at most this often. They change slowly, and the
/// call reads the whole sightings list each time.
const TASTES_EVERY_MS: i64 = 86_400_000;

/// An `informational` status older than this is cleared.
const STALE_STATUS_MS: i64 = 14 * 86_400_000;

/// A workstream untouched for this long is dormant, not done.
const DORMANT_AFTER_MS: i64 = 14 * 86_400_000;

/// Episodes attached to workstreams per pass.
const STREAM_EPISODES_PER_PASS: i64 = 40;

pub fn enqueue(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let payload = serde_json::json!({});
    if storage.has_queued_job(crate::jobs::KIND_RECONCILE_WORLD, &payload.to_string()) {
        return;
    }
    storage.enqueue_job(crate::jobs::KIND_RECONCILE_WORLD, &payload, None);
}

/// Returns how many sources were read into the world model.
pub fn run_now(app: &AppHandle) -> Result<usize, String> {
    let storage = app.state::<Storage>();
    let mut read = 0usize;

    for e in storage.undigested_episodes(EPISODES_PER_PASS) {
        let mut material = format!("ACTIVITY: {} [{}]\n", e.title, e.activity);
        if let Some(s) = &e.subject {
            material.push_str(&format!("SUBJECT: {s}\n"));
        }
        if !e.apps.is_empty() {
            material.push_str(&format!("IN: {}\n", e.apps.join(", ")));
        }
        if let Some(s) = &e.summary {
            material.push_str(&format!("WHAT HAPPENED: {s}\n"));
        }
        let app_name = e.apps.first().cloned().unwrap_or_else(|| "Screen".to_string());
        digest_into_world(&storage, &material, &app_name, "episode")?;
        storage.mark_world_digested("episode", &e.id);
        read += 1;
    }

    for m in storage.undigested_meetings(MEETINGS_PER_PASS) {
        let title = m.title.clone().unwrap_or_else(|| m.service.clone());
        let mut material = format!("MEETING: {title}\n");
        if !m.participants.is_empty() {
            material.push_str(&format!("WITH: {}\n", m.participants.join(", ")));
        }
        if let Some(s) = &m.summary {
            material.push_str(&format!("WHAT WAS SAID AND DECIDED:\n{s}\n"));
        }
        digest_into_world(&storage, &material, &m.service, "meeting")?;
        storage.mark_world_digested("meeting", &m.id);
        read += 1;
    }

    let streams = derive_workstreams(&storage);
    if streams > 0 {
        println!("[world] {streams} episode(s) attached to workstreams");
    }

    maybe_generalise_tastes(&storage)?;

    // Forgetting. Streams nobody has touched go dormant; edges that have
    // faded past recovery are pruned. Both are what a memory does on its
    // own, not decisions anyone makes.
    let now = crate::jobs::now_ms();
    storage.age_workstreams(now - DORMANT_AFTER_MS);
    let pruned = storage.prune_forgotten_edges(now);
    if pruned > 0 {
        println!("[world] forgot {pruned} faded edge(s)");
    }

    let cleared = storage.expire_stale_informational_statuses(crate::jobs::now_ms() - STALE_STATUS_MS);
    if cleared > 0 {
        println!("[world] cleared {cleared} stale informational status(es)");
    }
    Ok(read)
}

/// Turns unattached episodes into workstreams and the edges around them.
///
/// Deterministic and free: no model call. Title similarity clusters
/// episodes into streams; the meeting an episode was, and the people in
/// that meeting, become edges from the stream; people who were in the
/// same meeting become edges to each other; open tasks whose description
/// reads like the stream's title attach to it. Every re-observation
/// reinforces the edge, which is the whole mechanism by which a
/// relationship becomes strong: not a label anyone assigned, but the
/// same two things showing up together, again.
fn derive_workstreams(storage: &Storage) -> usize {
    let mut attached = 0usize;
    let open_tasks: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
    for e in storage.episodes_without_workstream(STREAM_EPISODES_PER_PASS) {
        let at = e.ended_at;
        let ws = storage.find_or_create_workstream(&e.title, at);
        storage.touch_workstream(&ws, at, e.duration_minutes);
        storage.reinforce_edge(("workstream", &ws), ("episode", &e.id), "contains", at, 1.0);
        storage.reinforce_edge(("me", "me"), ("workstream", &ws), "worked on", at, 1.0);

        if let Some(mid) = e.meeting_id.as_deref() {
            storage.reinforce_edge(("workstream", &ws), ("meeting", mid), "held", at, 1.0);
            let participants: Vec<String> = storage
                .meeting_participants(mid)
                .into_iter()
                .filter_map(|name| storage.find_person_by_name(&name))
                .collect();
            for pid in &participants {
                storage.reinforce_edge(("workstream", &ws), ("person", pid), "involves", at, 1.0);
                storage.reinforce_edge(("meeting", mid), ("person", pid), "attended by", at, 1.0);
                storage.reinforce_edge(("me", "me"), ("person", pid), "worked with", at, 1.0);
            }
            // Working relations: two people in the same call, about the
            // same stream. Undirected, so stored once with the ids in a
            // fixed order.
            for (i, a) in participants.iter().enumerate() {
                for b in participants.iter().skip(i + 1) {
                    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                    storage.reinforce_edge(("person", lo), ("person", hi), "works with", at, 1.0);
                }
            }
        }

        for t in &open_tasks {
            if Storage::descriptions_are_similar(&t.description, &e.title) {
                storage.reinforce_edge(("workstream", &ws), ("task", &t.id), "tracks", at, 1.0);
                if let Some(pid) = t.contact.as_deref().and_then(|c| storage.find_person_by_name(c)) {
                    storage.reinforce_edge(("workstream", &ws), ("person", &pid), "involves", at, 1.0);
                }
            }
        }
        attached += 1;
    }
    attached
}

/// Dates the end of facts the digest found had ended. Shared by the chat
/// digest and the episode/meeting digest so a retirement means the same
/// thing whichever source said it.
pub fn apply_retirements(storage: &Storage, retired: &[crate::deliberation::RetiredFact], at: i64) {
    for r in retired {
        let Some(pid) = storage.find_person_by_name(&r.person) else { continue };
        if storage.retire_person_fact_observed(&pid, &r.fact_type, &r.value, at) {
            println!("[world] retired {}'s {} = {:?} -- the record says it ended", r.person, r.fact_type, r.value);
        }
    }
}

/// The same path a chat digest takes -- same prompt, same KNOWN block,
/// same upsert -- so an entity learned from a meeting revises the one
/// learned from a chat rather than sitting beside it.
fn digest_into_world(storage: &Storage, material: &str, app_name: &str, origin: &str) -> Result<(), String> {
    let words: Vec<String> = material
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() > 2)
        .map(|w| w.to_string())
        .collect();
    let known: String = storage
        .world_entities_for(&words, 8)
        .iter()
        .map(|e| {
            let status = e.status.as_deref().unwrap_or("no pending status");
            match &e.relation {
                Some(rel) => format!("- {} ({}): {} [{}] [relation to user: {}]", e.name, e.kind, e.summary, status, rel),
                None => format!("- {} ({}): {} [{}]", e.name, e.kind, e.summary, status),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let known = if known.is_empty() { "(none yet)".to_string() } else { known };
    let (updates, retired) = crate::deliberation::digest_world_full(&known, material).map_err(|e| e.0)?;
    apply_retirements(storage, &retired, crate::jobs::now_ms());
    for u in updates {
        storage.upsert_world_entity(
            &u.name,
            &u.kind,
            &u.summary,
            u.status.as_deref(),
            u.status_kind.as_deref(),
            u.status_until,
            u.relation_to_user.as_deref(),
            &u.facts,
            // No conversation: `counterparty_of_conversation` returns None
            // for an empty id, so nothing is mis-attributed to a thread.
            &FactSource { conversation_id: "", app_name, excerpt: material, origin },
        );
    }
    Ok(())
}

/// Writes tastes as `preference` entities, at most once a day, and only
/// when there is enough to generalise from.
fn maybe_generalise_tastes(storage: &Storage) -> Result<(), String> {
    if !storage.get_bool_setting("record_leisure", true) {
        return Ok(());
    }
    let last = storage.get_string_setting("tastes_generalised_at", "0").parse::<i64>().unwrap_or(0);
    let now = crate::jobs::now_ms();
    if now - last < TASTES_EVERY_MS {
        return Ok(());
    }
    let sightings = storage.leisure_sightings(30);
    // Fewer than three distinct things is not a pattern, whatever the
    // counts. Recorded as done anyway, so this is not retried every tick.
    if sightings.len() < 3 {
        storage.set_string_setting("tastes_generalised_at", &now.to_string());
        return Ok(());
    }
    let listed = sightings
        .iter()
        .map(|(subject, context, count, last)| {
            format!("- {subject} ({context}) seen on {count} day{}, last {}", if *count == 1 { "" } else { "s" }, crate::episodes::clock_date(*last))
        })
        .collect::<Vec<_>>()
        .join("\n");
    let raw = crate::deliberation::generalize_tastes(&listed).map_err(|e| e.0)?;
    let tastes = distinct_tastes(crate::deliberation::parse_tastes(&raw));
    for (name, summary) in &tastes {
        storage.upsert_world_entity(
            name,
            "preference",
            summary,
            None,
            None,
            None,
            None,
            &[],
            &FactSource { conversation_id: "", app_name: "Leisure", excerpt: &listed, origin: "episode" },
        );
    }
    if !tastes.is_empty() {
        println!("[world] {} taste(s) generalised from {} sighting(s)", tastes.len(), sightings.len());
    }
    storage.set_string_setting("tastes_generalised_at", &now.to_string());
    Ok(())
}

/// One piece of evidence, one taste. The model returned "Coolio" and
/// "Coolio's music" from the same single sighting, with the same summary
/// word for word (2026-09-29); a taste citing what an earlier one already
/// cites is the same taste named twice.
fn distinct_tastes(tastes: Vec<(String, String)>) -> Vec<(String, String)> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for (name, summary) in tastes {
        let evidence = summary.trim().to_lowercase();
        if seen.contains(&evidence) {
            continue;
        }
        seen.push(evidence);
        out.push((name, summary));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::distinct_tastes;
    use crate::deliberation::parse_tastes;
    use crate::storage::Storage;

    #[test]
    fn tastes_parse_and_junk_is_dropped() {
        let raw = r#"{"tastes":[
            {"name":"Hindi thrillers","summary":"Three thrillers in Hindi across September."},
            {"name":"","summary":"nameless"},
            {"name":"x","summary":""},
            {"name":"an anxious person who watches too much at night and should probably stop","summary":"y"}
        ]}"#;
        let got = parse_tastes(raw);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0, "Hindi thrillers");
        assert!(parse_tastes("nope").is_empty());
        assert!(parse_tastes(r#"{"tastes":"soon"}"#).is_empty());
    }

    #[test]
    fn one_piece_of_evidence_makes_one_taste() {
        let got = distinct_tastes(vec![
            ("Coolio".into(), "Watched the “Gangsta’s Paradise” music video twice.".into()),
            ("Coolio's music".into(), "watched the “Gangsta’s Paradise” music video twice. ".into()),
            ("Hindi thrillers".into(), "Three thrillers in Hindi across September.".into()),
        ]);
        assert_eq!(got.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), vec!["Coolio", "Hindi thrillers"]);
    }

    #[test]
    fn a_source_is_read_into_the_world_model_once() {
        // The whole point of the ledger: an episode read today must not
        // be paid for again tomorrow.
        let storage = Storage::in_memory_for_tests();
        let now = crate::jobs::now_ms();
        let id = storage.insert_episode(now - 3_600_000, now - 1_800_000, "Reviewing the wallet contract", "work", None, &["Code".to_string()], Some("Read the transfer flow end to end."), None);
        assert_eq!(storage.undigested_episodes(10).len(), 1);
        storage.mark_world_digested("episode", &id);
        assert!(storage.undigested_episodes(10).is_empty());
        // Leisure never goes through the entity digest.
        storage.insert_episode(now - 900_000, now - 600_000, "Watching a film", "leisure", Some("Life of Pi"), &[], Some("x"), None);
        assert!(storage.undigested_episodes(10).is_empty());
    }

}

#[cfg(test)]
mod retirement_tests {
    use crate::deliberation::parse_retired;

    #[test]
    fn a_retirement_must_be_grounded_in_what_the_model_read() {
        let known = "- Jordan (person): engineer [no pending status] [relation to user: colleague]\n  employer: Acme";
        let text = "Jordan said she left Acme in March and joined Stripe.";
        let v: serde_json::Value = serde_json::from_str(r#"{"entities":[],"retired":[
            {"person":"Jordan","type":"employer","value":"Acme"},
            {"person":"Jordan","type":"employer","value":"Globex"},
            {"person":"Jordan","type":"relation","value":"colleague"},
            {"person":"Nobody","type":"role","value":"engineer"}
        ]}"#).unwrap();
        let got = parse_retired(&v, known, text);
        assert_eq!(got.len(), 1, "only the grounded, non-relation retirement survives: {got:?}");
        assert_eq!(got[0].value, "Acme");
        assert_eq!(got[0].fact_type, "employer");
    }
}

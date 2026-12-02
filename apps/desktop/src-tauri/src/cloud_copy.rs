//! The cloud copy, apart from Jelly on iMessage, and the person's context for
//! cloud work. Sealed with the data key, wrapped as before
//! (`line::snapshot`, `line::sync_now`), in five parts: about you, people,
//! tasks, context (how you work, meetings and calls, notes, what they are
//! working on) and skills, each skill its own record; plus the phone's
//! task lists while a phone is paired. While this Mac is on, Jelly reads
//! from it first; the copy is for when it is off.
//!
//! When it goes up: with the new plans on, on a paid plan, the switch on (`line_cloud`, default on) and signed in, whether
//! or not iMessage is set up; with them off, as before (iMessage's line,
//! its socket and the switch). Forgetting a memory sends it again soon.
//!
//! The commands are for the Privacy & permissions card and its "See what's
//! in the cloud" view.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::line::{SyncCounts, CLOUD_KEY, COUNTS_KEY, SYNCED_AT_KEY};
use crate::storage::Storage;

const OFFLINE: &str = "Smart Jelly couldn't reach the internet just now. Try again in a moment.";
const DIDNT: &str = "That didn't work just now. Try again in a moment.";
/// What a free plan is told while the new plans are on.
const PAID_ONLY: &str = "Keeping a copy in the cloud comes with a paid plan.";
/// How long the plan's answer is trusted before it is asked again.
const PLAN_FOR_MS: i64 = 60 * 60_000;
/// A forget waits this long for more before the copy goes up again.
const SOON_S: u64 = 20;
/// Skills: at most this many (newest first), each cut to this many
/// characters (the Worker's cloud_skills.ts takes no more).
const SKILLS_MAX: usize = 300;
const SKILL_MAX_CHARS: usize = 12_000;
/// Each skill's fingerprint as last sent, by key, so only changed ones go.
const SKILL_SENT_KEY: &str = "cloud_skill_sent";

fn base() -> String {
    format!("{}/v1/cloud-copy", crate::backend::proxy_base_public())
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build().unwrap_or_default()
}

// ---- the gate ---------------------------------------------------------------------------

/// The plan's last answer: paid, and when it was asked.
static PAID: Mutex<Option<(bool, i64)>> = Mutex::new(None);

/// Whether this account is on a paid plan, asked at most hourly. Unknown
/// (no answer yet) is not paid.
async fn paid() -> bool {
    let now = crate::jobs::now_ms();
    if let Some((p, at)) = *PAID.lock().unwrap() {
        if now - at < PLAN_FOR_MS {
            return p;
        }
    }
    let Some(token) = crate::backend::session_token() else { return false };
    let asked = async {
        let res = client().get(format!("{}/plan", base())).bearer_auth(token).send().await.ok()?;
        if !res.status().is_success() {
            return None;
        }
        res.json::<serde_json::Value>().await.ok()?.get("paid").and_then(|v| v.as_bool())
    }
    .await;
    let mut kept = PAID.lock().unwrap();
    match asked {
        Some(p) => {
            *kept = Some((p, now));
            p
        }
        None => kept.map(|(p, _)| p).unwrap_or(false),
    }
}

/// Whether the copy may go up now: the switch on and signed in; with the
/// new plans on, a paid plan or iMessage's line as before; with them off,
/// as before.
pub async fn may_sync(app: &AppHandle) -> bool {
    crate::line::cloud_on(&app.state::<Storage>()) && may_sync_if_on(app).await
}

/// Whether it may go up were the switch on.
async fn may_sync_if_on(app: &AppHandle) -> bool {
    let (new_plans, line_way) = {
        let storage = app.state::<Storage>();
        (crate::features::enabled(&storage, "new_plans"), crate::features::enabled(&storage, "line") && crate::line::socket_running())
    };
    if crate::backend::session_token().is_none() {
        return false;
    }
    if !new_plans {
        return line_way;
    }
    line_way || paid().await
}

/// The data key, wrapped to this build's wrap key as for iMessage and agents
/// (`line::wrap`), for a person who never linked iMessage or made an agent:
/// without it the server can't take the copy.
pub async fn hand_over_key(app: &AppHandle) -> Result<(), String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let public = crate::line::wrap_public().ok_or("The cloud copy isn't set up for this build yet.")?;
    let key = tauri::async_runtime::spawn_blocking(crate::line::data_key).await.map_err(|_| DIDNT.to_string())??;
    let body = serde_json::json!({ "wrapped_key": crate::line::wrap(&key, &public), "app_version": app.package_info().version.to_string() });
    let res = client().post(format!("{}/key", base())).bearer_auth(token).json(&body).send().await.map_err(|e| {
        println!("[cloud-copy] key: {e}");
        OFFLINE.to_string()
    })?;
    if !res.status().is_success() {
        println!("[cloud-copy] key refused: {}", res.status());
        return Err(DIDNT.into());
    }
    println!("[cloud-copy] sealing key handed over");
    Ok(())
}

// ---- the phone's task lists -------------------------------------------------------------

/// The phone's Tasks and Agents as this Mac answers them now (phone.rs
/// `home`), and each code change waiting with the task it is for, as JSON;
/// empty with no phone paired or the phone switched off. With the count of
/// tasks, for the card.
pub async fn phone_home(app: &AppHandle) -> (String, usize) {
    let paired = {
        let storage = app.state::<Storage>();
        crate::features::enabled(&storage, "phone") && !crate::phone_e2e::devices(&storage).is_empty()
    };
    if !paired {
        return (String::new(), 0);
    }
    let Ok(home) = crate::phone::home(app).await else { return (String::new(), 0) };
    let count = ["ready", "input", "working", "fresh"].iter().map(|k| home.get(*k).and_then(|v| v.as_array()).map_or(0, |a| a.len())).sum();
    let ids: Vec<String> = home.get("agents").and_then(|v| v.as_array()).map(|a| a.iter().filter_map(|x| x.get("id").and_then(|i| i.as_str()).map(str::to_string)).collect()).unwrap_or_default();
    let a = app.clone();
    let code = tauri::async_runtime::spawn_blocking(move || {
        let mut out = serde_json::Map::new();
        for id in ids {
            let turns = crate::agents::kept_turns(&a.state::<Storage>(), &id);
            let Some(job) = crate::phone::pending_of(&turns).filter(|p| p.kind == "code").and_then(|p| p.job_id) else { continue };
            // With its words for the person, when written.
            let present = crate::coding::present_kept(&job);
            let l = crate::coding::coding_job_loop(a.state::<Storage>(), job.clone());
            if l.is_some() || present.is_some() {
                out.insert(job, serde_json::json!({ "title": l.as_ref().map(|l| l.title.clone()), "task_id": l.map(|l| l.task_id), "present": present }));
            }
        }
        out
    })
    .await
    .unwrap_or_default();
    (serde_json::json!({ "home": home, "code": code }).to_string(), count)
}

// ---- skills -----------------------------------------------------------------------------

/// What a sync sends of the skills.
pub struct SkillsOut {
    /// key -> sealed record, only those changed since they were last sent.
    pub changed: serde_json::Map<String, serde_json::Value>,
    /// Every key, when every skill could be read (so others go on the server).
    pub keep: Option<Vec<String>>,
    /// The fingerprints of what this sends.
    hashes: std::collections::HashMap<String, String>,
    pub count: usize,
}

/// A skill's key on the server: the agent it belongs to and its id.
fn skill_key(agent: Option<&str>, id: &str) -> String {
    let raw = match agent {
        Some(a) => format!("{a}:{id}"),
        None => id.to_string(),
    };
    raw.chars().map(|c| if c.is_ascii_alphanumeric() || "_.:/-".contains(c) { c } else { '-' }).take(160).collect()
}

/// Each skill as its record: name, use, where it is from, and the whole text.
fn skill_records(cards: &[crate::skills_view::SkillCard]) -> Vec<(String, serde_json::Value)> {
    cards
        .iter()
        .take(SKILLS_MAX)
        .map(|c| {
            let text: String = c.text.chars().take(SKILL_MAX_CHARS).collect();
            let from = if c.agent_id.is_some() { c.agent_name.clone() } else if !c.from.is_empty() { c.from.clone() } else { "You".to_string() };
            (skill_key(c.agent_id.as_deref(), &c.id), serde_json::json!({ "title": c.title, "when": c.when, "group": c.group_label, "from": from, "text": text }))
        })
        .collect()
}

/// Jelly's library's briefs of their ongoing work, and what their agents
/// learned, each its own record as a skill is (the
/// cloud copy carries the skills and briefs, so agents and the phone have
/// them while the Mac is off). How they work goes up in its own table.
pub(crate) fn library_records(root: &std::path::Path) -> Vec<(String, serde_json::Value)> {
    crate::library::read_index(root)
        .entries
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "brief" | "agents-learned"))
        .map(|e| {
            let text: String = crate::library::read_body(root, e).chars().take(SKILL_MAX_CHARS).collect();
            let group = if e.kind == "brief" { "Ongoing work" } else { "What your agents learned" };
            (skill_key(None, &format!("library/{}", e.path)), serde_json::json!({ "title": e.title, "when": e.when, "group": group, "from": e.source, "text": text }))
        })
        .collect()
}

fn fingerprint(v: &serde_json::Value) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(v.to_string().as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Pure over what was sent, for the tests.
fn plan_skills(records: Vec<(String, serde_json::Value)>, sent: &std::collections::HashMap<String, String>, complete: bool, seal: impl Fn(&serde_json::Value) -> String) -> SkillsOut {
    let mut out = SkillsOut { changed: serde_json::Map::new(), keep: complete.then(Vec::new), hashes: Default::default(), count: records.len() };
    for (key, rec) in records {
        let h = fingerprint(&rec);
        if sent.get(&key) != Some(&h) {
            out.changed.insert(key.clone(), serde_json::Value::String(seal(&rec)));
        }
        if let Some(k) = out.keep.as_mut() {
            k.push(key.clone());
        }
        out.hashes.insert(key, h);
    }
    out
}

fn sent_hashes(storage: &Storage) -> std::collections::HashMap<String, String> {
    serde_json::from_str(&storage.get_string_setting(SKILL_SENT_KEY, "{}")).unwrap_or_default()
}

/// Every skill the person has (Memory › Skills: theirs, the agents', and
/// those brought in from other AI apps), sealed, those changed only.
pub async fn skills_to_send(app: &AppHandle, key: &[u8; 32]) -> SkillsOut {
    let a = app.clone();
    let all = tauri::async_runtime::spawn_blocking(move || crate::skills_view::skills_all(a)).await.ok().and_then(|r| r.ok());
    let sent = sent_hashes(&app.state::<Storage>());
    match all {
        Some(all) => {
            let mut records = skill_records(&all.skills);
            records.extend(library_records(&crate::library::dir()));
            plan_skills(records, &sent, !all.partial, |v| crate::line::seal(key, v))
        }
        // Not read just now: nothing sent, nothing removed.
        None => SkillsOut { changed: serde_json::Map::new(), keep: None, hashes: Default::default(), count: sent.len() },
    }
}

/// The server took them: what was sent is remembered.
pub fn skills_sent(storage: &Storage, out: &SkillsOut) {
    let mut sent = if out.keep.is_some() { Default::default() } else { sent_hashes(storage) };
    sent.extend(out.hashes.iter().map(|(k, v)| (k.clone(), v.clone())));
    storage.set_string_setting(SKILL_SENT_KEY, &serde_json::to_string(&sent).unwrap_or_else(|_| "{}".into()));
}

/// The server's copy is gone: every skill goes again next time.
pub fn skills_forgotten(storage: &Storage) {
    storage.set_string_setting(SKILL_SENT_KEY, "{}");
}

// ---- after a forget ---------------------------------------------------------------------

static SOON: AtomicU64 = AtomicU64::new(0);

/// A memory was forgotten: the copy goes up again in a few seconds, once
/// for a burst of forgets, rather than up to fifteen minutes later.
pub fn soon(app: &AppHandle) {
    let mine = SOON.fetch_add(1, Ordering::SeqCst) + 1;
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(SOON_S)).await;
        if SOON.load(Ordering::SeqCst) != mine || !may_sync(&app).await {
            return;
        }
        let _ = crate::line::sync_now(app).await;
    });
}

// ---- the commands -----------------------------------------------------------------------

#[derive(Serialize, Debug, PartialEq)]
pub struct CloudCopyStatus {
    /// The switch (`line_cloud`).
    pub on: bool,
    /// Whether the copy may go up with the switch on (the plan, or iMessage
    /// as before while the new plans are off).
    pub allowed: bool,
    /// When it last went up, ms.
    pub last_sync_ms: Option<i64>,
    /// What went up last, per table.
    pub counts: SyncCounts,
}

fn status_of(storage: &Storage, allowed: bool) -> CloudCopyStatus {
    CloudCopyStatus {
        on: crate::line::cloud_on(storage),
        allowed,
        last_sync_ms: storage.get_string_setting(SYNCED_AT_KEY, "").parse::<i64>().ok().filter(|a| *a > 0),
        counts: serde_json::from_str(&storage.get_string_setting(COUNTS_KEY, "{}")).unwrap_or_default(),
    }
}

/// On or off, when it last went up, and how much of each table.
#[tauri::command(async)]
pub async fn cloud_copy_status(app: AppHandle) -> CloudCopyStatus {
    let allowed = may_sync_if_on(&app).await;
    status_of(&app.state::<Storage>(), allowed)
}

/// One record in the cloud: a part's text, or one skill.
#[derive(Serialize, Debug, PartialEq)]
pub struct CloudRecord {
    /// The server's name for it: "people", "skill:<key>", ...
    pub key: String,
    pub title: String,
    /// A skill's use, or empty.
    pub when: String,
    /// A skill's group ("Your writing"), and where it is from (an agent's
    /// name, the app it was brought in from, or "You").
    pub group: String,
    pub from: String,
    pub text: String,
    /// When it went up (ISO, from the server).
    pub synced_at: String,
}

/// One section of "See what's in the cloud".
#[derive(Serialize, Debug, PartialEq)]
pub struct CloudSection {
    /// about | people | tasks | context | skills
    pub key: String,
    pub title: String,
    /// One record for a part, one per skill for Skills; the phone's task
    /// lists go under Tasks.
    pub records: Vec<CloudRecord>,
}

/// What is in the cloud, read back from the server and opened here with the
/// data key: exactly what this Mac sent (`line::snapshot`), not made again.
/// Sections About you, People, Tasks, Context and Skills.
#[tauri::command(async)]
pub async fn cloud_copy_contents() -> Result<Vec<CloudSection>, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client().get(base()).bearer_auth(token).send().await.map_err(|e| {
        println!("[cloud-copy] read: {e}");
        OFFLINE.to_string()
    })?;
    if !res.status().is_success() {
        println!("[cloud-copy] read refused: {}", res.status());
        return Err(DIDNT.into());
    }
    let body: serde_json::Value = res.json().await.map_err(|_| DIDNT.to_string())?;
    let key = tauri::async_runtime::spawn_blocking(crate::line::data_key).await.map_err(|_| DIDNT.to_string())??;
    Ok(opened(&key, &body))
}

/// The server's rows, opened, in sections; a row that doesn't open (another
/// key) or is empty is left out. Pure, for the tests.
fn opened(key: &[u8; 32], body: &serde_json::Value) -> Vec<CloudSection> {
    let mut rows: Vec<(String, &serde_json::Value)> = Vec::new();
    if let Some(p) = body.get("profile").filter(|p| p.is_object()) {
        rows.push(("profile".into(), p));
    }
    for t in body.get("tables").and_then(|t| t.as_array()).into_iter().flatten() {
        if let Some(name) = t.get("table").and_then(|n| n.as_str()) {
            rows.push((name.to_string(), t));
        }
    }
    let mut sections: Vec<CloudSection> = [("about", "About you"), ("people", "People"), ("tasks", "Tasks"), ("context", "Context"), ("skills", "Skills")]
        .iter()
        .map(|(k, t)| CloudSection { key: k.to_string(), title: t.to_string(), records: Vec::new() })
        .collect();
    let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    for (name, r) in rows {
        let Some(v) = r.get("blob").and_then(|b| b.as_str()).and_then(|b| crate::line::unseal(key, b)) else { continue };
        let text = s(&v, "text");
        if text.trim().is_empty() {
            continue;
        }
        let (section, title) = match name.as_str() {
            "profile" => ("about", "About you".to_string()),
            "people" => ("people", "People".to_string()),
            "loops" => ("tasks", "Open tasks".to_string()),
            "phone_home" => ("tasks", "Your phone's task lists".to_string()),
            "context" => ("context", "Context".to_string()),
            // From a Mac before the context part.
            "procedures" => ("context", "How you work".to_string()),
            "meetings" => ("context", "Meetings and calls".to_string()),
            "notes" => ("context", "Notes".to_string()),
            n if n.starts_with("skill:") => ("skills", s(&v, "title")),
            _ => continue,
        };
        let rec = CloudRecord { key: name.clone(), title, when: s(&v, "when"), group: s(&v, "group"), from: s(&v, "from"), text, synced_at: s(r, "synced_at") };
        if let Some(sec) = sections.iter_mut().find(|x| x.key == section) {
            sec.records.push(rec);
        }
    }
    for sec in sections.iter_mut().filter(|x| x.key == "skills") {
        sec.records.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    }
    sections
}

/// The switch. On: the copy goes up now, if it may. Off: empty tables go
/// up, so the copy is emptied at once (as `line_set_cloud` does).
#[tauri::command(async)]
pub async fn cloud_copy_set(app: AppHandle, on: bool) -> Result<CloudCopyStatus, String> {
    app.state::<Storage>().set_bool_setting(CLOUD_KEY, on);
    if on {
        if may_sync(&app).await {
            crate::line::sync_now(app.clone()).await.map_err(|_| DIDNT.to_string())?;
        }
    } else {
        crate::line::clear_cloud(&app).await.map_err(|_| DIDNT.to_string())?;
    }
    let _ = app.emit("line-status-changed", ());
    Ok(cloud_copy_status(app).await)
}

/// Sends it now.
#[tauri::command(async)]
pub async fn cloud_copy_sync_now(app: AppHandle) -> Result<CloudCopyStatus, String> {
    if !crate::line::cloud_on(&app.state::<Storage>()) {
        return Err("Turn on the cloud copy first.".into());
    }
    if !may_sync(&app).await {
        return Err(if crate::backend::session_token().is_none() { crate::own_ai::or_account("Sign in first.").to_string() } else { PAID_ONLY.to_string() });
    }
    crate::line::sync_now(app.clone()).await.map_err(|e| {
        println!("[cloud-copy] sync: {e}");
        DIDNT.to_string()
    })?;
    Ok(cloud_copy_status(app).await)
}

/// Deletes the copy on the server, every row of it, skills too. The switch
/// stays as it is: on, the next sync sends it again, whole.
#[tauri::command(async)]
pub async fn cloud_copy_delete(app: AppHandle) -> Result<CloudCopyStatus, String> {
    let token = crate::backend::session_token().ok_or(crate::own_ai::or_account("Sign in first."))?;
    let res = client().delete(base()).bearer_auth(token).send().await.map_err(|e| {
        println!("[cloud-copy] delete: {e}");
        OFFLINE.to_string()
    })?;
    if !res.status().is_success() {
        println!("[cloud-copy] delete refused: {}", res.status());
        return Err(DIDNT.into());
    }
    {
        let storage = app.state::<Storage>();
        storage.set_string_setting(COUNTS_KEY, "{}");
        storage.set_string_setting(SYNCED_AT_KEY, "");
        skills_forgotten(&storage);
    }
    println!("[cloud-copy] deleted on the server");
    let _ = app.emit("line-status-changed", ());
    Ok(cloud_copy_status(app).await)
}

#[cfg(test)]
mod tests {

    /// The library's briefs and what the agents learned go up, each its own
    /// record with the group the server shows it under.
    #[test]
    fn the_cloud_copy_carries_the_librarys_briefs_and_agents_learning() {
        let root = std::env::temp_dir().join(format!("jelly-cloud-library-{}", uuid::Uuid::new_v4().simple()));
        let brief = crate::library::Draft { path: "briefs/launch.md".into(), kind: "brief".into(), title: "Smart Jelly 2.0 launch".into(), when: "Anything about the launch".into(), source: "your work".into(), confidence: "confirmed".into(), updated_ms: 1, sources: vec![], body: "# Smart Jelly 2.0 launch\n\nThe release with the new site.".into() };
        let learned = crate::library::agents_learned(&[("2026-11-27".into(), "Lead finder (luma.com)".into(), "Export lives under Guests.".into())]).unwrap();
        let way = crate::library::Draft { path: "how-you-work/preference/SKILL.md".into(), kind: "how-you-work".into(), title: "How you like things done".into(), when: "x".into(), source: "you".into(), confidence: "confirmed".into(), updated_ms: 1, sources: vec![], body: "- Short <!-- p:a -->".into() };
        crate::library::write_all(&root, &[brief, learned, way], 10);
        let recs = library_records(&root);
        assert_eq!(recs.len(), 2, "how you work goes up in its own table");
        let b = recs.iter().find(|(k, _)| k.contains("briefs")).unwrap();
        assert_eq!(b.1["group"], "Ongoing work");
        assert!(b.1["text"].as_str().unwrap().contains("The release with the new site."));
        let a = recs.iter().find(|(k, _)| k.contains("agents-learned")).unwrap();
        assert!(a.1["text"].as_str().unwrap().contains("Export lives under Guests."));
    }
    use super::*;

    #[test]
    fn opens_what_went_up_in_its_sections_and_skips_what_wont_open() {
        let key = [7u8; 32];
        let other = [9u8; 32];
        let sealed = |k: &[u8; 32], v: serde_json::Value| crate::line::seal(k, &v);
        let body = serde_json::json!({
            "profile": { "blob": sealed(&key, serde_json::json!({ "text": "Name: Nishant" })), "synced_at": "2026-11-26T09:42:00Z" },
            "tables": [
                { "table": "phone_home", "blob": sealed(&key, serde_json::json!({ "text": "{\"home\":{}}" })), "synced_at": "t" },
                { "table": "people", "blob": sealed(&key, serde_json::json!({ "text": "Sinead (cofounder)" })), "synced_at": "t" },
                { "table": "context", "blob": sealed(&key, serde_json::json!({ "text": "## How you work\nShort replies." })), "synced_at": "t" },
                { "table": "notes", "blob": sealed(&key, serde_json::json!({ "text": "" })), "synced_at": "t" },
                { "table": "loops", "blob": sealed(&other, serde_json::json!({ "text": "not ours" })), "synced_at": "t" },
                { "table": "skill:way-writing", "blob": sealed(&key, serde_json::json!({ "title": "Your writing", "when": "Posts", "group": "Your writing", "from": "You", "text": "Short lines." })), "synced_at": "t" },
                { "table": "skill:a1:s1", "blob": sealed(&key, serde_json::json!({ "title": "Book a table", "when": "Bookings", "group": "Agents", "from": "Scout", "text": "Open the site." })), "synced_at": "t" },
            ],
        });
        let got = opened(&key, &body);
        let shape: Vec<(&str, Vec<(&str, &str)>)> = got.iter().map(|s| (s.key.as_str(), s.records.iter().map(|r| (r.key.as_str(), r.title.as_str())).collect())).collect();
        assert_eq!(shape, vec![
            ("about", vec![("profile", "About you")]),
            ("people", vec![("people", "People")]),
            ("tasks", vec![("phone_home", "Your phone's task lists")]),
            ("context", vec![("context", "Context")]),
            ("skills", vec![("skill:a1:s1", "Book a table"), ("skill:way-writing", "Your writing")]),
        ]);
        assert_eq!((got[4].records[0].from.as_str(), got[4].records[0].when.as_str(), got[4].records[0].text.as_str()), ("Scout", "Bookings", "Open the site."));
        assert_eq!(got[0].records[0].synced_at, "2026-11-26T09:42:00Z");
    }

    #[test]
    fn sends_only_skills_that_changed_and_the_whole_list_only_when_all_were_read() {
        let rec = |t: &str| serde_json::json!({ "title": t, "text": "x" });
        let first = plan_skills(vec![("a".into(), rec("A")), ("b".into(), rec("B"))], &Default::default(), true, |_| "sealed".into());
        assert_eq!(first.changed.keys().collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(first.keep, Some(vec!["a".to_string(), "b".to_string()]));
        // B changed, A did not.
        let again = plan_skills(vec![("a".into(), rec("A")), ("b".into(), rec("B2"))], &first.hashes, true, |_| "sealed".into());
        assert_eq!(again.changed.keys().collect::<Vec<_>>(), vec!["b"]);
        // Some agent's skills unread: nothing is removed on the server.
        let partial = plan_skills(vec![("a".into(), rec("A"))], &first.hashes, false, |_| "sealed".into());
        assert!(partial.changed.is_empty() && partial.keep.is_none());
        assert_eq!(skill_key(Some("agent 1"), "s/1"), "agent-1:s/1");
    }

    #[test]
    fn the_status_reads_the_switch_and_what_went_up() {
        let st = Storage::in_memory_for_tests();
        assert_eq!(status_of(&st, true), CloudCopyStatus { on: true, allowed: true, last_sync_ms: None, counts: SyncCounts::default() });
        st.set_bool_setting(CLOUD_KEY, false);
        st.set_string_setting(SYNCED_AT_KEY, "1700");
        st.set_string_setting(COUNTS_KEY, r#"{"profile":true,"people":3,"loops":2,"meetings":0,"notes":1,"procedures":0}"#);
        let s = status_of(&st, false);
        assert_eq!((s.on, s.last_sync_ms, s.counts.people, s.counts.phone_tasks), (false, Some(1700), 3, 0));
    }
}

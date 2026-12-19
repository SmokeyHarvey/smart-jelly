//! Procedural memory: HOW the reader does things.
//!
//! Jelly already had the other two kinds of memory a person has. Episodic
//! memory is what happened (`episodes`, `sessions`, `events`); semantic
//! memory is what is true (`person_facts`, the world model, the profile).
//! What it did not have is the third: the know-how. When the reader said
//! "draft a reply to Dana", Jelly knew who Dana is and what she asked, and
//! wrote the reply in a voice that was nobody's -- because nothing anywhere
//! recorded that this reader writes to Dana in three lowercase lines of
//! Hinglish and never opens with a greeting. Until now the only procedural
//! memory was what the reader typed into Settings by hand.
//!
//! **What is learned.** Five kinds, because they are used differently:
//!
//! - `routine`: when they do things -- "Clears mail before starting work".
//! - `workflow`: the steps of a recurring piece of work, in order.
//! - `style`: how they write in one place, or to one person.
//! - `preference`: how they like things done, including how they want
//!   Jelly to answer and help (scope `jelly`).
//! - `lesson`: what Jelly got wrong and should do differently, from a
//!   dismissed task or a correction in conversation.
//!
//! **How, and why this shape.** Drawn from the research on agent memory
//! (Memp 2025, ACE 2025, CoALA) and from what already works in this file's
//! neighbours:
//!
//! - *The model proposes, code verifies.* A reflection pass reads a bounded
//!   window of the reader's own record -- days as episodes, messages they
//!   sent, conversations with Jelly, tasks Jelly got wrong, what they told
//!   Jelly -- with every item given a short token, and returns DELTAS
//!   against the current playbook: add, reinforce, revise, contradict,
//!   retire. Code applies them (`apply`). Every operation must cite tokens
//!   that were really in front of the model; an unknown token is dropped,
//!   and an operation left with too little evidence for its kind is
//!   dropped. Same pattern as the verbatim-quote gates elsewhere.
//! - *Itemised, not a rewritten essay.* Each procedure is its own row, so a
//!   new pass edits one item instead of re-summarising everything -- the
//!   "context collapse" ACE measured when a playbook is regenerated whole.
//!   A revise that would shrink an item to under half its length is
//!   refused for the same reason (brevity bias).
//! - *Counted confidence.* `support`, `against` and `days_seen` are
//!   recounted from `procedure_evidence`, never asserted by the model.
//!   tentative -> confirmed needs three separate days (or the reader saying
//!   so themselves); contradiction outweighing support retires a learned
//!   item. The reader's own confirmation or edit is never overruled.
//! - *A routine's time is measured.* The model may say "mornings"; the
//!   `trigger` stored for a routine is computed from its episodes'
//!   timestamps, so a time is never invented.
//! - *Retrieval is small.* Memp found that retrieving many procedures
//!   hurts. A prompt gets the reader's standing preferences about Jelly
//!   plus the few procedures that score highest on relevance x confidence
//!   x support ratio x recency for that question, app and person.
//! - *Credit assignment.* Every time procedures are put in front of the
//!   model, `procedure_uses` records which ones; the next reflection pass
//!   sees which procedures were in play when the reader corrected Jelly,
//!   and can contradict exactly those.
//! - *Forgettable.* Evidence rows name their source, so forgetting a person
//!   or an episode removes what was learned from it (see the forget walk
//!   in storage.rs), and a procedure can be forgotten itself.

use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

pub const KINDS: [&str; 5] = ["routine", "workflow", "style", "preference", "lesson"];

/// The scope that means "how Jelly itself should answer and help".
pub const SCOPE_JELLY: &str = "jelly";

/// How often the reflection pass runs.
const LEARN_EVERY_MS: i64 = 12 * 3_600_000;
const KEY_LEARNED_AT: &str = "procedures_learned_at";

/// How far back the reflection pass reads. Four weeks: long enough for a
/// weekly routine to show up three times, short enough to be bounded.
const WINDOW_MS: i64 = 28 * DAY_MS;
const DAY_MS: i64 = 86_400_000;

/// Operations applied per pass. More than this is the model churning.
const MAX_OPS: usize = 12;

/// Above this many active learned procedures, the weakest tentative ones
/// are retired. A playbook nobody can read is not a playbook.
const MAX_ACTIVE_LEARNED: usize = 150;

/// Cosine above which a proposed procedure is the same as an existing one.
const DUPLICATE_COSINE: f32 = 0.86;

/// Distinct days of evidence before a learned procedure is confirmed.
const CONFIRM_DAYS: i64 = 3;

/// A learned routine or workflow unseen this long is retired.
const RETIRE_UNSEEN_MS: i64 = 45 * DAY_MS;

/// How long use records are kept for credit assignment.
const USES_KEPT_MS: i64 = 60 * DAY_MS;

// ---------------------------------------------------------------- records

#[derive(Clone, Debug, Serialize)]
pub struct Procedure {
    pub id: String,
    pub kind: String,
    pub scope: String,
    pub person_id: Option<String>,
    /// The person's display name, filled on read.
    pub person: Option<String>,
    pub title: String,
    pub body: String,
    pub steps: Vec<String>,
    pub trigger: String,
    pub confidence: String,
    pub status: String,
    pub origin: String,
    pub support: i64,
    pub against: i64,
    pub days_seen: i64,
    pub uses: i64,
    pub last_used_at: Option<i64>,
    pub first_seen_at: i64,
    pub last_seen_at: i64,
    pub updated_at: i64,
    pub retired_reason: Option<String>,
    #[serde(skip)]
    pub embedding: Option<Vec<f32>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Evidence {
    pub stance: String,
    pub source_kind: String,
    pub source_id: String,
    pub person_id: Option<String>,
    pub excerpt: String,
    pub seen_at: i64,
}

/// A procedure with a few of the things it was learned from, for the UI
/// and the `how_they_work` tool.
#[derive(Clone, Debug, Serialize)]
pub struct ProcedureView {
    #[serde(flatten)]
    pub procedure: Procedure,
    pub examples: Vec<Evidence>,
}

/// One item the reflection pass was shown, by the token it was shown under.
#[derive(Clone, Debug)]
pub struct Source {
    pub kind: &'static str,
    pub id: String,
    pub person_id: Option<String>,
    pub excerpt: String,
    pub at: i64,
}

const COLUMNS: &str = "p.id, p.kind, p.scope, p.person_id, pe.display_name, p.title, p.body, p.steps, p.trigger, p.confidence, p.status, p.origin,
     p.support, p.against, p.days_seen, p.uses, p.last_used_at, p.first_seen_at, p.last_seen_at, p.updated_at, p.retired_reason, p.embedding";

fn row_to_procedure(r: &rusqlite::Row) -> rusqlite::Result<Procedure> {
    let steps: String = r.get(7)?;
    let blob: Option<Vec<u8>> = r.get(21)?;
    Ok(Procedure {
        id: r.get(0)?,
        kind: r.get(1)?,
        scope: r.get(2)?,
        person_id: r.get(3)?,
        person: r.get(4)?,
        title: r.get(5)?,
        body: r.get(6)?,
        steps: serde_json::from_str(&steps).unwrap_or_default(),
        trigger: r.get(8)?,
        confidence: r.get(9)?,
        status: r.get(10)?,
        origin: r.get(11)?,
        support: r.get(12)?,
        against: r.get(13)?,
        days_seen: r.get(14)?,
        uses: r.get(15)?,
        last_used_at: r.get(16)?,
        first_seen_at: r.get(17)?,
        last_seen_at: r.get(18)?,
        updated_at: r.get(19)?,
        retired_reason: r.get(20)?,
        embedding: blob.map(|b| from_blob(&b)),
    })
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

fn select(conn: &Connection, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Vec<Procedure> {
    let sql = format!("SELECT {COLUMNS} FROM procedures p LEFT JOIN people pe ON pe.id = p.person_id {filter}");
    let Ok(mut stmt) = conn.prepare(&sql) else { return Vec::new() };
    stmt.query_map(args, row_to_procedure)
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Every procedure that is not deleted: active first, then rejected and
/// retired, each newest-seen first.
/// The playbook as it stood at `at`, as near as the tables allow
/// (`procedure_export.rs`). Counts and confidence are recounted from the
/// evidence seen by then. Which items existed by then is not stored
/// exactly: `first_seen_at` is the earliest evidence, not when the item was
/// learned, so before the first learning pass (`first_pass`) the playbook
/// was empty, and after it this keeps what had evidence by `at`. Status is
/// today's, except an item rejected or retired after `at` counts as live.
pub fn as_of(storage: &Storage, at: i64, first_pass: Option<i64>) -> (Vec<Procedure>, &'static str) {
    if first_pass.is_none_or(|f| f > at) {
        return (Vec::new(), "empty");
    }
    let all = list(storage);
    let changed_after = all.iter().any(|p| p.updated_at > at);
    let mut out = Vec::new();
    for mut p in all.into_iter().filter(|p| p.first_seen_at <= at) {
        if p.status != "active" && p.updated_at > at {
            p.status = "active".into();
        }
        if p.status == "retired" || p.status == "deleted" {
            continue;
        }
        let (support, against, days, said): (i64, i64, i64, i64) = storage.with_conn(|c| {
            c.query_row(
                "SELECT COALESCE(SUM(stance = 'for'), 0), COALESCE(SUM(stance = 'against'), 0),
                        COUNT(DISTINCT CASE WHEN stance = 'for' THEN date(seen_at / 1000, 'unixepoch', 'localtime') END),
                        COALESCE(SUM(stance = 'for' AND source_kind IN ('instruction', 'turn')), 0)
                 FROM procedure_evidence WHERE procedure_id = ?1 AND seen_at <= ?2",
                params![p.id, at],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap_or((0, 0, 0, 0))
        });
        let (confidence, _) = decide(&p.confidence, &p.origin, support, against, days, &p.kind, said > 0);
        p.support = support;
        p.against = against;
        p.days_seen = days;
        p.confidence = confidence;
        out.push(p);
    }
    (out, if changed_after { "current-filtered" } else { "exact" })
}

/// When the first learning pass ran, as near as the tables tell: the
/// earliest time any procedure was written or put to use.
pub fn first_pass(storage: &Storage) -> Option<i64> {
    storage.with_conn(|c| {
        c.query_row(
            "SELECT MIN(t) FROM (SELECT MIN(updated_at) AS t FROM procedures UNION ALL SELECT MIN(used_at) FROM procedure_uses)",
            [],
            |r| r.get::<_, Option<i64>>(0),
        )
        .ok()
        .flatten()
    })
}

pub fn list(storage: &Storage) -> Vec<Procedure> {
    storage.with_conn(|c| {
        select(
            c,
            "ORDER BY CASE p.status WHEN 'active' THEN 0 WHEN 'rejected' THEN 1 ELSE 2 END, p.last_seen_at DESC",
            &[],
        )
    })
}

pub fn active(storage: &Storage) -> Vec<Procedure> {
    storage.with_conn(|c| select(c, "WHERE p.status = 'active' ORDER BY p.last_seen_at DESC", &[]))
}

pub fn get(storage: &Storage, id: &str) -> Option<Procedure> {
    storage.with_conn(|c| select(c, "WHERE p.id = ?1", &[&id]).into_iter().next())
}

pub fn evidence(storage: &Storage, id: &str, limit: usize) -> Vec<Evidence> {
    storage.with_conn(|c| evidence_conn(c, id, limit))
}

fn evidence_conn(conn: &Connection, id: &str, limit: usize) -> Vec<Evidence> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT stance, source_kind, source_id, person_id, excerpt, seen_at FROM procedure_evidence
         WHERE procedure_id = ?1 ORDER BY CASE stance WHEN 'for' THEN 0 ELSE 1 END, seen_at DESC LIMIT ?2",
    ) else {
        return Vec::new();
    };
    stmt.query_map(params![id, limit as i64], |r| {
        Ok(Evidence {
            stance: r.get(0)?,
            source_kind: r.get(1)?,
            source_id: r.get(2)?,
            person_id: r.get(3)?,
            excerpt: r.get(4)?,
            seen_at: r.get(5)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

pub fn views(storage: &Storage) -> Vec<ProcedureView> {
    list(storage)
        .into_iter()
        .map(|p| {
            let examples = evidence(storage, &p.id, 4);
            ProcedureView { procedure: p, examples }
        })
        .collect()
}

struct Draft<'a> {
    kind: &'a str,
    scope: &'a str,
    person_id: Option<&'a str>,
    title: &'a str,
    body: &'a str,
    steps: &'a [String],
    trigger: &'a str,
}

fn insert_conn(conn: &Connection, d: &Draft, origin: &str, confidence: &str, now: i64) -> String {
    let id = format!("pr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let _ = conn.execute(
        "INSERT INTO procedures (id, kind, scope, person_id, title, body, steps, trigger, confidence, status, origin,
                                 first_seen_at, last_seen_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'active', ?10, ?11, ?11, ?11)",
        params![
            id,
            d.kind,
            d.scope.trim(),
            d.person_id,
            d.title.trim(),
            d.body.trim(),
            serde_json::to_string(d.steps).unwrap_or_else(|_| "[]".into()),
            d.trigger.trim(),
            confidence,
            origin,
            now
        ],
    );
    id
}

fn add_evidence_conn(conn: &Connection, id: &str, stance: &str, s: &Source) -> bool {
    conn.execute(
        "INSERT INTO procedure_evidence (procedure_id, stance, source_kind, source_id, person_id, excerpt, seen_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(procedure_id, source_kind, source_id) DO UPDATE SET stance = excluded.stance",
        params![id, stance, s.kind, s.id, s.person_id, clip(&s.excerpt, 240), s.at],
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

fn set_embedding_conn(conn: &Connection, id: &str, v: &[f32]) {
    let _ = conn.execute("UPDATE procedures SET embedding = ?2 WHERE id = ?1", params![id, to_blob(v)]);
}

/// What a learned procedure's confidence and status should be, from its
/// counts alone. Pure, so the rules are tested as rules.
///
/// Returns (confidence, Some(reason)) when it should be retired.
pub fn decide(
    confidence: &str,
    origin: &str,
    support: i64,
    against: i64,
    days: i64,
    kind: &str,
    they_said_so: bool,
) -> (String, Option<&'static str>) {
    // The reader's own word is never overruled by a count.
    if origin == "user" || confidence == "user_confirmed" {
        return (confidence.to_string(), None);
    }
    if against >= 2 && against > support {
        return ("tentative".into(), Some("what you did since went the other way"));
    }
    // Something the reader said themselves, about how they like things
    // done or what Jelly got wrong, does not need three days to count.
    let stated = they_said_so && matches!(kind, "preference" | "lesson") && against == 0;
    let repeated = days >= CONFIRM_DAYS && support >= CONFIRM_DAYS && against * 2 < support;
    if stated || repeated {
        ("confirmed".into(), None)
    } else {
        ("tentative".into(), None)
    }
}

/// Recounts one procedure from its evidence and applies `decide`. Public
/// for the forget walk, which removes evidence inside its transaction.
pub(crate) fn recount(conn: &Connection, id: &str, now: i64) {
    recount_conn(conn, id, now)
}

/// Recounts one procedure from its evidence and applies `decide`.
fn recount_conn(conn: &Connection, id: &str, now: i64) {
    let counts = conn
        .query_row(
            "SELECT
                COALESCE(SUM(stance = 'for'), 0),
                COALESCE(SUM(stance = 'against'), 0),
                COUNT(DISTINCT CASE WHEN stance = 'for' THEN date(seen_at / 1000, 'unixepoch', 'localtime') END),
                MIN(CASE WHEN stance = 'for' THEN seen_at END),
                MAX(CASE WHEN stance = 'for' THEN seen_at END),
                COALESCE(SUM(stance = 'for' AND source_kind IN ('instruction', 'turn')), 0)
             FROM procedure_evidence WHERE procedure_id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .ok();
    let Some((support, against, days, first, last, said)) = counts else { return };
    let Some((confidence, origin, kind, status)) = conn
        .query_row("SELECT confidence, origin, kind, status FROM procedures WHERE id = ?1", [id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?))
        })
        .optional()
        .ok()
        .flatten()
    else {
        return;
    };
    let (confidence, retire) = decide(&confidence, &origin, support, against, days, &kind, said > 0);
    let _ = conn.execute(
        "UPDATE procedures SET support = ?2, against = ?3, days_seen = ?4, confidence = ?5,
                first_seen_at = COALESCE(MIN(first_seen_at, ?6), first_seen_at),
                last_seen_at = MAX(last_seen_at, COALESCE(?7, last_seen_at)), updated_at = ?8
         WHERE id = ?1",
        params![id, support, against, days, confidence, first, last, now],
    );
    if let (Some(reason), "active") = (retire, status.as_str()) {
        let _ = conn.execute(
            "UPDATE procedures SET status = 'retired', retired_reason = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, reason, now],
        );
    }
}

/// A routine's "when", measured from its episodes: the days it falls on
/// and the middle half of its start times. Empty when the times are too
/// spread out to say anything true.
pub fn measured_when(starts: &[i64]) -> String {
    use chrono::{Datelike, Local, TimeZone, Timelike, Weekday};
    let times: Vec<chrono::DateTime<Local>> = starts.iter().filter_map(|t| Local.timestamp_millis_opt(*t).single()).collect();
    if times.len() < 2 {
        return String::new();
    }
    let days: HashSet<String> = times.iter().map(|t| t.format("%Y-%m-%d").to_string()).collect();
    let weekdays: Vec<Weekday> = times.iter().map(|t| t.weekday()).collect();
    let weekend = |d: &Weekday| matches!(d, Weekday::Sat | Weekday::Sun);
    let mut by_day: HashMap<Weekday, usize> = HashMap::new();
    for d in &weekdays {
        *by_day.entry(*d).or_default() += 1;
    }
    let (top_day, top_n) = by_day.iter().max_by_key(|(_, n)| **n).map(|(d, n)| (*d, *n)).unwrap();
    let on = if days.len() >= 3 && top_n * 10 >= weekdays.len() * 7 {
        let name = match top_day {
            Weekday::Mon => "Mondays",
            Weekday::Tue => "Tuesdays",
            Weekday::Wed => "Wednesdays",
            Weekday::Thu => "Thursdays",
            Weekday::Fri => "Fridays",
            Weekday::Sat => "Saturdays",
            Weekday::Sun => "Sundays",
        };
        format!("on {name}")
    } else if weekdays.iter().all(|d| !weekend(d)) && days.len() >= 3 {
        "on weekdays".to_string()
    } else if weekdays.iter().all(weekend) {
        "at weekends".to_string()
    } else {
        String::new()
    };
    let mut minutes: Vec<u32> = times.iter().map(|t| t.hour() * 60 + t.minute()).collect();
    minutes.sort_unstable();
    let q = |p: f64| minutes[((minutes.len() - 1) as f64 * p).round() as usize];
    let (lo, hi) = (q(0.25), q(0.75));
    let at = if hi - lo <= 4 * 60 {
        let fmt = |m: u32| format!("{:02}:{:02}", m / 60, (m % 60) / 5 * 5);
        if hi - lo < 20 {
            format!("usually around {}", fmt(lo))
        } else {
            format!("usually {}–{}", fmt(lo), fmt(hi))
        }
    } else {
        String::new()
    };
    match (on.is_empty(), at.is_empty()) {
        (true, true) => String::new(),
        (false, true) => on,
        (true, false) => at,
        (false, false) => format!("{on}, {at}"),
    }
}

fn routine_trigger_conn(conn: &Connection, id: &str) -> String {
    let starts: Vec<i64> = conn
        .prepare("SELECT seen_at FROM procedure_evidence WHERE procedure_id = ?1 AND stance = 'for' AND source_kind = 'episode'")
        .and_then(|mut s| s.query_map([id], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    measured_when(&starts)
}

// ------------------------------------------------------- reader's actions

/// The reader says this one is right. From now on no count changes it.
pub fn confirm(storage: &Storage, id: &str) -> Result<(), String> {
    let now = crate::jobs::now_ms();
    let n = storage.with_conn(|c| {
        c.execute(
            "UPDATE procedures SET confidence = 'user_confirmed', status = 'active', retired_reason = NULL, updated_at = ?2 WHERE id = ?1",
            params![id, now],
        )
        .unwrap_or(0)
    });
    if n == 0 { Err("Jelly does not have that one.".into()) } else { Ok(()) }
}

/// The reader says this one is wrong. Kept as `rejected`, so the learner
/// is told never to propose it again; forgetting it is the separate
/// action that removes it.
pub fn reject(storage: &Storage, id: &str) -> Result<(), String> {
    let now = crate::jobs::now_ms();
    let n = storage.with_conn(|c| {
        c.execute("UPDATE procedures SET status = 'rejected', updated_at = ?2 WHERE id = ?1", params![id, now]).unwrap_or(0)
    });
    if n == 0 { Err("Jelly does not have that one.".into()) } else { Ok(()) }
}

/// The reader rewrote it. Their words, confirmed, and re-embedded.
pub fn edit(storage: &Storage, id: &str, title: &str, body: &str, steps: &[String]) -> Result<(), String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("A procedure needs a line saying what it is.".into());
    }
    let now = crate::jobs::now_ms();
    let steps: Vec<String> = steps.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    let n = storage.with_conn(|c| {
        c.execute(
            "UPDATE procedures SET title = ?2, body = ?3, steps = ?4, confidence = 'user_confirmed', status = 'active',
                    retired_reason = NULL, embedding = NULL, updated_at = ?5 WHERE id = ?1",
            params![id, title, body.trim(), serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into()), now],
        )
        .unwrap_or(0)
    });
    if n == 0 {
        return Err("Jelly does not have that one.".into());
    }
    Ok(())
}

/// Something the reader taught Jelly directly: "when I ask for a draft,
/// keep it under three lines".
pub fn teach(storage: &Storage, kind: &str, scope: &str, title: &str, body: &str, steps: &[String]) -> Result<String, String> {
    if !KINDS.contains(&kind) {
        return Err(format!("{kind:?} is not a kind of procedure"));
    }
    if title.trim().is_empty() {
        return Err("A procedure needs a line saying what it is.".into());
    }
    let now = crate::jobs::now_ms();
    let id = storage.with_conn(|c| {
        insert_conn(
            c,
            &Draft { kind, scope, person_id: None, title, body, steps, trigger: "" },
            "user",
            "user_confirmed",
            now,
        )
    });
    Ok(id)
}

/// Embeds what the reader just taught or edited, off the command's
/// thread: until it lands, retrieval finds it by its words.
pub fn embed_soon(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || {
        let storage = app.state::<Storage>();
        embed_missing(&storage, &|t: &[String]| crate::openai::embed_batch(t).map_err(|e| e.0), 8);
    });
}

thread_local! {
    /// The agent a read on this thread is made for (line.rs), so the
    /// procedures it put in front of that agent are recorded as its use.
    static FOR_AGENT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Runs `f` with every procedure use on this thread recorded for `agent`
/// too: an agent's Skills tab shows the person's ways the records show
/// it really used.
pub fn as_agent<T>(agent: Option<&str>, f: impl FnOnce() -> T) -> T {
    let before = FOR_AGENT.with(|a| a.replace(agent.filter(|x| !x.is_empty()).map(str::to_string)));
    let out = f();
    FOR_AGENT.with(|a| *a.borrow_mut() = before);
    out
}

fn surface_for(surface: &str, agent: Option<&str>) -> String {
    match agent {
        Some(id) => format!("{surface}@agent:{id}"),
        None => surface.to_string(),
    }
}

/// The procedures an agent was given, from the use records (kept 60 days).
pub fn used_by_agent(storage: &Storage, agent_id: &str) -> Vec<Procedure> {
    let pattern = format!("%@agent:{agent_id}");
    storage.with_conn(|c| select(c, "WHERE p.id IN (SELECT DISTINCT procedure_id FROM procedure_uses WHERE surface LIKE ?1)", &[&pattern]))
}

/// An agent's job was handed these procedures' knowledge outside a model
/// prompt here (an Edits job reads the person's video way, edits.rs): the
/// use is recorded for that agent, at most once an hour, and does not count
/// towards the procedures' own uses.
pub fn note_agent_read(storage: &Storage, ids: &[String], surface: &str, agent_id: &str) {
    if ids.is_empty() || agent_id.is_empty() {
        return;
    }
    let now = crate::jobs::now_ms();
    let surface = surface_for(surface, Some(agent_id));
    storage.with_conn(|c| {
        let recent: i64 = c.query_row("SELECT COUNT(*) FROM procedure_uses WHERE surface = ?1 AND used_at > ?2", params![surface, now - 3_600_000], |r| r.get(0)).unwrap_or(0);
        if recent > 0 {
            return;
        }
        for id in ids {
            let _ = c.execute("INSERT INTO procedure_uses (procedure_id, surface, used_at) VALUES (?1, ?2, ?3)", params![id, surface, now]);
        }
    });
}

/// Records that these procedures were put in front of the model.
pub fn note_used(storage: &Storage, ids: &[String], surface: &str) {
    if ids.is_empty() {
        return;
    }
    let surface = FOR_AGENT.with(|a| surface_for(surface, a.borrow().as_deref()));
    let surface = surface.as_str();
    let now = crate::jobs::now_ms();
    storage.with_conn(|c| {
        for id in ids {
            let _ = c.execute(
                "INSERT INTO procedure_uses (procedure_id, surface, used_at) VALUES (?1, ?2, ?3)",
                params![id, surface, now],
            );
            let _ = c.execute("UPDATE procedures SET uses = uses + 1, last_used_at = ?2 WHERE id = ?1", params![id, now]);
        }
    });
}

fn embed_text(p: &Procedure) -> String {
    let mut t = format!("{} {}: {}", p.kind, p.scope, p.title);
    if !p.body.is_empty() {
        t.push_str(". ");
        t.push_str(&p.body);
    }
    if !p.steps.is_empty() {
        t.push_str(" Steps: ");
        t.push_str(&p.steps.join("; "));
    }
    if !p.trigger.is_empty() {
        t.push_str(" When: ");
        t.push_str(&p.trigger);
    }
    t
}

type EmbedFn<'a> = &'a dyn Fn(&[String]) -> Result<Vec<Vec<f32>>, String>;

/// Embeds up to `limit` procedures that have no vector yet. Best effort:
/// a failure leaves them for the next pass, and retrieval falls back to
/// words meanwhile.
fn embed_missing(storage: &Storage, embed: EmbedFn, limit: usize) -> usize {
    let missing: Vec<Procedure> = storage.with_conn(|c| {
        select(c, "WHERE p.embedding IS NULL AND p.status IN ('active', 'rejected') ORDER BY p.updated_at DESC LIMIT ?1", &[&(limit as i64)])
    });
    if missing.is_empty() {
        return 0;
    }
    let texts: Vec<String> = missing.iter().map(embed_text).collect();
    match embed(&texts) {
        Ok(vecs) if vecs.len() == missing.len() => {
            storage.with_conn(|c| {
                for (p, v) in missing.iter().zip(&vecs) {
                    set_embedding_conn(c, &p.id, v);
                }
            });
            missing.len()
        }
        Ok(_) => 0,
        Err(e) => {
            println!("[procedures] embedding failed, will retry: {e}");
            0
        }
    }
}

// --------------------------------------------------------------- material

/// What the reflection pass is shown, and what each token in it means.
pub struct Material {
    pub text: String,
    pub sources: HashMap<String, Source>,
    /// Playbook token ("P3") -> procedure id.
    pub playbook: HashMap<String, String>,
}

fn clip(s: &str, max: usize) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        return t;
    }
    let head: String = t.chars().take(max).collect();
    match head.rfind(' ') {
        Some(i) if i > max / 2 => format!("{}…", &head[..i]),
        _ => format!("{head}…"),
    }
}

fn day_label(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%a %-d %b").to_string()).unwrap_or_default()
}

fn hhmm(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    Local.timestamp_millis_opt(ms).single().map(|t| t.format("%H:%M").to_string()).unwrap_or_default()
}

struct SentMessage {
    id: i64,
    text: String,
    at: i64,
    app: String,
    thread: String,
    group: bool,
    person_id: Option<String>,
}

fn sent_messages(conn: &Connection, since: i64, until: i64) -> Vec<SentMessage> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT m.id, m.text, m.ts_utc, c.app_name, c.title, COALESCE(c.is_group, 0),
                COALESCE(m.person_id, CASE WHEN COALESCE(c.is_group, 0) = 0 THEN
                    (SELECT i.person_id FROM messages i WHERE i.conversation_id = m.conversation_id
                       AND i.person_id IS NOT NULL ORDER BY i.ts_utc DESC LIMIT 1) END)
         FROM messages m JOIN conversations c ON c.id = m.conversation_id
         WHERE m.direction = 'outgoing' AND m.ts_utc >= ?1 AND m.ts_utc <= ?2 AND length(trim(m.text)) >= 2
         ORDER BY m.ts_utc DESC LIMIT 3000",
    ) else {
        return Vec::new();
    };
    stmt.query_map([since, until], |r| {
        Ok(SentMessage {
            id: r.get(0)?,
            text: r.get(1)?,
            at: r.get(2)?,
            app: r.get(3)?,
            thread: r.get(4)?,
            group: r.get::<_, i64>(5)? != 0,
            person_id: r.get(6)?,
        })
    })
    .map(|rows| rows.filter_map(Result::ok).collect())
    .unwrap_or_default()
}

struct Turn {
    id: i64,
    session: String,
    speaker: String,
    text: String,
    at: i64,
    person_id: Option<String>,
}

fn ask_turns(conn: &Connection, since: i64, until: i64) -> Vec<Turn> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT t.id, t.session_id, t.speaker, t.text, t.created_at, t.person_id
         FROM session_turns t JOIN sessions s ON s.id = t.session_id
         WHERE s.kind IN ('voice', 'chat') AND t.created_at >= ?1 AND t.created_at <= ?2
         ORDER BY t.created_at DESC, t.turn_index DESC LIMIT 400",
    ) else {
        return Vec::new();
    };
    let mut turns: Vec<Turn> = stmt
        .query_map([since, until], |r| {
            Ok(Turn { id: r.get(0)?, session: r.get(1)?, speaker: r.get(2)?, text: r.get(3)?, at: r.get(4)?, person_id: r.get(5)? })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    turns.reverse();
    turns
}

fn dismissed_tasks(conn: &Connection, since: i64, until: i64) -> Vec<(String, String, String, String, String, i64, Option<String>)> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, description, source_app_name, COALESCE(dismissal_classification, ''), COALESCE(dismissal_reasoning, ''),
                updated_at, person_id
         FROM tasks WHERE status = 'dismissed' AND updated_at >= ?1 AND updated_at <= ?2 ORDER BY updated_at DESC LIMIT 30",
    ) else {
        return Vec::new();
    };
    stmt.query_map([since, until], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn uses_between(conn: &Connection, from: i64, to: i64) -> Vec<String> {
    conn.prepare("SELECT DISTINCT procedure_id FROM procedure_uses WHERE used_at BETWEEN ?1 AND ?2")
        .and_then(|mut s| s.query_map([from, to], |r| r.get(0)).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default()
}

/// Everything the reflection pass reads, gathered by code so what the
/// model sees is bounded and every item has a token it can cite.
pub fn material(storage: &Storage, now: i64) -> Material {
    material_with(storage, now, &list(storage))
}

/// The same, as of `now` with the playbook given: nothing after `now` is
/// read (for the live pass `now` is the present, so this changes nothing),
/// which lets a past day's request be rebuilt (`procedure_export.rs`).
pub fn material_with(storage: &Storage, now: i64, all: &[Procedure]) -> Material {
    let since = now - WINDOW_MS;
    let mut text = String::new();
    let mut sources: HashMap<String, Source> = HashMap::new();
    let mut playbook: HashMap<String, String> = HashMap::new();
    let mut token_of: HashMap<String, String> = HashMap::new();

    // The playbook as it stands.
    let live: Vec<&Procedure> = all.iter().filter(|p| p.status == "active").collect();
    text.push_str("THE PLAYBOOK NOW (what Jelly already knows about how they work):\n");
    if live.is_empty() {
        text.push_str("  (empty)\n");
    }
    for (i, p) in live.iter().enumerate() {
        let token = format!("P{}", i + 1);
        playbook.insert(token.clone(), p.id.clone());
        token_of.insert(p.id.clone(), token.clone());
        let mut line = format!(
            "  {token} [{}{}{}; {}; for {} / against {}, {} day(s)] {}",
            p.kind,
            if p.scope.is_empty() { String::new() } else { format!(" · {}", p.scope) },
            p.person.as_deref().map(|n| format!(" · with {n}")).unwrap_or_default(),
            match (p.origin.as_str(), p.confidence.as_str()) {
                ("user", _) => "they told Jelly",
                (_, "user_confirmed") => "they confirmed it",
                (_, c) => c,
            },
            p.support,
            p.against,
            p.days_seen,
            p.title
        );
        if !p.body.is_empty() {
            line.push_str(&format!(" -- {}", p.body));
        }
        if !p.steps.is_empty() {
            line.push_str(&format!(" Steps: {}", p.steps.join(" → ")));
        }
        if !p.trigger.is_empty() {
            line.push_str(&format!(" When: {}", p.trigger));
        }
        text.push_str(&line);
        text.push('\n');
    }
    let rejected: Vec<&Procedure> = all.iter().filter(|p| p.status == "rejected").collect();
    if !rejected.is_empty() {
        text.push_str("\nREJECTED BY THEM (never propose these, or anything that means the same):\n");
        for p in rejected.iter().take(40) {
            text.push_str(&format!("  - [{}] {}\n", p.kind, p.title));
        }
    }

    // What they told Jelly about themselves.
    let mut said: Vec<crate::storage::Instruction> = Vec::new();
    for kind in ["about_me", "emphasize", "ignore"] {
        said.extend(storage.list_instructions(kind).into_iter().filter(|i| i.created_at <= now));
    }
    said.sort_by_key(|i| i.created_at);
    if !said.is_empty() {
        text.push_str("\nWHAT THEY TOLD JELLY (their own words):\n");
        for (n, i) in said.iter().rev().take(40).rev().enumerate() {
            let token = format!("I{}", n + 1);
            let label = match i.kind.as_str() {
                "emphasize" => "pay attention to: ",
                "ignore" => "ignore: ",
                _ => "",
            };
            text.push_str(&format!("  {token} ({}) {label}{}\n", day_label(i.created_at), clip(&i.text, 300)));
            sources.insert(token, Source { kind: "instruction", id: i.id.clone(), person_id: None, excerpt: i.text.clone(), at: i.created_at });
        }
    }

    // Conversations with Jelly, with the procedures that were in play when
    // Jelly answered -- a correction right after is evidence against them.
    let turns = storage.with_conn(|c| ask_turns(c, since, now));
    if !turns.is_empty() {
        text.push_str("\nTHEIR CONVERSATIONS WITH JELLY (oldest first; look for corrections, complaints and stated preferences):\n");
        let mut q = 0;
        let mut last_session = String::new();
        let user_turns: Vec<usize> = turns.iter().enumerate().filter(|(_, t)| t.speaker == "user").map(|(i, _)| i).collect();
        let keep_from = user_turns.len().saturating_sub(40);
        let first_kept = user_turns.get(keep_from).copied().unwrap_or(0);
        for t in turns.iter().skip(first_kept) {
            if t.session != last_session {
                text.push_str(&format!("  -- {} --\n", day_label(t.at)));
                last_session = t.session.clone();
            }
            if t.speaker == "user" {
                q += 1;
                let token = format!("Q{q}");
                text.push_str(&format!("  {token} they said: {}\n", clip(&t.text, 260)));
                sources.insert(
                    token,
                    Source { kind: "turn", id: t.id.to_string(), person_id: t.person_id.clone(), excerpt: t.text.clone(), at: t.at },
                );
            } else {
                let in_play: Vec<String> = storage
                    .with_conn(|c| uses_between(c, t.at - 180_000, t.at + 5_000))
                    .into_iter()
                    .filter_map(|id| token_of.get(&id).cloned())
                    .collect();
                let play = if in_play.is_empty() { String::new() } else { format!(" [playbook in play: {}]", in_play.join(", ")) };
                text.push_str(&format!("      Jelly: {}{play}\n", clip(&t.text, 220)));
            }
        }
    }

    // Tasks Jelly made that they threw away, with the reason found.
    let dismissed = storage.with_conn(|c| dismissed_tasks(c, since, now));
    if !dismissed.is_empty() {
        text.push_str("\nTASKS JELLY CREATED THAT THEY DISMISSED (Jelly's mistakes, with the reason found):\n");
        for (n, (id, desc, app, class, why, at, person)) in dismissed.iter().enumerate() {
            let token = format!("T{}", n + 1);
            let reason = match (class.is_empty(), why.is_empty()) {
                (true, true) => String::new(),
                (false, true) => format!(" -- {class}"),
                (true, false) => format!(" -- {}", clip(why, 200)),
                (false, false) => format!(" -- {class}: {}", clip(why, 200)),
            };
            text.push_str(&format!("  {token} ({}, from {app}) \"{}\"{reason}\n", day_label(*at), clip(desc, 160)));
            sources.insert(token, Source { kind: "task", id: id.clone(), person_id: person.clone(), excerpt: desc.clone(), at: *at });
        }
    }

    // Their days, as episodes.
    let mut episodes = storage.episodes_between(since, now);
    episodes.sort_by_key(|e| e.started_at);
    let episodes: Vec<_> = episodes.into_iter().filter(|e| e.duration_minutes >= 3).collect();
    let skip = episodes.len().saturating_sub(260);
    if !episodes.is_empty() {
        text.push_str("\nTHEIR DAYS (stretches of activity, oldest first):\n");
        let mut day = String::new();
        for (n, e) in episodes.iter().skip(skip).enumerate() {
            let d = day_label(e.started_at);
            if d != day {
                text.push_str(&format!("  {d}:\n"));
                day = d;
            }
            let token = format!("E{}", n + 1);
            let apps = if e.apps.is_empty() { String::new() } else { format!("; {}", e.apps.join(", ")) };
            text.push_str(&format!(
                "    {token} {} {}m [{}{apps}] {}{}\n",
                hhmm(e.started_at),
                e.duration_minutes,
                e.activity,
                clip(&e.title, 90),
                e.subject.as_deref().filter(|s| !s.is_empty() && !e.title.contains(*s)).map(|s| format!(" ({})", clip(s, 40))).unwrap_or_default()
            ));
            sources.insert(token, Source { kind: "episode", id: e.id.clone(), person_id: None, excerpt: e.title.clone(), at: e.started_at });
        }
    }

    // What they wrote, by app and thread: the material for style. A few
    // per thread so one busy chat cannot become "how they write".
    // Not from browser tabs: a mail page or a chatbot's answer read in a
    // browser comes through as "outgoing" lines that the reader never
    // wrote (seen in the first live pass, 2026-10-07: Gmail pages, an
    // assistant's answer and a web form were all "what they wrote").
    let sent: Vec<SentMessage> =
        storage.with_conn(|c| sent_messages(c, since, now)).into_iter().filter(|m| !Storage::is_browser_app(&m.app)).collect();
    if !sent.is_empty() {
        let mut per_app: HashMap<&str, usize> = HashMap::new();
        let mut per_thread: HashMap<(&str, &str), usize> = HashMap::new();
        let mut kept: Vec<&SentMessage> = Vec::new();
        for m in &sent {
            if kept.len() >= 150 {
                break;
            }
            let a = per_app.entry(m.app.as_str()).or_default();
            let t = per_thread.entry((m.app.as_str(), m.thread.as_str())).or_default();
            if *a >= 30 || *t >= 6 {
                continue;
            }
            *a += 1;
            *t += 1;
            kept.push(m);
        }
        kept.sort_by(|a, b| a.app.cmp(&b.app).then(a.thread.cmp(&b.thread)).then(a.at.cmp(&b.at)));
        text.push_str("\nWHAT THEY WROTE (messages they sent, by app and thread):\n");
        let mut where_ = (String::new(), String::new());
        let names: HashMap<String, String> = kept
            .iter()
            .filter_map(|m| m.person_id.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter_map(|pid| storage.person_display_name(&pid).map(|n| (pid, n)))
            .collect();
        for (n, m) in kept.iter().enumerate() {
            if (m.app.as_str(), m.thread.as_str()) != (where_.0.as_str(), where_.1.as_str()) {
                let who = m.person_id.as_ref().and_then(|p| names.get(p)).map(|n| format!(", to {n}")).unwrap_or_default();
                text.push_str(&format!(
                    "  {} -- \"{}\" ({}{who}):\n",
                    m.app,
                    clip(&m.thread, 60),
                    if m.group { "group" } else { "direct" }
                ));
                where_ = (m.app.clone(), m.thread.clone());
            }
            let token = format!("M{}", n + 1);
            text.push_str(&format!("    {token} ({}) {}\n", day_label(m.at), clip(&m.text, 220)));
            sources.insert(
                token,
                Source {
                    kind: "message",
                    id: m.id.to_string(),
                    person_id: m.person_id.clone(),
                    excerpt: m.text.clone(),
                    at: m.at,
                },
            );
        }
    }

    // What they changed in Studio drafts before posting them: the most
    // direct evidence there is of how they write on X or LinkedIn. A draft
    // posted exactly as written says the draft was right, which is not a
    // style.
    let edits: Vec<(String, String, String, i64, String)> = storage.with_conn(|c| {
        c.prepare(
            "SELECT id, parts, final_text, posted_at, platform FROM drafts
             WHERE status = 'posted' AND final_text IS NOT NULL AND posted_at >= ?1 AND posted_at <= ?2
             ORDER BY posted_at DESC LIMIT 20",
        )
        .and_then(|mut s| {
            s.query_map([now - 60 * DAY_MS, now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<i64>>(3)?.unwrap_or(0), r.get::<_, Option<String>>(4)?.unwrap_or_default()))
            })
                .map(|rows| rows.filter_map(Result::ok).collect())
        })
        .unwrap_or_default()
    });
    let edits: Vec<(String, String, String, i64, &str)> = edits
        .into_iter()
        .filter_map(|(id, parts, fin, at, platform)| {
            let draft = serde_json::from_str::<Vec<String>>(&parts).unwrap_or_default().join("\n\n");
            let on = if platform.eq_ignore_ascii_case("linkedin") { "LinkedIn" } else { "X" };
            (norm_title(&draft) != norm_title(&fin)).then_some((id, draft, fin, at, on))
        })
        .collect();
    if !edits.is_empty() {
        text.push_str("\nTHEIR EDITS TO JELLY'S DRAFTS (what Jelly wrote, then what they actually posted, and where):\n");
        for (n, (id, draft, fin, at, on)) in edits.iter().enumerate() {
            let token = format!("D{}", n + 1);
            let limit = if *on == "LinkedIn" { 900 } else { 400 };
            text.push_str(&format!(
                "  {token} ({}, on {on})\n    Jelly wrote: {}\n    They posted: {}\n",
                day_label(*at),
                clip(draft, limit),
                clip(fin, limit)
            ));
            sources.insert(token, Source { kind: "draft", id: id.clone(), person_id: None, excerpt: fin.clone(), at: *at });
        }
    }

    // How they make videos: their own work in
    // Edits as the window showed it, and what they said when judging a
    // cut Jelly made. Platform rules are the skill's; only their way is
    // learned here.
    let edits_work = storage.video_work_events(since, 24);
    let judged: Vec<_> = storage.list_instructions("video").into_iter().filter(|i| i.created_at <= now && i.created_at > since).collect();
    if !edits_work.is_empty() || !judged.is_empty() {
        text.push_str("\nTHEIR VIDEOS (V items: their own work in Instagram's Edits app as the screen showed it, and what they said about a cut Jelly made):\n");
        let mut n = 0;
        for (id, at, content) in edits_work.iter().rev() {
            n += 1;
            let token = format!("V{n}");
            let line: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
            text.push_str(&format!("  {token} ({}, in Edits) {}\n", day_label(*at), clip(&line, 320)));
            sources.insert(token, Source { kind: "video_work", id: id.to_string(), person_id: None, excerpt: clip(&line, 320), at: *at });
        }
        for i in judged {
            n += 1;
            let token = format!("V{n}");
            text.push_str(&format!("  {token} ({}, judging a cut) {}\n", day_label(i.created_at), clip(&i.text, 320)));
            sources.insert(token, Source { kind: "video_judged", id: i.id.to_string(), person_id: None, excerpt: i.text.clone(), at: i.created_at });
        }
    }

    // Their work with agents and code: a correction to any agent, and
    // what they did with a coding job, teach how they work.
    let work = crate::work_lessons::material(storage, since, now);
    if !work.is_empty() {
        text.push_str("\nTHEIR WORK WITH AGENTS AND CODE (J items: what they told their agents, in their own words, and coding jobs they pushed or discarded, with Jelly's check of each):\n");
        for (n, (line, kind, id, excerpt, at)) in work.iter().rev().take(40).rev().enumerate() {
            let token = format!("J{}", n + 1);
            text.push_str(&format!("  {token} ({}) {}\n", day_label(*at), clip(line, 360)));
            sources.insert(token, Source { kind: *kind, id: id.clone(), person_id: None, excerpt: clip(excerpt, 320), at: *at });
        }
    }

    Material { text, sources, playbook }
}

// -------------------------------------------------------------- reflection

pub const PROCEDURE_INSTRUCTIONS: &str = crate::named_prompt!("procedural.procedure_instructions", "You keep Smart Jelly's procedural memory for one person: HOW they do things, as opposed to facts about them. You are shown THE PLAYBOOK NOW (P items) and a few weeks of their own record, every item marked with a token. Return changes to the playbook.\n\nTHE FIVE KINDS\n- routine: something they do at a recurring time or point in their day or week. \"Clears email before starting work.\" \"Reviews the week's numbers on Friday afternoon.\" Evidence: E items on at least two different days. Do not state times or days yourself; Jelly measures them from the E items you cite.\n- workflow: the ordered steps they take for a recurring piece of work. \"Shipping a release: run the release script, then update the website, then email users.\" Put the steps in `steps`. Evidence: E items from at least two separate occasions showing the same sequence.\n- style: how they write in one app, or to one person: length, language and language mixing, formality, greetings and sign-offs, emoji, capitalisation, punctuation, phrases they reuse. Evidence: at least three M items, or a D item. `scope` is the app. Set `person` only when it is specific to one person. In `body`, quote their typical phrasing exactly as they wrote it, in whatever language they wrote it.\n- preference: how they like things done, including how they want Jelly to answer and help (then `scope` is \"jelly\"): length, format, tone, what to include or leave out, when to interrupt. Evidence: what they said (I, Q, J or D items), or the same choice made repeatedly.\n- lesson: something Jelly got wrong and should do differently, from a dismissed task (T) or a correction in conversation (Q). Write it as a rule for Jelly: \"Do not turn a newsletter's sign-off line into a task.\" `scope` is \"jelly\".\n\nOTHER ITEMS AND WHAT THEY TEACH\n- Videos (V items) are how they MAKE VIDEOS: their own work in their video editing app (lengths, formats, caption styles, where text sits, music, how cuts fall) and what they said when judging a cut Jelly made (\"Yes, export\", \"captions lower\", \"faster cuts\"). Learn them as `style` with `scope` \"videos · Instagram\" / \"videos · X\" / \"videos · LinkedIn\" / \"videos · YouTube\" when a platform is clear, or \"videos · <kind>\" for a kind of video that differs (tutorial, launch), else \"videos\". The title says the shape in a line (\"Reels for Instagram: 20 to 30 seconds, portrait, the strongest line in the first 3 seconds\"); the body keeps the specifics (caption style by name, text placement, music under the voice, one cut per sentence, how it ends). Never write what every video on a platform does (portrait format, the platform's time limit): only what THEY do. One judged cut is a hunch; the same choice twice is a pattern, and \"Yes, export\" confirms the cut's way.\n- Their work with agents and code (J items): what they told their agents in their own words, and coding jobs they pushed or discarded with Jelly's check. A correction to an agent (\"never touch generated files\", \"always ask before posting\") is a lesson or preference like a correction in conversation; a discarded job whose check names what was wrong is a lesson. Write it as a rule for every assistant, with `scope` naming the kind of work. One is a hunch unless they said it as a rule; the same correction twice is a pattern.\n- Edits to drafts (D items) are how they write on X or LinkedIn, in their own hand: what they cut, add, reword or reorder before posting. Learn them as a style or preference with `scope` \"X\" or \"LinkedIn\", as the D item says, written as a rule for drafting (\"Cut the opening question; start with the result\"). One edit is a hunch; the same change in several drafts is a pattern: reinforce the existing item rather than adding a new one.\n\nWHAT MAKES A GOOD ITEM\n- It says what to DO: specific enough to act on, general enough to apply again. A fact is not a procedure (\"works on a wallet app\" is a fact). A one-off is not a procedure.\n- `title`: one plain line, at most about 12 words. `body`: one to three sentences that keep the specifics: the actual words, times, tools, order, numbers. Never water it down; the specifics are the value.\n- `trigger`: when it applies, in a few words (\"replying to a client by email\", \"after a call\").\n- The person reads their own playbook, so never refer to them in the third person or by name. Write how Jelly should help as an instruction (\"Turn the mic off on \\\"bye bye\\\"\", \"Short task titles, details underneath\") and what they do as a plain description without a subject (\"Short Hinglish lines to set up a call\", \"Clears mail before starting work\").\n- Write in English, except quoted phrasing, which stays exactly as they wrote it.\n- Never include passwords, codes, account numbers, addresses or anything secret.\n\nOPERATIONS\n- add: a new item. Needs evidence that meets its kind's bar above.\n- reinforce: new evidence for an existing P item, unchanged.\n- revise: new evidence that refines or corrects a P item. Give the full new title, body, steps and trigger; keep everything from the old version that is still true.\n- contradict: evidence that they do the opposite of a P item, or that they corrected Jelly while it was in play (an answer marked \"[playbook in play: ...]\" followed by a correction).\n- retire: a P item is clearly no longer true. Give a short `reason`.\n\nRULES\n- Cite evidence ONLY by the tokens shown (E3, M12, Q4, T2, I1, J2, D1, V3). Never invent a token. Every operation except retire needs evidence.\n- Prefer reinforce or revise over adding a near-duplicate of a P item.\n- Never propose anything listed under REJECTED BY THEM, or anything that means the same.\n- Items marked \"they told Jelly\" or \"they confirmed it\" are theirs: you may reinforce or contradict them, never revise or retire them.\n- At most 12 operations. Return an empty list when nothing new is supported: that is a good answer.\n\nRespond with one JSON object and nothing else:\n{\"operations\": [\n  {\"op\": \"add\", \"kind\": \"style\", \"scope\": \"WhatsApp\", \"person\": \"\", \"title\": \"...\", \"body\": \"...\", \"steps\": [], \"trigger\": \"...\", \"evidence\": [\"M3\", \"M7\", \"M9\"]},\n  {\"op\": \"reinforce\", \"id\": \"P2\", \"evidence\": [\"E14\", \"E20\"]},\n  {\"op\": \"revise\", \"id\": \"P5\", \"title\": \"...\", \"body\": \"...\", \"steps\": [], \"trigger\": \"...\", \"evidence\": [\"Q3\"]},\n  {\"op\": \"contradict\", \"id\": \"P1\", \"evidence\": [\"Q8\"]},\n  {\"op\": \"retire\", \"id\": \"P4\", \"reason\": \"...\"}\n]}");

#[derive(Deserialize, Default, Debug)]
#[serde(default)]
struct Op {
    op: String,
    id: String,
    kind: String,
    scope: String,
    person: String,
    title: String,
    body: String,
    steps: Vec<String>,
    trigger: String,
    evidence: Vec<String>,
    reason: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Ops {
    operations: Vec<Op>,
}

#[derive(Debug, Default, Serialize, Clone)]
pub struct LearnReport {
    pub added: usize,
    pub reinforced: usize,
    pub revised: usize,
    pub contradicted: usize,
    pub retired: usize,
    pub dropped: Vec<String>,
}

fn norm_token(t: &str) -> String {
    t.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_uppercase()
}

fn norm_title(t: &str) -> String {
    t.to_lowercase().chars().filter(|c| c.is_alphanumeric() || c.is_whitespace()).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn distinct_days(sources: &[&Source]) -> usize {
    use chrono::{Local, TimeZone};
    sources
        .iter()
        .filter_map(|s| Local.timestamp_millis_opt(s.at).single().map(|t| t.date_naive()))
        .collect::<HashSet<_>>()
        .len()
}

/// Whether the evidence cited meets the bar for an item of this kind to
/// be added at all. Confirmation has its own, higher bar (`decide`).
pub fn enough_to_add(kind: &str, sources: &[&Source]) -> Result<(), String> {
    let of = |k: &str| sources.iter().filter(|s| s.kind == k).copied().collect::<Vec<_>>();
    match kind {
        "routine" | "workflow" => {
            let eps = of("episode");
            if distinct_days(&eps) >= 2 { Ok(()) } else { Err(format!("{kind} needs episodes on two different days")) }
        }
        "style" => {
            // Distinct texts: the same message captured twice, or one
            // template pasted to three people, is one way of writing.
            let distinct: HashSet<String> = of("message").iter().map(|m| norm_title(&m.excerpt)).collect();
            // A draft they rewrote before posting is their style written
            // out by hand: one is enough to start a hunch.
            if distinct.len() >= 3 || !of("draft").is_empty() {
                Ok(())
            } else {
                Err("style needs at least three different messages they sent, or a draft they edited".into())
            }
        }
        "preference" => {
            let said = of("instruction").len() + of("turn").len() + of("draft").len() + of("agent_turn").len();
            if said >= 1 || (sources.len() >= 3 && distinct_days(sources) >= 2) {
                Ok(())
            } else {
                Err("preference needs them saying it, or three choices on two days".into())
            }
        }
        "lesson" => {
            if of("task").len() + of("turn").len() + of("agent_turn").len() + of("coding_job").len() >= 1 { Ok(()) } else { Err("lesson needs a dismissed task or a correction".into()) }
        }
        other => Err(format!("unknown kind {other:?}")),
    }
}

fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0f32, 0f32, 0f32);
    for (x, y) in a.iter().zip(b) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 { 0.0 } else { dot / (na.sqrt() * nb.sqrt()) }
}

/// The existing item a proposed one duplicates, if any: same kind and the
/// same title once normalised, or close in meaning.
fn duplicate_of(existing: &[Procedure], kind: &str, title: &str, vec: Option<&[f32]>) -> Option<Procedure> {
    let t = norm_title(title);
    let same_kind = existing.iter().filter(|p| p.kind == kind && p.status != "retired");
    let mut best: Option<(f32, &Procedure)> = None;
    for p in same_kind {
        if norm_title(&p.title) == t {
            return Some(p.clone());
        }
        if let (Some(v), Some(e)) = (vec, p.embedding.as_deref()) {
            let c = cosine(v, e);
            if c >= DUPLICATE_COSINE && best.is_none_or(|(b, _)| c > b) {
                best = Some((c, p));
            }
        }
    }
    best.map(|(_, p)| p.clone())
}

/// Applies the model's operations. Every one is checked against what the
/// model was actually shown; anything that fails is dropped and named in
/// the report, never half-applied.
pub fn apply(storage: &Storage, m: &Material, raw: &str, embed: EmbedFn, now: i64) -> LearnReport {
    let mut report = LearnReport::default();
    let start = raw.find('{').unwrap_or(0);
    let end = raw.rfind('}').map(|i| i + 1).unwrap_or(raw.len());
    let ops: Ops = serde_json::from_str(raw.get(start..end).unwrap_or("")).unwrap_or_default();

    // Embed every new or rewritten text in one call, for dedup now and
    // retrieval later.
    let to_embed: Vec<(usize, String)> = ops
        .operations
        .iter()
        .take(MAX_OPS)
        .enumerate()
        .filter(|(_, o)| matches!(o.op.as_str(), "add" | "revise") && !o.title.trim().is_empty())
        .map(|(i, o)| (i, format!("{} {}: {}. {} {}", o.kind, o.scope, o.title, o.body, o.steps.join("; "))))
        .collect();
    let vecs: HashMap<usize, Vec<f32>> = if to_embed.is_empty() {
        HashMap::new()
    } else {
        let texts: Vec<String> = to_embed.iter().map(|(_, t)| t.clone()).collect();
        match embed(&texts) {
            Ok(v) if v.len() == texts.len() => to_embed.iter().map(|(i, _)| *i).zip(v).collect(),
            _ => HashMap::new(),
        }
    };

    for (i, o) in ops.operations.iter().take(MAX_OPS).enumerate() {
        let cited: Vec<&Source> = {
            let mut seen = HashSet::new();
            o.evidence.iter().map(|t| norm_token(t)).filter(|t| seen.insert(t.clone())).filter_map(|t| m.sources.get(&t)).collect()
        };
        let target = m.playbook.get(&norm_token(&o.id)).cloned();
        let existing = storage.with_conn(|c| select(c, "WHERE p.status IN ('active', 'rejected')", &[]));
        let theirs = |id: &str| existing.iter().find(|p| p.id == id).is_some_and(|p| p.origin == "user" || p.confidence == "user_confirmed");
        match o.op.as_str() {
            "add" => {
                let kind = o.kind.trim();
                let title = clip(o.title.trim(), 140);
                if title.is_empty() {
                    report.dropped.push("add without a title".into());
                    continue;
                }
                if let Err(why) = enough_to_add(kind, &cited) {
                    report.dropped.push(format!("\"{title}\": {why}"));
                    continue;
                }
                let vec = vecs.get(&i);
                if let Some(dup) = duplicate_of(&existing, kind, &title, vec.map(|v| v.as_slice())) {
                    if dup.status == "rejected" {
                        report.dropped.push(format!("\"{title}\": they rejected this before"));
                        continue;
                    }
                    storage.with_conn(|c| {
                        for s in &cited {
                            add_evidence_conn(c, &dup.id, "for", s);
                        }
                        recount_conn(c, &dup.id, now);
                        if dup.kind == "routine" {
                            let when = routine_trigger_conn(c, &dup.id);
                            let _ = c.execute("UPDATE procedures SET trigger = ?2 WHERE id = ?1", params![dup.id, when]);
                        }
                    });
                    report.reinforced += 1;
                    continue;
                }
                // The person it is about: by name, else the one person every
                // cited source shares.
                let person_id = if o.person.trim().is_empty() {
                    None
                } else {
                    storage.find_person_by_name(o.person.trim()).or_else(|| {
                        let ids: HashSet<&String> = cited.iter().filter_map(|s| s.person_id.as_ref()).collect();
                        (ids.len() == 1 && cited.iter().all(|s| s.person_id.is_some())).then(|| ids.into_iter().next().unwrap().clone())
                    })
                };
                let scope = if matches!(kind, "lesson") { SCOPE_JELLY.to_string() } else { clip(o.scope.trim(), 60) };
                let steps: Vec<String> = o.steps.iter().map(|s| clip(s, 160)).filter(|s| !s.is_empty()).take(12).collect();
                let id = storage.with_conn(|c| {
                    let id = insert_conn(
                        c,
                        &Draft {
                            kind,
                            scope: &scope,
                            person_id: person_id.as_deref(),
                            title: &title,
                            body: &clip(&o.body, 600),
                            steps: &steps,
                            trigger: if kind == "routine" { "" } else { o.trigger.trim() },
                        },
                        "learned",
                        "tentative",
                        now,
                    );
                    for s in &cited {
                        add_evidence_conn(c, &id, "for", s);
                    }
                    if let Some(v) = vec {
                        set_embedding_conn(c, &id, v);
                    }
                    if kind == "routine" {
                        let when = routine_trigger_conn(c, &id);
                        let _ = c.execute("UPDATE procedures SET trigger = ?2 WHERE id = ?1", params![id, when]);
                    }
                    recount_conn(c, &id, now);
                    id
                });
                println!("[procedures] learned {kind} {id}: {title}");
                report.added += 1;
            }
            "reinforce" | "revise" | "contradict" => {
                let Some(id) = target else {
                    report.dropped.push(format!("{} of an unknown item {:?}", o.op, o.id));
                    continue;
                };
                if cited.is_empty() {
                    report.dropped.push(format!("{} of {} without evidence it was shown", o.op, o.id));
                    continue;
                }
                let stance = if o.op == "contradict" { "against" } else { "for" };
                let old = existing.iter().find(|p| p.id == id).cloned();
                let mut revised = false;
                if o.op == "revise" && !theirs(&id) {
                    if let Some(old) = &old {
                        let new_title = clip(o.title.trim(), 140);
                        let new_body = clip(o.body.trim(), 600);
                        let old_len = old.body.chars().count() + old.title.chars().count();
                        let new_len = new_body.chars().count() + new_title.chars().count();
                        // Brevity bias: a revision that throws away more
                        // than half of what was known is a summary of the
                        // item, not a refinement of it.
                        if new_title.is_empty() || new_len * 2 < old_len {
                            report.dropped.push(format!("revision of \"{}\" would lose most of it", old.title));
                        } else {
                            let steps: Vec<String> = o.steps.iter().map(|s| clip(s, 160)).filter(|s| !s.is_empty()).take(12).collect();
                            let steps = if steps.is_empty() { old.steps.clone() } else { steps };
                            let trigger = if old.kind == "routine" || o.trigger.trim().is_empty() { old.trigger.clone() } else { o.trigger.trim().to_string() };
                            storage.with_conn(|c| {
                                let _ = c.execute(
                                    "UPDATE procedures SET title = ?2, body = ?3, steps = ?4, trigger = ?5, embedding = ?6, updated_at = ?7 WHERE id = ?1",
                                    params![
                                        id,
                                        new_title,
                                        new_body,
                                        serde_json::to_string(&steps).unwrap_or_else(|_| "[]".into()),
                                        trigger,
                                        vecs.get(&i).map(|v| to_blob(v)),
                                        now
                                    ],
                                );
                            });
                            revised = true;
                        }
                    }
                }
                storage.with_conn(|c| {
                    for s in &cited {
                        add_evidence_conn(c, &id, stance, s);
                    }
                    recount_conn(c, &id, now);
                    if old.as_ref().is_some_and(|p| p.kind == "routine") {
                        let when = routine_trigger_conn(c, &id);
                        if !when.is_empty() {
                            let _ = c.execute("UPDATE procedures SET trigger = ?2 WHERE id = ?1", params![id, when]);
                        }
                    }
                });
                match (o.op.as_str(), revised) {
                    ("contradict", _) => report.contradicted += 1,
                    (_, true) => report.revised += 1,
                    _ => report.reinforced += 1,
                }
            }
            "retire" => {
                let Some(id) = target else {
                    report.dropped.push(format!("retire of an unknown item {:?}", o.id));
                    continue;
                };
                if theirs(&id) {
                    report.dropped.push(format!("retire of {}: it is theirs", o.id));
                    continue;
                }
                let reason = clip(if o.reason.trim().is_empty() { "no longer true" } else { o.reason.trim() }, 200);
                storage.with_conn(|c| {
                    let _ = c.execute(
                        "UPDATE procedures SET status = 'retired', retired_reason = ?2, updated_at = ?3 WHERE id = ?1 AND status = 'active'",
                        params![id, reason, now],
                    );
                });
                report.retired += 1;
            }
            other => report.dropped.push(format!("unknown operation {other:?}")),
        }
    }
    report
}

/// Housekeeping after a pass: routines nobody has seen in weeks go, the
/// weakest guesses go when the playbook is too long, old use records go.
fn maintain(storage: &Storage, now: i64) -> usize {
    storage.with_conn(|c| {
        let mut retired = c
            .execute(
                "UPDATE procedures SET status = 'retired', retired_reason = 'not seen for weeks', updated_at = ?1
                 WHERE status = 'active' AND origin = 'learned' AND confidence <> 'user_confirmed'
                   AND kind IN ('routine', 'workflow') AND last_seen_at < ?2",
                params![now, now - RETIRE_UNSEEN_MS],
            )
            .unwrap_or(0);
        let learned: i64 = c
            .query_row("SELECT COUNT(*) FROM procedures WHERE status = 'active' AND origin = 'learned'", [], |r| r.get(0))
            .unwrap_or(0);
        let over = learned - MAX_ACTIVE_LEARNED as i64;
        if over > 0 {
            retired += c
                .execute(
                    "UPDATE procedures SET status = 'retired', retired_reason = 'the playbook was full', updated_at = ?1
                     WHERE id IN (SELECT id FROM procedures WHERE status = 'active' AND origin = 'learned' AND confidence = 'tentative'
                                  ORDER BY (support + 1.0) / (support + against + 2.0), last_seen_at LIMIT ?2)",
                    params![now, over],
                )
                .unwrap_or(0);
        }
        let _ = c.execute("DELETE FROM procedure_uses WHERE used_at < ?1", [now - USES_KEPT_MS]);
        retired
    })
}

type ModelFn<'a> = &'a dyn Fn(&str, &str) -> Result<String, String>;

/// One reflection pass, with the model and the embedder passed in so the
/// whole pipeline is testable without a network.
pub fn learn_with(storage: &Storage, now: i64, model: ModelFn, embed: EmbedFn) -> Result<LearnReport, String> {
    let m = material(storage, now);
    if m.sources.is_empty() {
        return Ok(LearnReport::default());
    }
    let raw = model(PROCEDURE_INSTRUCTIONS, &m.text)?;
    let mut report = apply(storage, &m, &raw, embed, now);
    report.retired += maintain(storage, now);
    embed_missing(storage, embed, 40);
    storage.set_string_setting(KEY_LEARNED_AT, &now.to_string());
    Ok(report)
}

pub fn learn_now(app: &AppHandle) -> Result<LearnReport, String> {
    let storage = app.state::<Storage>();
    let report = learn_with(
        &storage,
        crate::jobs::now_ms(),
        &|system, prompt| crate::deliberation::learn_procedures(system, prompt).map_err(|e| e.0),
        &|texts| crate::openai::embed_batch(texts).map_err(|e| e.0),
    )?;
    println!(
        "[procedures] pass: +{} added, {} reinforced, {} revised, {} contradicted, {} retired, {} dropped",
        report.added,
        report.reinforced,
        report.revised,
        report.contradicted,
        report.retired,
        report.dropped.len()
    );
    for d in &report.dropped {
        println!("[procedures]   dropped: {d}");
    }
    use tauri::Emitter;
    let _ = app.emit("procedures-changed", ());
    Ok(report)
}

/// Queues a pass when the last one is older than `LEARN_EVERY_MS`.
pub fn enqueue_if_due(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let last = storage.get_string_setting(KEY_LEARNED_AT, "0").parse::<i64>().unwrap_or(0);
    if crate::jobs::now_ms() - last < LEARN_EVERY_MS {
        return;
    }
    enqueue(&storage);
}

pub fn enqueue(storage: &Storage) {
    let payload = serde_json::json!({});
    if storage.has_queued_job(crate::jobs::KIND_LEARN_PROCEDURES, &payload.to_string()) {
        return;
    }
    storage.enqueue_job(crate::jobs::KIND_LEARN_PROCEDURES, &payload, None);
}

// --------------------------------------------------------------- retrieval

/// What the caller knows about where help is going.
#[derive(Default, Clone, Copy)]
pub struct Want<'a> {
    pub app: Option<&'a str>,
    pub person_id: Option<&'a str>,
    /// Only these kinds, when set.
    pub kinds: Option<&'a [&'a str]>,
}

fn confidence_weight(p: &Procedure) -> f64 {
    if p.origin == "user" {
        return 1.0;
    }
    match p.confidence.as_str() {
        "user_confirmed" => 1.0,
        "confirmed" => 0.85,
        _ => 0.55,
    }
}

/// Laplace-smoothed share of evidence that was for it.
fn utility(p: &Procedure) -> f64 {
    if p.origin == "user" || p.confidence == "user_confirmed" {
        return 1.0;
    }
    (p.support as f64 + 1.0) / (p.support as f64 + p.against as f64 + 2.0)
}

fn recency(p: &Procedure, now: i64) -> f64 {
    let days = ((now - p.last_seen_at.max(p.updated_at)).max(0) as f64) / DAY_MS as f64;
    0.5 + 0.5 * (-days / 45.0).exp()
}

/// How well one procedure matches the question and the place. 0 is no
/// match; around 1 is a strong one.
fn relevance(p: &Procedure, terms: &[String], qvec: Option<&[f32]>, want: &Want) -> f64 {
    let hay = format!(
        "{} {} {} {} {} {}",
        p.title,
        p.body,
        p.trigger,
        p.scope,
        p.steps.join(" "),
        p.person.as_deref().unwrap_or("")
    )
    .to_lowercase();
    let lexical = if terms.is_empty() {
        0.0
    } else {
        terms.iter().filter(|t| hay.contains(t.as_str())).count() as f64 / terms.len() as f64
    };
    let semantic = match (qvec, p.embedding.as_deref()) {
        (Some(q), Some(e)) => ((cosine(q, e) as f64 - 0.25) / 0.30).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let mut r = lexical.max(semantic);
    if let (Some(want_pid), Some(pid)) = (want.person_id, p.person_id.as_deref()) {
        if want_pid == pid {
            r += 0.6;
        }
    }
    if let Some(app) = want.app {
        if !p.scope.is_empty() && p.scope.eq_ignore_ascii_case(app) {
            r += 0.35;
        }
    }
    r
}

/// The procedures that apply, best first: relevance x confidence x
/// support ratio x recency, admitted only above a relevance floor.
pub fn rank(storage: &Storage, query: &str, qvec: Option<&[f32]>, want: &Want, k: usize, now: i64) -> Vec<Procedure> {
    let terms = if query.trim().is_empty() { Vec::new() } else { crate::retrieval::extract_keywords(query) };
    let mut scored: Vec<(f64, Procedure)> = active(storage)
        .into_iter()
        .filter(|p| want.kinds.is_none_or(|ks| ks.contains(&p.kind.as_str())))
        .filter_map(|p| {
            let rel = relevance(&p, &terms, qvec, want);
            (rel >= 0.25).then(|| (rel * confidence_weight(&p) * utility(&p) * recency(&p, now), p))
        })
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().take(k).map(|(_, p)| p).collect()
}

/// How the reader wants Jelly to answer and help, as they said or
/// confirmed it. Goes into every prompt, like their standing instructions.
pub fn standing(storage: &Storage, now: i64) -> Vec<Procedure> {
    let mut out: Vec<Procedure> = active(storage)
        .into_iter()
        .filter(|p| p.scope.eq_ignore_ascii_case(SCOPE_JELLY) && p.confidence != "tentative")
        .collect();
    out.sort_by(|a, b| {
        (utility(b) * recency(b, now)).partial_cmp(&(utility(a) * recency(a, now))).unwrap_or(std::cmp::Ordering::Equal)
    });
    out.truncate(5);
    out
}

fn example_for(storage: &Storage, p: &Procedure) -> Option<String> {
    if p.kind != "style" {
        return None;
    }
    evidence(storage, &p.id, 3)
        .into_iter()
        .find(|e| e.stance == "for" && e.source_kind == "message")
        .map(|e| format!("e.g. \"{}\"", clip(&e.excerpt, 90)))
}

/// One way as a prompt line (the picker's block).
pub(crate) fn line_of(storage: &Storage, p: &Procedure) -> String {
    line(storage, p, false)
}

fn line(storage: &Storage, p: &Procedure, detailed: bool) -> String {
    let mut tag = vec![if p.scope.eq_ignore_ascii_case(SCOPE_JELLY) { "how to help".to_string() } else { p.kind.clone() }];
    if !p.scope.is_empty() && !p.scope.eq_ignore_ascii_case(SCOPE_JELLY) {
        tag.push(p.scope.clone());
    }
    if let Some(n) = &p.person {
        tag.push(format!("with {n}"));
    }
    let mut s = format!("- [{}] {}", tag.join(" · "), p.title.trim_end_matches('.'));
    if !p.body.is_empty() {
        s.push_str(&format!(". {}", p.body));
    }
    if !p.trigger.is_empty() {
        s.push_str(&format!(" When: {}.", p.trigger.trim_end_matches('.')));
    }
    if !p.steps.is_empty() {
        let steps: Vec<String> = p.steps.iter().enumerate().map(|(i, st)| format!("{}) {st}", i + 1)).collect();
        s.push_str(&format!(" Steps: {}", steps.join(" ")));
    }
    if detailed {
        let mut seen = HashSet::new();
        let ex: Vec<String> = evidence(storage, &p.id, 8)
            .into_iter()
            .filter(|e| e.stance == "for" && seen.insert(norm_title(&e.excerpt)))
            .take(3)
            .map(|e| format!("\"{}\"", clip(&e.excerpt, 90)))
            .collect();
        if !ex.is_empty() {
            s.push_str(&format!(" Seen in: {}", ex.join("; ")));
        }
    } else if let Some(e) = example_for(storage, p) {
        s.push(' ');
        s.push_str(&e);
    }
    let how_sure = match (p.origin.as_str(), p.confidence.as_str()) {
        ("user", _) => "they told Jelly".to_string(),
        (_, "user_confirmed") => "they confirmed this".to_string(),
        (_, "confirmed") if p.days_seen > 1 => format!("seen on {} days", p.days_seen),
        (_, "confirmed") => "they said so".to_string(),
        _ => format!("hunch, seen on {} day{}", p.days_seen, if p.days_seen == 1 { "" } else { "s" }),
    };
    s.push_str(&format!(" ({how_sure})"));
    s
}

const HEADER: &str = "HOW THE USER WORKS (procedural memory, learned from what they actually do and say). Use it to shape HOW you help: \
the format, tone, order and timing they prefer, and drafts in their own voice. A hunch is a pattern seen only a few times: follow it \
quietly, never state it as fact, and never recite this list.";

fn render(storage: &Storage, ps: &[Procedure]) -> String {
    if ps.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = ps.iter().map(|p| line(storage, p, false)).collect();
    format!("{HEADER}\n{}\n\n", lines.join("\n"))
}

/// The block for one question: their standing preferences about Jelly,
/// then the few procedures that fit this question, app and person.
/// Records what it used, for credit assignment.
pub fn block_for(storage: &Storage, query: &str, qvec: Option<&[f32]>, want: &Want, k: usize, surface: &str) -> String {
    let now = crate::jobs::now_ms();
    let mut ps = standing(storage, now);
    for p in rank(storage, query, qvec, want, k + ps.len(), now) {
        if ps.len() >= k + 5 {
            break;
        }
        if !ps.iter().any(|q| q.id == p.id) {
            ps.push(p);
        }
    }
    let ids: Vec<String> = ps.iter().map(|p| p.id.clone()).collect();
    note_used(storage, &ids, surface);
    render(storage, &ps)
}

/// As `block_for`, embedding the query itself. For callers that do not
/// already have its vector; a failed embedding falls back to words.
pub fn block_for_text(storage: &Storage, query: &str, want: &Want, k: usize, surface: &str) -> String {
    if active(storage).is_empty() {
        return String::new();
    }
    let qvec = if query.trim().is_empty() {
        None
    } else {
        crate::openai::embed_query(query).ok()
    };
    block_for(storage, query, qvec.as_deref(), want, k, surface)
}

/// As `block_for_text`, one line per procedure, so a caller can give each
/// its own reference (`next_step.rs`: a "you usually…" must cite one).
pub fn lines_for_text(storage: &Storage, query: &str, want: &Want, k: usize, surface: &str) -> Vec<String> {
    if active(storage).is_empty() {
        return Vec::new();
    }
    let now = crate::jobs::now_ms();
    let qvec = if query.trim().is_empty() {
        None
    } else {
        crate::openai::embed_query(query).ok()
    };
    let mut ps = standing(storage, now);
    for p in rank(storage, query, qvec.as_deref(), want, k, now) {
        if !ps.iter().any(|q| q.id == p.id) {
            ps.push(p);
        }
    }
    ps.truncate(k + 3);
    let ids: Vec<String> = ps.iter().map(|p| p.id.clone()).collect();
    note_used(storage, &ids, surface);
    ps.iter().map(|p| line(storage, p, false)).collect()
}

/// For a prompt with no question yet (the voice agent's system prompt):
/// their standing preferences, then the confirmed procedures that have
/// been most useful lately.
pub fn standing_block(storage: &Storage, surface: &str) -> String {
    let now = crate::jobs::now_ms();
    let mut ps = standing(storage, now);
    let mut rest: Vec<Procedure> = active(storage)
        .into_iter()
        .filter(|p| p.confidence != "tentative" && !ps.iter().any(|q| q.id == p.id))
        .collect();
    rest.sort_by(|a, b| {
        (utility(b) * recency(b, now)).partial_cmp(&(utility(a) * recency(a, now))).unwrap_or(std::cmp::Ordering::Equal)
    });
    ps.extend(rest.into_iter().take(6));
    let ids: Vec<String> = ps.iter().map(|p| p.id.clone()).collect();
    note_used(storage, &ids, surface);
    render(storage, &ps)
}

/// The `how_they_work` memory tool: matching procedures with their steps
/// and what they were learned from.
pub fn tool_answer(storage: &Storage, query: &str, person: Option<&str>) -> String {
    let person_id = person.filter(|p| !p.trim().is_empty()).and_then(|p| storage.find_person_by_name(p.trim()));
    let want = Want { app: None, person_id: person_id.as_deref(), kinds: None };
    let now = crate::jobs::now_ms();
    let qvec = crate::openai::embed_query(query).ok();
    let ps = rank(storage, query, qvec.as_deref(), &want, 6, now);
    if ps.is_empty() {
        return "Jelly has not learned anything about how they do that yet.".into();
    }
    let ids: Vec<String> = ps.iter().map(|p| p.id.clone()).collect();
    note_used(storage, &ids, "tool");
    ps.iter().map(|p| line(storage, p, true)).collect::<Vec<_>>().join("\n")
}

/// How they write on X, for Studio drafting: every active style or
/// preference scoped to X, plus styles that hold everywhere. All of them,
/// not ranked -- there are few, and each is a rule the draft must follow.
/// How Jelly should talk to them (scope "jelly") is not about their posts
/// and stays out.
pub fn x_writing_block(storage: &Storage) -> String {
    writing_block(storage, "x")
}

/// The reader's learned writing rules for one platform ("x" or
/// "linkedin"): those scoped to it, plus unscoped style.
pub fn writing_block(storage: &Storage, platform: &str) -> String {
    let linkedin = platform.eq_ignore_ascii_case("linkedin");
    let on = |s: &str| {
        let s = s.trim().to_lowercase();
        if linkedin { s.contains("linkedin") } else { matches!(s.as_str(), "x" | "x.com" | "twitter") }
    };
    let ps: Vec<Procedure> = active(storage)
        .into_iter()
        .filter(|p| matches!(p.kind.as_str(), "style" | "preference"))
        .filter(|p| on(&p.scope) || (p.kind == "style" && p.scope.trim().is_empty()))
        .take(10)
        .collect();
    if ps.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = ps.iter().map(|p| p.id.clone()).collect();
    note_used(storage, &ids, "draft");
    let lines: Vec<String> = ps.iter().map(|p| line(storage, p, false)).collect();
    format!(
        "HOW THEY WRITE ON {} (learned from their own posts and from how they edited Jelly's drafts; follow these, a hunch more lightly):\n{}\n",
        if linkedin { "LINKEDIN" } else { "X" },
        lines.join("\n")
    )
}

/// How the reader writes, for dictation (dictate.rs): their style
/// procedures from any app, and preferences about writing. The polish
/// pass shapes a spoken sentence to this before typing it.
pub fn dictation_block(storage: &Storage) -> String {
    // Which of their ways bear on writing as them is the model's call, from
    // all of them (understanding over matching; this used to be
    // a list of words like "writ" and "email").
    let picked = crate::picker::pick(storage, "Writing a message, reply or post as them, in their own voice and style.", 2_500, "dictation");
    let ps: Vec<Procedure> = active(storage).into_iter().filter(|p| picked.procedure_ids.contains(&p.id)).collect();
    if ps.is_empty() {
        return String::new();
    }
    let lines: Vec<String> = ps.iter().map(|p| line(storage, p, false)).collect();
    format!("HOW THEY WRITE (learned from their own messages; keep to it):\n{}\n", lines.join("\n"))
}

/// The confirmed ways that most define how they work across everything,
/// as the model picks them for their profile; the newest when it can't be
/// asked.
pub fn profile_lines_picked(storage: &Storage) -> Vec<String> {
    let firm: Vec<Procedure> = active(storage).into_iter().filter(|p| p.confidence != "tentative").collect();
    if firm.len() <= 12 {
        return profile_lines(storage);
    }
    let picked = crate::picker::pick(storage, "Writing a short portrait of this person for every assistant to read: the ways of working that most define how they work across everything they do.", 2_500, "profile");
    let lines: Vec<String> = firm
        .iter()
        .filter(|p| picked.procedure_ids.contains(&p.id))
        .map(|p| {
            let mut s = format!("  - [{}] {}", p.kind, p.title);
            if !p.trigger.is_empty() {
                s.push_str(&format!(" ({})", p.trigger));
            }
            s
        })
        .collect();
    if lines.is_empty() { profile_lines(storage) } else { lines }
}

/// Confirmed procedures, for the profile's material, newest first.
pub fn profile_lines(storage: &Storage) -> Vec<String> {
    active(storage)
        .into_iter()
        .filter(|p| p.confidence != "tentative")
        .take(12)
        .map(|p| {
            let mut s = format!("  - [{}] {}", p.kind, p.title);
            if !p.trigger.is_empty() {
                s.push_str(&format!(" ({})", p.trigger));
            }
            s
        })
        .collect()
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PROCEDURE_INSTRUCTIONS.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = DAY_MS;

    fn now() -> i64 {
        crate::jobs::now_ms()
    }

    fn sql(storage: &Storage, q: &str, p: &[&dyn rusqlite::ToSql]) {
        storage.with_conn(|c| c.execute(q, p).unwrap_or_else(|e| panic!("{q}: {e}")));
    }

    fn one<T: rusqlite::types::FromSql>(storage: &Storage, q: &str, p: &[&dyn rusqlite::ToSql]) -> T {
        storage.with_conn(|c| c.query_row(q, p, |r| r.get::<_, T>(0)).unwrap_or_else(|e| panic!("{q}: {e}")))
    }

    fn no_embed(_: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Err("offline".into())
    }

    /// Five outgoing WhatsApp messages to one person over five days.
    fn seed_messages(storage: &Storage, t: i64) {
        sql(storage, "INSERT INTO people (id, display_name, created_at) VALUES ('p1', 'Dana', ?1)", &[&t]);
        sql(
            storage,
            "INSERT INTO conversations (id, app_name, thread_key, title, created_at, updated_at, last_message_at, is_group)
             VALUES ('c1', 'WhatsApp', 'k1', 'Dana', ?1, ?1, ?1, 0)",
            &[&t],
        );
        sql(
            storage,
            "INSERT INTO messages (conversation_id, sender, direction, text, text_hash, ts_utc, person_id) VALUES ('c1', 'Dana', 'incoming', 'hey', 'in', ?1, 'p1')",
            &[&(t - 5 * DAY)],
        );
        for d in 0..5i64 {
            let text = format!("haan kal tak bhej dunga {d}");
            sql(
                storage,
                "INSERT INTO messages (conversation_id, direction, text, text_hash, ts_utc) VALUES ('c1', 'outgoing', ?1, ?2, ?3)",
                &[&text, &format!("o{d}"), &(t - d * DAY)],
            );
        }
    }

    fn tokens(m: &Material, kind: &str) -> Vec<String> {
        let mut v: Vec<String> = m.sources.iter().filter(|(_, s)| s.kind == kind).map(|(k, _)| k.clone()).collect();
        v.sort_by_key(|t| t[1..].parse::<usize>().unwrap_or(0));
        v
    }

    #[test]
    fn the_rules_count_rather_than_trust() {
        // Two days is a hunch, three days is a habit.
        assert_eq!(decide("tentative", "learned", 2, 0, 2, "style", false).0, "tentative");
        assert_eq!(decide("tentative", "learned", 3, 0, 3, "style", false).0, "confirmed");
        // Three sightings on ONE day is one occasion, not a habit.
        assert_eq!(decide("tentative", "learned", 3, 0, 1, "routine", false).0, "tentative");
        // Saying it yourself counts at once, for how you like things done.
        assert_eq!(decide("tentative", "learned", 1, 0, 1, "preference", true).0, "confirmed");
        // ...but not for a routine: saying "I run every morning" is not
        // Jelly seeing it.
        assert_eq!(decide("tentative", "learned", 1, 0, 1, "routine", true).0, "tentative");
        // Contradiction outweighing support retires a learned item.
        assert!(decide("confirmed", "learned", 1, 2, 1, "style", false).1.is_some());
        // Contradiction that does not outweigh it demotes.
        assert_eq!(decide("confirmed", "learned", 4, 2, 4, "style", false).0, "tentative");
        // Their own word is never overruled.
        assert_eq!(decide("user_confirmed", "learned", 0, 9, 0, "style", false), ("user_confirmed".into(), None));
        assert_eq!(decide("user_confirmed", "user", 0, 9, 0, "preference", false).1, None);
    }

    #[test]
    fn a_routines_time_is_measured_not_guessed() {
        use chrono::{Local, TimeZone};
        // Four Mondays at about nine.
        let mondays: Vec<i64> = [(2026, 9, 7, 9, 5), (2026, 9, 14, 9, 20), (2026, 9, 21, 8, 55), (2026, 9, 28, 9, 10)]
            .iter()
            .map(|(y, mo, d, h, mi)| Local.with_ymd_and_hms(*y, *mo, *d, *h, *mi, 0).unwrap().timestamp_millis())
            .collect();
        let when = measured_when(&mondays);
        assert!(when.starts_with("on Mondays"), "{when}");
        assert!(when.contains("09:") || when.contains("08:5"), "{when}");
        // Weekdays, spread across the morning.
        let weekdays: Vec<i64> = [(2026, 9, 7, 9, 0), (2026, 9, 8, 10, 0), (2026, 9, 9, 9, 30), (2026, 9, 10, 11, 0)]
            .iter()
            .map(|(y, mo, d, h, mi)| Local.with_ymd_and_hms(*y, *mo, *d, *h, *mi, 0).unwrap().timestamp_millis())
            .collect();
        assert!(measured_when(&weekdays).starts_with("on weekdays"), "{}", measured_when(&weekdays));
        // All over the clock: say nothing about the time.
        let spread: Vec<i64> = [(2026, 9, 5, 7, 0), (2026, 9, 6, 13, 0), (2026, 9, 9, 22, 0)]
            .iter()
            .map(|(y, mo, d, h, mi)| Local.with_ymd_and_hms(*y, *mo, *d, *h, *mi, 0).unwrap().timestamp_millis())
            .collect();
        assert!(!measured_when(&spread).contains("usually"), "{}", measured_when(&spread));
    }

    #[test]
    fn the_learner_sees_what_they_wrote_and_cites_it_by_token() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        seed_messages(&storage, t);
        let m = material(&storage, t);
        assert!(m.text.contains("WHAT THEY WROTE"), "{}", m.text);
        assert!(m.text.contains("to Dana"), "the thread's person is named: {}", m.text);
        assert!(m.text.contains("haan kal tak bhej dunga"));
        assert_eq!(tokens(&m, "message").len(), 5);
        // Their incoming message is not their style.
        assert!(!m.text.contains(" hey"), "{}", m.text);
        // Nor is a page read in a browser.
        sql(
            &storage,
            "INSERT INTO conversations (id, app_name, thread_key, title, created_at, updated_at, last_message_at, is_group)
             VALUES ('c2', 'Google Chrome', 'k2', 'Inbox - Mail', ?1, ?1, ?1, 1)",
            &[&t],
        );
        sql(
            &storage,
            "INSERT INTO messages (conversation_id, direction, text, text_hash, ts_utc) VALUES ('c2', 'outgoing', 'TM and © Some Company', 'b1', ?1)",
            &[&t],
        );
        assert!(!material(&storage, t).text.contains("Some Company"));
    }

    #[test]
    fn a_style_is_learned_only_from_evidence_really_shown() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        seed_messages(&storage, t);
        let m = material(&storage, t);
        let ms = tokens(&m, "message");
        let raw = serde_json::json!({"operations": [
            // Good: three real messages, to one person.
            {"op": "add", "kind": "style", "scope": "WhatsApp", "person": "Dana", "title": "Short Hinglish replies to Dana, no greeting",
             "body": "One line, lowercase, Hinglish: \"haan kal tak bhej dunga\".", "evidence": [ms[0], ms[1], ms[2]]},
            // Invented tokens: dropped.
            {"op": "add", "kind": "style", "scope": "Slack", "title": "Formal on Slack", "evidence": ["M90", "M91", "M92"]},
            // Too little evidence for a style.
            {"op": "add", "kind": "style", "scope": "Mail", "title": "Signs off with Best", "evidence": [ms[3]]},
        ]});
        let r = apply(&storage, &m, &raw.to_string(), &no_embed, t);
        assert_eq!(r.added, 1, "{r:?}");
        assert_eq!(r.dropped.len(), 2, "{r:?}");
        // One message captured three times is one message (seen live,
        // 2026-10-07: a launch note sent to three people "was" a style).
        let mut copies = m.sources.clone();
        for (k, id) in [("X1", "901"), ("X2", "902"), ("X3", "903")] {
            copies.insert(k.into(), Source { kind: "message", id: id.into(), person_id: None, excerpt: "I just launched it".into(), at: t });
        }
        let m2 = Material { text: String::new(), sources: copies, playbook: HashMap::new() };
        let raw = r#"{"operations": [{"op": "add", "kind": "style", "scope": "WhatsApp", "title": "Launch note", "evidence": ["X1", "X2", "X3"]}]}"#;
        assert_eq!(apply(&storage, &m2, raw, &no_embed, t).added, 0);
        let p = &active(&storage)[0];
        assert_eq!(p.kind, "style");
        assert_eq!(p.person.as_deref(), Some("Dana"));
        assert_eq!(p.support, 3);
        assert_eq!(p.days_seen, 3);
        assert_eq!(p.confidence, "confirmed", "three messages on three days");
        assert_eq!(one::<i64>(&storage, "SELECT COUNT(*) FROM procedure_evidence WHERE person_id = 'p1'", &[]), 3);
    }

    #[test]
    fn a_near_duplicate_reinforces_instead_of_piling_up() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        seed_messages(&storage, t);
        let m = material(&storage, t);
        let ms = tokens(&m, "message");
        let add = |ev: &[&String]| {
            serde_json::json!({"operations": [{"op": "add", "kind": "style", "scope": "WhatsApp", "title": "Short Hinglish replies, no greeting.",
                "evidence": ev}]})
            .to_string()
        };
        apply(&storage, &m, &add(&[&ms[0], &ms[1], &ms[2]]), &no_embed, t);
        // The same title, differently punctuated: the same item.
        let r = apply(&storage, &m, &add(&[&ms[2], &ms[3], &ms[4]]), &no_embed, t);
        assert_eq!((r.added, r.reinforced), (0, 1), "{r:?}");
        assert_eq!(active(&storage).len(), 1);
        assert_eq!(active(&storage)[0].support, 5, "evidence is counted once per source");

        // Close in meaning, by vector: also the same item.
        let fixed = |texts: &[String]| -> Result<Vec<Vec<f32>>, String> { Ok(texts.iter().map(|_| vec![1.0, 0.0, 0.1]).collect()) };
        let id = active(&storage)[0].id.clone();
        storage.with_conn(|c| set_embedding_conn(c, &id, &[1.0, 0.0, 0.0]));
        let reworded = serde_json::json!({"operations": [{"op": "add", "kind": "style", "scope": "WhatsApp",
            "title": "Replies briefly in mixed Hindi and English", "evidence": [&ms[0], &ms[1], &ms[2]]}]});
        let r = apply(&storage, &m, &reworded.to_string(), &fixed, t);
        assert_eq!((r.added, r.reinforced), (0, 1), "{r:?}");
    }

    #[test]
    fn rejected_items_are_never_learned_again_and_theirs_are_never_rewritten() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        seed_messages(&storage, t);
        let m = material(&storage, t);
        let ms = tokens(&m, "message");
        let add = serde_json::json!({"operations": [{"op": "add", "kind": "style", "scope": "WhatsApp", "title": "Uses lots of emoji",
            "evidence": [&ms[0], &ms[1], &ms[2]]}]})
        .to_string();
        apply(&storage, &m, &add, &no_embed, t);
        let id = active(&storage)[0].id.clone();
        reject(&storage, &id).unwrap();
        let m = material(&storage, t);
        assert!(m.text.contains("REJECTED BY THEM"));
        assert!(m.text.contains("Uses lots of emoji"));
        let r = apply(&storage, &m, &add, &no_embed, t);
        assert_eq!(r.added, 0);
        assert!(r.dropped[0].contains("rejected"), "{r:?}");

        // A procedure they taught: the model may add evidence, never rewrite or retire it.
        let mine = teach(&storage, "preference", SCOPE_JELLY, "Answer in two or three sentences", "No bullet lists.", &[]).unwrap();
        let m = material(&storage, t);
        let p = m.playbook.iter().find(|(_, v)| **v == mine).map(|(k, _)| k.clone()).unwrap();
        let ops = serde_json::json!({"operations": [
            {"op": "revise", "id": p, "title": "Answer in bullet lists", "body": "Always use bullets for everything they ask about.", "evidence": [&ms[0]]},
            {"op": "retire", "id": p, "reason": "outdated"},
        ]});
        apply(&storage, &m, &ops.to_string(), &no_embed, t);
        let after = get(&storage, &mine).unwrap();
        assert_eq!(after.title, "Answer in two or three sentences");
        assert_eq!(after.status, "active");
    }

    #[test]
    fn a_revision_that_loses_most_of_the_item_is_refused() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        seed_messages(&storage, t);
        let m = material(&storage, t);
        let ms = tokens(&m, "message");
        let add = serde_json::json!({"operations": [{"op": "add", "kind": "style", "scope": "WhatsApp",
            "title": "Short Hinglish replies to Dana, no greeting",
            "body": "One lowercase line in Hinglish, often promising a time: \"haan kal tak bhej dunga\". Never signs off.",
            "evidence": [&ms[0], &ms[1], &ms[2]]}]});
        apply(&storage, &m, &add.to_string(), &no_embed, t);
        let m = material(&storage, t);
        let collapse = serde_json::json!({"operations": [{"op": "revise", "id": "P1", "title": "Short", "body": "", "evidence": [&ms[3]]}]});
        let r = apply(&storage, &m, &collapse.to_string(), &no_embed, t);
        assert_eq!(r.revised, 0);
        assert!(get(&storage, &active(&storage)[0].id).unwrap().body.contains("kal tak"));
        assert_eq!(active(&storage)[0].support, 4, "the evidence still counts");
    }

    #[test]
    fn a_correction_after_an_answer_counts_against_what_shaped_it() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        let id = storage.with_conn(|c| {
            insert_conn(
                c,
                &Draft { kind: "preference", scope: SCOPE_JELLY, person_id: None, title: "Answer with bullet lists", body: "", steps: &[], trigger: "" },
                "learned",
                "confirmed",
                t - 3 * DAY,
            )
        });
        // Jelly answered with it in play, and they corrected it.
        let s = storage.open_session("Jelly Voice", "chat", t - 60_000);
        storage.insert_session_turn(&s, "user", "what is on today");
        note_used(&storage, &[id.clone()], "ask");
        storage.insert_session_turn(&s, "jelly", "- standup\n- dentist");
        storage.insert_session_turn(&s, "user", "stop using bullet points, just tell me in a sentence");
        let m = material(&storage, now());
        assert!(m.text.contains("[playbook in play: P1]"), "{}", m.text);
        let q = tokens(&m, "turn");
        let ops = serde_json::json!({"operations": [
            {"op": "contradict", "id": "P1", "evidence": [q[1]]},
            {"op": "add", "kind": "preference", "scope": "jelly", "title": "Answer in a sentence, no bullet points", "evidence": [q[1]]},
        ]});
        let r = apply(&storage, &m, &ops.to_string(), &no_embed, now());
        assert_eq!((r.contradicted, r.added), (1, 1), "{r:?}");
        assert_eq!(get(&storage, &id).unwrap().against, 1);
        // What they said themselves is confirmed at once.
        let new = active(&storage).into_iter().find(|p| p.title.starts_with("Answer in a sentence")).unwrap();
        assert_eq!(new.confidence, "confirmed");
        // And it is in every prompt from now on.
        assert!(standing_block(&storage, "voice").contains("Answer in a sentence"));
    }

    #[test]
    fn a_read_made_for_an_agent_is_recorded_as_that_agents_use() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        let (video, style) = storage.with_conn(|c| {
            let v = insert_conn(c, &Draft { kind: "style", scope: "videos", person_id: None, title: "Reels: 20 to 30 seconds", body: "", steps: &[], trigger: "" }, "learned", "confirmed", t);
            let s = insert_conn(c, &Draft { kind: "style", scope: "Slack", person_id: None, title: "Three short lines", body: "", steps: &[], trigger: "" }, "learned", "confirmed", t);
            (v, s)
        });
        // Ask Jelly's own use is no agent's.
        note_used(&storage, std::slice::from_ref(&style), "ask");
        assert!(used_by_agent(&storage, "a1").is_empty());
        // Inside an agent's read, the use is that agent's, and only that one's.
        as_agent(Some("a1"), || note_used(&storage, std::slice::from_ref(&style), "draft"));
        assert_eq!(used_by_agent(&storage, "a1").iter().map(|p| p.id.clone()).collect::<Vec<_>>(), [style.clone()]);
        assert!(used_by_agent(&storage, "a2").is_empty());
        // The thread is itself again afterwards.
        note_used(&storage, std::slice::from_ref(&style), "ask");
        assert_eq!(one::<i64>(&storage, "SELECT COUNT(*) FROM procedure_uses WHERE surface LIKE '%@agent:%'", &[]), 1);
        // An Edits job's read of the video way: recorded once an hour, uses untouched.
        note_agent_read(&storage, std::slice::from_ref(&video), "edits", "a2");
        note_agent_read(&storage, std::slice::from_ref(&video), "edits", "a2");
        assert_eq!(used_by_agent(&storage, "a2").iter().map(|p| p.id.clone()).collect::<Vec<_>>(), [video.clone()]);
        assert_eq!(one::<i64>(&storage, "SELECT COUNT(*) FROM procedure_uses WHERE surface = 'edits@agent:a2'", &[]), 1);
        assert_eq!(one::<i64>(&storage, "SELECT uses FROM procedures WHERE id = ?1", &[&video]), 0);
    }

    #[test]
    fn retrieval_prefers_the_person_and_place_and_stays_small() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        sql(&storage, "INSERT INTO people (id, display_name, created_at) VALUES ('p1', 'Dana', ?1), ('p2', 'Kenji', ?1)", &[&t]);
        let mk = |kind: &str, scope: &str, person: Option<&str>, title: &str, conf: &str| {
            storage.with_conn(|c| {
                let id = insert_conn(c, &Draft { kind, scope, person_id: person, title, body: "", steps: &[], trigger: "" }, "learned", conf, t);
                c.execute("UPDATE procedures SET support = 4, days_seen = 4 WHERE id = ?1", [&id]).unwrap();
                id
            })
        };
        let dana = mk("style", "WhatsApp", Some("p1"), "Hinglish, lowercase, no greeting", "confirmed");
        let kenji = mk("style", "Mail", Some("p2"), "Formal English, signs off with Best", "confirmed");
        let _release = mk("workflow", "", None, "Shipping a release: run the script, update the site, email users", "confirmed");
        for i in 0..10 {
            mk("routine", "", None, &format!("Unrelated routine number {i}"), "tentative");
        }
        let want = Want { app: Some("WhatsApp"), person_id: Some("p1"), kinds: Some(&["style"]) };
        let got = rank(&storage, "draft a reply", None, &want, 3, t);
        assert_eq!(got.first().map(|p| p.id.clone()), Some(dana.clone()), "the person's own style first");
        assert!(!got.iter().any(|p| p.id == kenji), "another person's style does not apply");
        // Words alone find the workflow.
        let got = rank(&storage, "how do I ship the release", None, &Want::default(), 3, t);
        assert!(got.iter().any(|p| p.title.starts_with("Shipping a release")));
        assert!(got.len() <= 3);
        // The block names the person and marks a hunch as one.
        let block = block_for(&storage, "release", None, &Want::default(), 3, "ask");
        assert!(block.starts_with("HOW THE USER WORKS"), "{block}");
        assert!(block.contains("seen on 4 days"), "{block}");
        assert!(one::<i64>(&storage, "SELECT COUNT(*) FROM procedure_uses", &[]) >= 1, "what was used is recorded");
    }

    #[test]
    fn routines_are_learned_from_days_and_retire_when_they_stop() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        for d in 1..=4i64 {
            let start = t - d * DAY;
            storage.insert_episode(start, start + 30 * 60_000, "Inbox zero", "comms", None, &["Mail".into()], None, None);
        }
        let m = material(&storage, t);
        let es = tokens(&m, "episode");
        assert_eq!(es.len(), 4);
        // One day is not a routine.
        let one_day = serde_json::json!({"operations": [{"op": "add", "kind": "routine", "title": "Clears the inbox", "evidence": [&es[0]]}]});
        assert_eq!(apply(&storage, &m, &one_day.to_string(), &no_embed, t).added, 0);
        let ops = serde_json::json!({"operations": [{"op": "add", "kind": "routine", "title": "Clears the inbox", "trigger": "at 3am on Sundays",
            "evidence": es}]});
        assert_eq!(apply(&storage, &m, &ops.to_string(), &no_embed, t).added, 1);
        let p = &active(&storage)[0];
        assert!(!p.trigger.contains("3am"), "the model's time is not stored: {}", p.trigger);
        assert_eq!(p.confidence, "confirmed");
        // Weeks later, unseen since: retired by housekeeping.
        maintain(&storage, t + 60 * DAY);
        assert_eq!(get(&storage, &p.id).unwrap().status, "retired");
    }

    fn out_dir() -> std::path::PathBuf {
        let d = std::env::var("JELLY_PROCEDURES_OUT").map(std::path::PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("jelly_procedures"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn summarize(m: &Material) {
        let mut by: std::collections::BTreeMap<&str, usize> = Default::default();
        for s in m.sources.values() {
            *by.entry(s.kind).or_default() += 1;
        }
        eprintln!("material: {} chars (~{} tokens), playbook {} item(s), sources {by:?}", m.text.len(), m.text.len() / 4, m.playbook.len());
    }

    /// What a learning pass would read from this build's real database,
    /// from a copy, calling nothing:
    /// `cargo test --lib db_procedures_material -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn db_procedures_material() {
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let m = material(&storage, now());
        summarize(&m);
        let path = out_dir().join("material.txt");
        std::fs::write(&path, &m.text).unwrap();
        eprintln!("written to {}", path.display());
    }

    /// One real pass over a COPY of the live database, billed:
    /// `JELLYSYNC_LIVE_TESTS=1 cargo test --lib db_procedures_live_pass -- --ignored --nocapture`.
    /// The app's own database is never written.
    #[test]
    #[ignore]
    fn db_procedures_live_pass() {
        if !crate::openai::prime_key_from_settings_for_tests() {
            return;
        }
        let Some(storage) = Storage::open_copy_for_tests() else { return };
        let t = now();
        let m = material(&storage, t);
        summarize(&m);
        eprintln!("model: {}", crate::openai::model_for("procedure"));
        let dir = out_dir();
        std::fs::write(dir.join("material.txt"), &m.text).unwrap();
        let started = std::time::Instant::now();
        let raw = crate::deliberation::learn_procedures(PROCEDURE_INSTRUCTIONS, &m.text).expect("the model answered");
        eprintln!("answered in {:.1}s", started.elapsed().as_secs_f32());
        std::fs::write(dir.join("raw.json"), &raw).unwrap();
        let embed = |texts: &[String]| crate::openai::embed_batch(texts).map_err(|e| e.0);
        let report = apply(&storage, &m, &raw, &embed, t);
        embed_missing(&storage, &embed, 40);
        eprintln!("report: {report:#?}");
        let views = views(&storage);
        std::fs::write(
            dir.join("learned.json"),
            serde_json::to_string_pretty(&serde_json::json!({ "report": report, "procedures": views })).unwrap(),
        )
        .unwrap();
        for v in &views {
            eprintln!("{}", line(&storage, &v.procedure, true));
        }
        eprintln!("written to {}", dir.display());
    }

    /// Phase 4 (2026-10-07): what they changed in a Studio draft before
    /// posting is evidence of how they write on X.
    #[test]
    fn an_edited_draft_teaches_how_they_write_on_x() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        storage.with_conn(|c| {
            c.execute(
                "INSERT INTO drafts (id, created_at, topic, parts, status, final_text, posted_at) VALUES
                 ('dr_1', ?1, 'x', '[\"Have you ever wondered what an assistant should remember? We shipped memory.\"]', 'posted', 'Shipped memory today. It remembers how you work.', ?1),
                 ('dr_2', ?1, 'y', '[\"Same text\"]', 'posted', 'Same text', ?1)",
                [t - DAY],
            )
            .unwrap();
        });
        let m = material(&storage, t);
        assert!(m.text.contains("THEIR EDITS TO JELLY'S DRAFTS"), "{}", m.text);
        assert!(m.text.contains("They posted: Shipped memory today."));
        assert!(!m.text.contains("Same text"), "a draft posted as written is not an edit");
        let d = tokens(&m, "draft");
        assert_eq!(d.len(), 1);
        let ops = serde_json::json!({"operations": [{"op": "add", "kind": "style", "scope": "X",
            "title": "Start with the result, not a question", "evidence": [&d[0]]}]});
        let r = apply(&storage, &m, &ops.to_string(), &no_embed, t);
        assert_eq!(r.added, 1, "{r:?}");
        let p = &active(&storage)[0];
        assert_eq!((p.scope.as_str(), p.confidence.as_str()), ("X", "tentative"), "one edit is a hunch");
    }

    #[test]
    fn the_whole_pass_runs_offline_and_records_when() {
        let storage = Storage::in_memory_for_tests();
        let t = now();
        seed_messages(&storage, t);
        let seen = std::cell::RefCell::new(String::new());
        let model = |system: &str, prompt: &str| -> Result<String, String> {
            assert!(system.contains("procedural memory"));
            *seen.borrow_mut() = prompt.to_string();
            Ok(r#"{"operations": []}"#.into())
        };
        let r = learn_with(&storage, t, &model, &no_embed).unwrap();
        assert_eq!(r.added, 0);
        assert!(seen.borrow().contains("WHAT THEY WROTE"));
        assert_eq!(storage.get_string_setting(KEY_LEARNED_AT, "0"), t.to_string());
        // Nothing to read: no model call at all.
        let empty = Storage::in_memory_for_tests();
        let never = |_: &str, _: &str| -> Result<String, String> { panic!("no material, no call") };
        assert!(learn_with(&empty, t, &never, &no_embed).is_ok());
    }
}

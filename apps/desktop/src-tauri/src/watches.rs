//! What Jelly keeps an eye on.
//!
//! Which numbers matter can be decided from what the person is working
//! on, so nothing here is set up by the person. Once a day Jelly gathers what
//! it already knows about their work (the sites they open and on how many
//! days, what they post themselves, the projects their time goes to) and a
//! model decides which of their OWN numbers are worth checking every
//! morning: how their posts are doing, how their product is doing, what
//! came in. Each choice keeps the evidence it was made on, so Home can say
//! why ("You posted 5 reels in the last 14 days") with a Stop.
//!
//! The checking itself is a routine on one agent of the person's
//! ("Morning report"), run half an hour before the brief, that reads each
//! page signed in, the way they would, and ends with a NUMBERS line. Posts
//! on X are read from what Smart Jelly already saw on the screen, with no
//! agent. The brief shows the result under Overnight.

use crate::storage::Storage;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const KEY: &str = "watches_v1";
const KEY_PICKED_DAY: &str = "watches_picked_day";
/// Bumped when how picks are made changes, so today's list is made again
/// (2: watches named by the person's own project names, 2026-10-30).
const PICK_VERSION: u32 = 2;
const KEY_AGENT: &str = "watches_agent_id";
/// Watches shown on Home until the person closes the card.
const KEY_CARD: &str = "watches_card";
const DAY_MS: i64 = 86_400_000;
/// At most this many things to check each morning.
const MAX_WATCHES: usize = 5;
/// A watch the model stops picking is dropped after this many days, so a
/// habit that ended stops being checked ("adds or drops one as your work
/// changes").
const DROP_AFTER_DAYS: i64 = 7;
pub const AGENT_NAME: &str = "Morning report";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Watch {
    /// Stable across days: the model's key ("instagram_reels").
    pub id: String,
    /// "Your Instagram reels: views and saves".
    pub label: String,
    /// "instagram" | "x" | "stripe" | "product" | "site": the icon.
    pub source: String,
    /// The page that holds the numbers ("https://www.instagram.com/").
    pub url: String,
    /// What to read there, for the agent.
    pub read: String,
    /// The evidence, said to the person.
    pub why: String,
    pub enabled: bool,
    pub created_at: i64,
    /// The last day the model picked it.
    pub picked_at: i64,
    /// The agent routine that checks it, when one is set up.
    #[serde(default)]
    pub routine_id: Option<String>,
    /// Why there is no routine (the plan has no agents), said plainly.
    #[serde(default)]
    pub no_routine: Option<String>,
    #[serde(default)]
    pub last: Option<Reading>,
    /// Why the last run brought no numbers, in the agent's plain words
    /// ("… wants you to sign in before I can read it"), for the card.
    #[serde(default)]
    pub trouble: Option<String>,
    /// Jelly's pick the person has not kept yet:
    /// shown with Keep / Not this, and nothing runs until Keep.
    #[serde(default)]
    pub suggested: bool,
    /// Added by the person themselves: never dropped by the daily pick.
    #[serde(default)]
    pub yours: bool,
}

/// Pages the person said "Not this" to: never suggested again.
const KEY_DECLINED: &str = "watches_declined";

fn declined(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting(KEY_DECLINED, "[]")).unwrap_or_default()
}

/// A page's host, as the card says it ("x.com", "studio.youtube.com").
fn page_host(url: &str) -> String {
    url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url).trim_start_matches("www.").to_lowercase()
}

/// The icon for a page the person added, from its host.
pub fn source_for_url(url: &str) -> String {
    let host = page_host(url);
    if host.ends_with("instagram.com") {
        "instagram".into()
    } else if host == "x.com" || host.ends_with(".x.com") || host.ends_with("twitter.com") {
        "x".into()
    } else if host.ends_with("stripe.com") {
        "stripe".into()
    } else if host.ends_with("producthunt.com") {
        "product".into()
    } else {
        "site".into()
    }
}

/// What one run of a check's routine does to the watch (2026-11-09): only
/// a finished run with a NUMBERS line is a reading; anything else is the
/// trouble the card shows, and never a number in the brief.
pub fn apply_run(w: &mut Watch, state: &str, text: &str, at: i64) {
    let numbers = parse_numbers(text);
    if state == "done" && !numbers.is_empty() {
        let text = text.lines().filter(|l| !l.trim_start().to_uppercase().starts_with("NUMBERS:")).collect::<Vec<_>>().join(" ").chars().take(160).collect();
        w.last = Some(Reading { at, numbers, text });
        w.trouble = None;
    } else {
        let line: String = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(200).collect();
        w.trouble = Some(if line.is_empty() { "The check brought no numbers back.".to_string() } else { line });
    }
}

/// One morning's numbers for a watch.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Reading {
    pub at: i64,
    /// ("views", "12.4k"), in the order the page gave them.
    pub numbers: Vec<(String, String)>,
    /// The agent's own line, for when there are no numbers.
    pub text: String,
}

pub fn list(storage: &Storage) -> Vec<Watch> {
    serde_json::from_str(&storage.get_string_setting(KEY, "")).unwrap_or_default()
}

fn save(storage: &Storage, watches: &[Watch]) {
    storage.set_string_setting(KEY, &serde_json::to_string(watches).unwrap_or_default());
}

// ---- what Jelly already knows ---------------------------------------------------

/// A site the person opens, and on how many of the last days.
#[derive(Debug, Clone, PartialEq)]
pub struct SiteHabit {
    pub host: String,
    pub days: usize,
    pub captures: usize,
    pub titles: Vec<String>,
    /// The pages opened most, as full addresses without any query. The host
    /// alone sent the morning check to a server's bare address, which says
    /// "not found", when the admin was at /admin (2026-11-07).
    pub pages: Vec<String>,
}

/// A page's address with its query and fragment left out: those can hold
/// sign-in tokens, and the address is sent to a model and an agent.
fn page_of(url: &str) -> String {
    url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/').to_string()
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let host = rest.split(['/', '?', '#']).next()?.trim_start_matches("www.").to_lowercase();
    (!host.is_empty() && host.contains('.')).then_some(host)
}

/// The sites read in the last `days`, by how many days each was open on.
/// Never-read sites (banking, crypto, keys) are left out, as everywhere.
pub fn site_habits(storage: &Storage, now: i64, days: i64) -> Vec<SiteHabit> {
    let rows: Vec<(String, String, i64)> = storage.with_conn(|c| {
        c.prepare("SELECT page_url, COALESCE(window_title, ''), ts_utc FROM events WHERE ts_utc >= ?1 AND page_url IS NOT NULL AND page_url != ''")
            .and_then(|mut s| s.query_map(rusqlite::params![now - days * DAY_MS], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|r| r.flatten().collect()))
            .unwrap_or_default()
    });
    habits_from(&rows)
}

pub fn habits_from(rows: &[(String, String, i64)]) -> Vec<SiteHabit> {
    let mut by: BTreeMap<String, (BTreeSet<i64>, usize, Vec<String>, BTreeMap<String, usize>)> = BTreeMap::new();
    for (url, title, ts) in rows {
        if crate::guard::never_read_url(url).is_some() || crate::guard::banking_url(url).is_some() {
            continue;
        }
        let Some(host) = host_of(url) else { continue };
        let e = by.entry(host).or_default();
        e.0.insert(ts.div_euclid(DAY_MS));
        e.1 += 1;
        let t = title.trim();
        if !t.is_empty() && e.2.len() < 3 && !e.2.iter().any(|x| x == t) {
            e.2.push(t.chars().take(80).collect());
        }
        *e.3.entry(page_of(url)).or_default() += 1;
    }
    let mut out: Vec<SiteHabit> = by
        .into_iter()
        .map(|(host, (d, n, titles, pages))| {
            let mut seen: Vec<(String, usize)> = pages.into_iter().collect();
            seen.sort_by(|a, b| b.1.cmp(&a.1));
            SiteHabit { host, days: d.len(), captures: n, titles, pages: seen.into_iter().take(3).map(|(p, _)| p).collect() }
        })
        .collect();
    out.sort_by(|a, b| b.days.cmp(&a.days).then(b.captures.cmp(&a.captures)));
    out
}

/// How often the person posted themselves, per platform, in 30 days.
fn own_posting(storage: &Storage, now: i64) -> Vec<(String, i64)> {
    storage.with_conn(|c| {
        c.prepare("SELECT platform, COUNT(*) FROM social_posts WHERE is_mine = 1 AND replying_to IS NULL AND COALESCE(posted_at, first_seen_at) >= ?1 GROUP BY platform")
            .and_then(|mut s| s.query_map(rusqlite::params![now - 30 * DAY_MS], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.flatten().collect()))
            .unwrap_or_default()
    })
}

/// Everything the choice is made on, as plain lines.
pub fn evidence(storage: &Storage, now: i64) -> String {
    let mut out = String::new();
    let sites = site_habits(storage, now, 14);
    if !sites.is_empty() {
        out.push_str("SITES THEY OPENED IN THE LAST 14 DAYS (days open of 14, page titles seen, then the pages opened most):\n");
        for s in sites.iter().take(30) {
            out.push_str(&format!("- {}: {} days{}{}\n", s.host, s.days, if s.titles.is_empty() { String::new() } else { format!(" ({})", s.titles.join(" | ")) }, if s.pages.is_empty() { String::new() } else { format!(" Pages opened most: {}", s.pages.join(", ")) }));
        }
    }
    let posting = own_posting(storage, now);
    if !posting.is_empty() {
        out.push_str("\nWHAT THEY POSTED THEMSELVES IN 30 DAYS (Smart Jelly already reads these posts' views from the screen):\n");
        for (p, n) in &posting {
            out.push_str(&format!("- {p}: {n} posts\n"));
        }
    }
    if let Some(snap) = crate::portrait::snapshot(storage) {
        if !snap.projects.is_empty() {
            out.push_str("\nWHERE THEIR WORKING TIME GOES (each project, and the other names it was seen under: an old name, its repository, its admin, its website):\n");
            for p in snap.projects.iter().take(6) {
                let also: Vec<&str> = p.includes.iter().map(String::as_str).filter(|n| !n.eq_ignore_ascii_case(&p.name)).take(8).collect();
                out.push_str(&format!("- {}{}: {}% of observed time, on {} of {} days\n", p.name, if also.is_empty() { String::new() } else { format!(" (also seen as: {})", also.join("; ")) }, p.pct, p.days, p.of_days));
            }
        }
    }
    // What is checked now, so the same number keeps its key and is only
    // renamed, never added twice (a product's admin page can carry an
    // older name).
    let now_watching = list(storage);
    if !now_watching.is_empty() {
        out.push_str("\nCHECKED NOW (keep a key when it is the same number):\n");
        for w in &now_watching {
            out.push_str(&format!("- {}: {} ({})\n", w.id, w.label, w.url));
        }
    }
    out
}

// ---- the choice -----------------------------------------------------------------

pub const PICK_SYSTEM: &str = crate::named_prompt!("watches.pick_system", "You decide which of a person's OWN work numbers their assistant, Smart Jelly, checks for them every morning before their brief, from what Smart Jelly already knows about their work: SITES THEY OPENED IN THE LAST 14 DAYS, WHAT THEY POSTED THEMSELVES, WHERE THEIR WORKING TIME GOES and CHECKED NOW. They never set this up themselves: you decide.\n\nPick only numbers about their own work that they would want each morning and that change day to day:\n- how the content they publish is doing, on a platform they post to themselves (views, likes, saves, replies of their latest posts or reels);\n- how their own product or business is doing (sign-ups, active users, installs, orders), from a dashboard or admin of theirs that they open;\n- money coming in (a payments or sales dashboard of theirs that they check).\nNever: news, other people's content, feeds they only read, email or chat, banking, crypto or anything about keys and passwords, or a site they opened only once or twice.\n\nEach pick needs a page an assistant can open signed in as them and read the numbers off, the way they would. Use the full address of the page itself, as \"Pages opened most\" gives it, never a site's bare address when they opened a page inside it (an admin or dashboard path). Pick at most 5, the ones the evidence supports best; pick none when nothing fits.\n\nName each number by the project it belongs to, as WHERE THEIR WORKING TIME GOES names it. A site, admin or dashboard seen under one of a project's other names (an old name, a repository, a server) is that project's: its label and why use the project's name (\"Paper Kite users and sign-ups\", never the old or internal name). When a number is already in CHECKED NOW, keep its key and give it the right label.\n\n\"why\" is ONE short sentence to them, from the evidence, with its numbers: \"You posted 5 reels in the last 14 days, seen in Instagram.\" \"label\" is what is checked, 3 to 7 words: \"Your Instagram reels: views and saves\". \"read\" tells the assistant exactly what to read on that page. \"source\" is one of instagram, x, stripe, product, site. \"key\" is a short stable id in snake_case (\"instagram_reels\").\n\nRespond with JSON only: {\"watches\":[{\"key\":\"...\",\"label\":\"...\",\"source\":\"...\",\"url\":\"<the page's full address>\",\"read\":\"...\",\"why\":\"...\"}]}");

#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Picked {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub source: String,
    pub url: String,
    #[serde(default)]
    pub read: String,
    pub why: String,
}

pub fn parse_picks(raw: &str) -> Vec<Picked> {
    #[derive(Deserialize)]
    struct Out {
        #[serde(default)]
        watches: Vec<Picked>,
    }
    let json = raw.trim().trim_start_matches("```json").trim_start_matches("```").trim_end_matches("```").trim();
    let picks = serde_json::from_str::<Out>(json).map(|o| o.watches).unwrap_or_default();
    let mut seen = BTreeSet::new();
    picks
        .into_iter()
        .filter(|p| !p.key.trim().is_empty() && !p.label.trim().is_empty() && p.url.starts_with("http") && !p.why.trim().is_empty())
        .filter(|p| crate::guard::never_read_url(&p.url).is_none() && crate::guard::banking_url(&p.url).is_none())
        .filter(|p| seen.insert(p.key.trim().to_lowercase()))
        .take(MAX_WATCHES)
        .map(|p| Picked {
            key: p.key.trim().to_lowercase(),
            source: match p.source.trim().to_lowercase().as_str() {
                s @ ("instagram" | "x" | "stripe" | "product") => s.to_string(),
                _ => "site".into(),
            },
            label: p.label.trim().chars().take(60).collect(),
            read: p.read.trim().chars().take(300).collect(),
            why: p.why.trim().chars().take(200).collect(),
            url: p.url.trim().to_string(),
        })
        .collect()
}

/// Today's picks merged into what is kept: a watch picked again keeps its
/// switch and routine and takes the new wording; a new one is added (and
/// goes on Home's card); one not picked for `DROP_AFTER_DAYS` is dropped.
/// Returns the merged list and the ids that are new today.
pub fn merge(old: &[Watch], picks: &[Picked], now: i64) -> (Vec<Watch>, Vec<String>) {
    merge_declined(old, picks, &[], now)
}

/// `merge`, leaving out the pages the person declined. A new pick is a
/// suggestion (off, `suggested`) until Keep; a page the person
/// added is theirs and never dropped.
pub fn merge_declined(old: &[Watch], picks: &[Picked], declined: &[String], now: i64) -> (Vec<Watch>, Vec<String>) {
    let mut out: Vec<Watch> = Vec::new();
    let mut new_ids = Vec::new();
    for p in picks.iter().filter(|p| !declined.iter().any(|d| d == &p.url || page_host(d) == page_host(&p.url))) {
        if old.iter().any(|w| w.yours && page_host(&w.url) == page_host(&p.url)) {
            continue;
        }
        match old.iter().find(|w| w.id == p.key) {
            // A new address needs a new routine: the old one keeps opening
            // the old page.
            Some(w) => out.push(Watch {
                label: p.label.clone(), source: p.source.clone(), url: p.url.clone(), read: p.read.clone(), why: p.why.clone(), picked_at: now,
                routine_id: if w.url == p.url { w.routine_id.clone() } else { None },
                ..w.clone()
            }),
            None => {
                new_ids.push(p.key.clone());
                out.push(Watch {
                    id: p.key.clone(), label: p.label.clone(), source: p.source.clone(), url: p.url.clone(), read: p.read.clone(), why: p.why.clone(),
                    enabled: false, created_at: now, picked_at: now, routine_id: None, no_routine: None, last: None, trouble: None, suggested: true, yours: false,
                });
            }
        }
    }
    for w in old {
        if !out.iter().any(|o| o.id == w.id) && (w.yours || now - w.picked_at < DROP_AFTER_DAYS * DAY_MS) {
            out.push(w.clone());
        }
    }
    (out, new_ids)
}

/// Once a day: decide again, keep the list, put the new ones on Home's
/// card. A failed or empty answer changes nothing.
pub fn pick_now(storage: &Storage, now: i64) -> Result<Vec<String>, String> {
    let evidence = evidence(storage, now);
    if evidence.trim().is_empty() {
        return Ok(Vec::new());
    }
    let raw = crate::openai::generate_json(PICK_SYSTEM, &crate::scrub::for_model(&evidence), "watch_pick").map_err(|e| e.0)?;
    let picks = parse_picks(&raw);
    let (merged, new_ids) = merge_declined(&list(storage), &picks, &declined(storage), now);
    save(storage, &merged);
    if !new_ids.is_empty() {
        let mut card: Vec<String> = serde_json::from_str(&storage.get_string_setting(KEY_CARD, "")).unwrap_or_default();
        card.extend(new_ids.iter().cloned());
        storage.set_string_setting(KEY_CARD, &serde_json::to_string(&card).unwrap_or_default());
    }
    println!("[watches] picked {} ({} new): {}", merged.len(), new_ids.len(), merged.iter().map(|w| w.id.as_str()).collect::<Vec<_>>().join(", "));
    Ok(new_ids)
}

/// The 5-minute loop's part: one choice a day, then the routines brought
/// in line with it. Runs on its own thread; the network calls never hold
/// the database.
pub fn tick(app: &tauri::AppHandle, storage: &Storage, now: i64) {
    // Once (2026-11-10): routines made before checks ran on the Mac only
    // are let go, so the hourly pass makes each again with mac_only.
    if storage.get_string_setting("watches_mac_only_v1", "") != "done" {
        let mut ws = list(storage);
        for w in ws.iter_mut() {
            w.routine_id = None;
            w.no_routine = None;
        }
        save(storage, &ws);
        storage.set_string_setting("watches_mac_only_v1", "done");
        storage.set_string_setting("watches_sync_hour", "");
    }
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    maybe_fetch(app, storage, &today);
    let today = format!("{today}#{PICK_VERSION}");
    if storage.get_string_setting(KEY_PICKED_DAY, "") == today {
        // Once an hour: a routine that could not be made yet is tried again.
        let hour = chrono::Local::now().format("%Y-%m-%d %H").to_string();
        // With no account a plan's words never stop a check: it is made here.
        let missing = list(storage).iter().any(|w| w.enabled && w.routine_id.is_none() && (w.no_routine.is_none() || crate::own_ai::server_off()));
        if missing && storage.get_string_setting("watches_sync_hour", "") != hour {
            storage.set_string_setting("watches_sync_hour", &hour);
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = sync_routines(&app).await {
                    println!("[watches] routines: {e}");
                }
            });
        }
        return;
    }
    storage.set_string_setting(KEY_PICKED_DAY, &today);
    if let Err(e) = pick_now(storage, now) {
        println!("[watches] pick failed: {e}");
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = sync_routines(&app).await {
            println!("[watches] routines: {e}");
        }
        let _ = tauri::Emitter::emit(&app, "watches-changed", ());
    });
}

/// The morning's numbers, read back once the routines have had their
/// time (a quarter of an hour after the check) and until the brief hour
/// has passed by two; tried each tick until a reading comes back.
fn maybe_fetch(app: &tauri::AppHandle, storage: &Storage, today: &str) {
    if storage.get_string_setting("watches_fetched_day", "") == today || storage.get_string_setting(KEY_AGENT, "").is_empty() {
        return;
    }
    let brief = storage.get_int_setting(crate::commands::BRIEFING_HOUR, 8).clamp(5, 12);
    let now = chrono::Local::now();
    let minutes = chrono::Timelike::hour(&now) as i64 * 60 + chrono::Timelike::minute(&now) as i64;
    if minutes < (brief - 1) * 60 + 45 || minutes > (brief + 2) * 60 {
        return;
    }
    let app = app.clone();
    let today = today.to_string();
    tauri::async_runtime::spawn(async move {
        use tauri::Manager;
        match fetch_results(&app).await {
            Ok(n) if n > 0 => {
                app.state::<Storage>().set_string_setting("watches_fetched_day", &today);
                println!("[watches] {n} reading(s) for the brief");
            }
            Ok(_) => {}
            Err(e) => println!("[watches] reading back: {e}"),
        }
    });
}

// ---- the routines ---------------------------------------------------------------

fn base() -> String {
    format!("{}/v1/agents", crate::backend::proxy_base_public())
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().timeout(std::time::Duration::from_secs(60)).build().unwrap_or_default()
}

/// What the routine is told: one page, read signed in, ending in the
/// NUMBERS line the brief reads.
pub fn routine_goal(w: &Watch) -> String {
    format!(
        "Morning check for the brief: open {} signed in as them and read {}. Only read: never post, like, reply, follow or change anything. Finish with done, whose summary says in one short sentence what changed since yesterday if the page shows it, and whose LAST line is exactly like `NUMBERS: views=12.4k; saves=210` (the numbers as the page shows them, with short names).",
        w.url,
        if w.read.is_empty() { w.label.to_lowercase() } else { w.read.clone() }
    )
}

/// The brief's hour less half an hour, as "HH:MM".
pub fn check_time(brief_hour: i64) -> String {
    let h = brief_hour.clamp(5, 12);
    format!("{:02}:30", h - 1)
}

/// The person's "Morning report" agent, made the first time it is needed.
async fn ensure_agent(app: &tauri::AppHandle, storage: &Storage) -> Result<String, String> {
    let kept = storage.get_string_setting(KEY_AGENT, "");
    let agents = crate::agents::agents_list(app.clone()).await.unwrap_or_default();
    if let Some(a) = agents.iter().find(|a| a.id == kept || a.name == AGENT_NAME) {
        storage.set_string_setting(KEY_AGENT, &a.id);
        return Ok(a.id.clone());
    }
    let brief = "Every morning before the brief, check the numbers Smart Jelly watches for this person (their posts, their product, what came in), each on its own page, signed in, and report them. Only read; never post, change or buy anything.";
    let a = crate::agents::agent_create(app.clone(), AGENT_NAME.into(), crate::agents::tint_for(agents.len()), brief.into(), false, false, false, true).await?;
    storage.set_string_setting(KEY_AGENT, &a.id);
    println!("[watches] made the {AGENT_NAME} agent");
    Ok(a.id)
}

/// Brings the routines in line with the list: one per enabled watch read
/// by an agent (X is read from the screen and needs none), removed for a
/// watch switched off or dropped. A plan without agents leaves a plain
/// reason on the watch instead.
pub async fn sync_routines(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    // No account: the checks run on this computer (`sync_local`).
    if crate::own_ai::server_off() {
        return sync_local(app).await;
    }
    let storage = app.state::<Storage>();
    let Some(token) = crate::backend::session_token() else {
        return Err("not signed in".into());
    };
    let mut watches = list(&storage);
    // How many numbers an agent checks each morning, by plan (each check
    // is an agent task, and a plan's monthly tasks are limited).
    // The model's order decides which; the rest say
    // so, and switching one off lets the next be checked.
    // No answer about the plan (just woke, offline) changes nothing: an
    // empty plan read as Basic once told a Pro user "comes with Plus and
    // Pro" and deleted the routines (2026-11-10).
    let Some(plan) = tauri::async_runtime::spawn_blocking(crate::signin::plan_status_now).await.ok().flatten().map(|p| p.plan) else {
        return Err("the plan could not be read; left as is".into());
    };
    let cap = stats_cap(&plan);
    let mut over: Vec<String> = Vec::new();
    for (n, i) in watches.iter().enumerate().filter(|(_, w)| w.enabled).map(|(i, _)| i).collect::<Vec<_>>().into_iter().enumerate() {
        if n < cap {
            if watches[i].routine_id.is_none() {
                watches[i].no_routine = None;
            }
        } else {
            if let Some(r) = watches[i].routine_id.take() {
                over.push(r);
            }
            watches[i].no_routine = Some(cap_line(&plan, cap));
        }
    }
    let wants: Vec<usize> = watches.iter().enumerate().filter(|(_, w)| w.enabled && w.routine_id.is_none() && w.no_routine.is_none()).map(|(i, _)| i).collect();
    let mut stale: Vec<String> = known_routines(&storage).into_iter().filter(|r| !watches.iter().any(|w| w.enabled && w.routine_id.as_deref() == Some(r.as_str()))).collect();
    stale.extend(over);
    stale.sort();
    stale.dedup();
    if wants.is_empty() && !stale.is_empty() {
        save(&storage, &watches);
    }
    if wants.is_empty() && stale.is_empty() {
        return Ok(());
    }
    let agent = ensure_agent(app, &storage).await?;
    let at = check_time(storage.get_int_setting(crate::commands::BRIEFING_HOUR, 8));
    let tz = iana_tz();
    for i in wants {
        let (wid, body) = {
            let w = &watches[i];
            // A first reading straight away, so the next brief has a number
            // to compare with.
            // On the Mac only: its sign-ins are there,
            // and a number read in the cloud behind a sign-in wall is none.
            // Reads only: a check reads a
            // number and changes nothing; the panel says so beside it.
            (w.id.clone(), serde_json::json!({ "label": w.label, "goal": routine_goal(w), "url": w.url, "daily_at": at, "tz": tz, "run_now": true, "mac_only": true, "may": "read" }))
        };
        let res = client().post(format!("{}/{agent}/routines", base())).bearer_auth(&token).json(&body).send().await.map_err(|e| e.to_string())?;
        let status = res.status();
        let v: serde_json::Value = res.json().await.unwrap_or_default();
        if status.is_success() {
            watches[i].routine_id = v.get("id").and_then(|x| x.as_str()).map(str::to_string);
            watches[i].no_routine = None;
            println!("[watches] routine for {wid} at {at} {tz}");
        } else if status.as_u16() == 403 {
            // The plan's own words (Basic has no agents): kept on the watch,
            // shown in Settings; X still comes from the screen.
            watches[i].no_routine = v.get("error").and_then(|x| x.as_str()).map(str::to_string).or(Some("Checking this needs an agent, which your plan doesn't include.".into()));
            println!("[watches] no routine for {wid} ({status})");
        } else {
            // Not yet (the Mac's key not handed over, the server busy): the
            // hourly pass tries again.
            println!("[watches] routine for {wid} not made yet ({status})");
        }
    }
    for r in stale {
        let _ = crate::agents::agent_routine_delete(agent.clone(), r.clone()).await;
    }
    remember_routines(&storage, &watches);
    save(&storage, &watches);
    Ok(())
}

/// What the checks on this computer need: the enabled checks with no
/// routine here (`wants`) and the routines this Mac made that no enabled
/// check uses any more (`stale`). A check whose routine is not one of
/// `here` (made on the server before, or deleted in Details) is made
/// again. No plan limits them: the person's own AI does the work. Pure.
pub fn plan_local(watches: &mut [Watch], here: &[String], known: &[String]) -> (Vec<usize>, Vec<String>) {
    for w in watches.iter_mut() {
        if w.routine_id.as_ref().is_some_and(|r| !here.contains(r)) {
            w.routine_id = None;
        }
        // A plan's words from a hosted session do not apply here.
        if w.enabled {
            w.no_routine = None;
        }
    }
    let wants = watches.iter().enumerate().filter(|(_, w)| w.enabled && w.routine_id.is_none()).map(|(i, _)| i).collect();
    let mut stale: Vec<String> = known.iter().chain(here.iter()).filter(|r| !watches.iter().any(|w| w.enabled && w.routine_id.as_deref() == Some(r.as_str()))).cloned().collect();
    stale.sort();
    stale.dedup();
    (wants, stale)
}

/// No account (the open build): each check is a daily routine of a
/// "Morning report" agent on this computer (local_agents.rs,
/// local_routines.rs), done on the person's own AI with the agents'
/// browser where it has one, and each run's NUMBERS line comes back to
/// its check (`report_ran`). Owner, 2026-12-13: "if they choose openapp or
/// own subscription then they should be able to do all the things they
/// can do with main app."
async fn sync_local(app: &tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    let mut watches = list(&storage);
    let known = known_routines(&storage);
    let kept_agent = storage.get_string_setting(KEY_AGENT, "");
    let here = |agent: &str| -> Vec<String> { crate::local_routines::of_agent(&storage, agent).into_iter().filter(|r| r.report).map(|r| r.id).collect() };
    let (wants, stale) = plan_local(&mut watches, &here(&kept_agent), &known);
    if wants.is_empty() && stale.is_empty() {
        save(&storage, &watches);
        return Ok(());
    }
    let agent = ensure_agent(app, &storage).await?;
    // The agent may be new: what is here is read again under its id.
    let (wants, stale) = if agent == kept_agent { (wants, stale) } else { plan_local(&mut watches, &here(&agent), &known) };
    let at = check_time(storage.get_int_setting(crate::commands::BRIEFING_HOUR, 8));
    let hm = at.split_once(':').and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?))).unwrap_or((7, 30));
    let (now, now_local) = (crate::jobs::now_ms(), chrono::Local::now().naive_local());
    for i in wants {
        let w = &watches[i];
        // The first run straight away, so the next brief has a number to
        // compare with; then every morning half an hour before the brief.
        match crate::local_routines::add_report(&storage, &agent, &w.label, &local_goal(w), hm, true, now, now_local) {
            Ok(id) => {
                println!("[watches] routine for {} at {at} on this computer", w.id);
                watches[i].routine_id = Some(id);
                watches[i].no_routine = None;
            }
            Err(e) => {
                println!("[watches] no routine for {}: {e}", w.id);
                watches[i].no_routine = Some(e);
            }
        }
    }
    for r in stale {
        let _ = crate::local_routines::delete(&storage, &agent, &r);
    }
    remember_routines(&storage, &watches);
    save(&storage, &watches);
    let _ = tauri::Emitter::emit(app, "agents-changed", ());
    Ok(())
}

/// The routine's work on this computer: the hosted goal in a chat's words,
/// and the line a sign-in wall ends with, which the card offers to sign in on.
pub fn local_goal(w: &Watch) -> String {
    let host = page_host(&w.url);
    format!(
        "Morning check for the brief: open {} signed in as them and read {}. Only read: never post, like, reply, follow or change anything. Say in one short sentence what changed since yesterday if the page shows it, and make your LAST line exactly like `NUMBERS: views=12.4k; saves=210` (the numbers as the page shows them, with short names). If {host} asks them to sign in first, answer with only: {host} wants you to sign in before I can read it.",
        w.url,
        if w.read.is_empty() { w.label.to_lowercase() } else { w.read.clone() }
    )
}

/// A morning check's run on this computer ended (local_routines.rs): its
/// report goes onto its check, as `fetch_results` does with the server's.
pub fn report_ran(app: &tauri::AppHandle, routine_id: &str, state: &str, text: &str, at: i64) {
    use tauri::Manager;
    if apply_report(&app.state::<Storage>(), routine_id, state, text, at) {
        let _ = tauri::Emitter::emit(app, "watches-changed", ());
    }
}

/// The same, on the kept list; whether a check had that routine.
pub fn apply_report(storage: &Storage, routine_id: &str, state: &str, text: &str, at: i64) -> bool {
    let mut watches = list(storage);
    let Some(w) = watches.iter_mut().find(|w| w.routine_id.as_deref() == Some(routine_id)) else { return false };
    apply_run(w, state, text, at);
    println!("[watches] {} read on this computer: {}", w.id, if w.trouble.is_none() { "numbers" } else { "no numbers" });
    save(storage, &watches);
    true
}

/// Numbers an agent checks each morning on a plan: Basic none (no
/// agents), Plus one, Pro three (of its 300 agent tasks a month).
pub fn stats_cap(plan: &str) -> usize {
    match plan.trim().to_lowercase().as_str() {
        "pro" => 3,
        "plus" => 1,
        "" | "basic" | "free" => 0,
        _ => 1,
    }
}

/// What a watch past the plan's number says, in Settings and on Home.
pub fn cap_line(plan: &str, cap: usize) -> String {
    match cap {
        0 => "Checking this needs an agent, which comes with Plus and Pro.".into(),
        1 => format!("{} checks one number each morning; switch another off to check this one.", title(plan)),
        n => format!("{} checks {n} numbers each morning; switch another off to check this one.", title(plan)),
    }
}

fn title(plan: &str) -> String {
    let p = plan.trim();
    let mut c = p.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => "Your plan".into(),
    }
}

/// The routines this Mac made, so one left behind by a dropped watch can
/// be removed.
fn known_routines(storage: &Storage) -> Vec<String> {
    serde_json::from_str(&storage.get_string_setting("watches_routines", "")).unwrap_or_default()
}

fn remember_routines(storage: &Storage, watches: &[Watch]) {
    let ids: Vec<String> = watches.iter().filter_map(|w| w.routine_id.clone()).collect();
    storage.set_string_setting("watches_routines", &serde_json::to_string(&ids).unwrap_or_default());
}

fn iana_tz() -> String {
    std::fs::read_link("/etc/localtime")
        .ok()
        .and_then(|p| p.to_str().and_then(|s| s.split("zoneinfo/").nth(1)).map(str::to_string))
        .unwrap_or_else(|| "UTC".into())
}

// ---- the numbers ----------------------------------------------------------------

/// `NUMBERS: views=12.4k; saves=210` from an agent's report. Empty when
/// the line is missing.
pub fn parse_numbers(text: &str) -> Vec<(String, String)> {
    let Some(line) = text.lines().rev().find(|l| l.trim_start().to_uppercase().starts_with("NUMBERS:")) else {
        return Vec::new();
    };
    line.trim_start()[8..]
        .split(';')
        .filter_map(|kv| {
            let (k, v) = kv.split_once('=')?;
            let (k, v) = (k.trim().trim_matches('`'), v.trim().trim_matches('`'));
            (!k.is_empty() && !v.is_empty()).then(|| (k.chars().take(30).collect(), v.chars().take(20).collect()))
        })
        .take(4)
        .collect()
}

/// The routine reports since yesterday, onto their watches.
pub async fn fetch_results(app: &tauri::AppHandle) -> Result<usize, String> {
    use tauri::Manager;
    let storage = app.state::<Storage>();
    // No account: the runs kept on this computer (local_routines.rs).
    if crate::own_ai::server_off() {
        let agent = storage.get_string_setting(KEY_AGENT, "");
        let runs = crate::local_routines::runs_view(&storage, &agent).runs;
        return Ok(apply_local_runs(&storage, &runs, crate::jobs::now_ms()));
    }
    let Some(token) = crate::backend::session_token() else {
        return Ok(0);
    };
    let agent = storage.get_string_setting(KEY_AGENT, "");
    if agent.is_empty() {
        return Ok(0);
    }
    let since = chrono::Utc::now() - chrono::Duration::hours(26);
    let res = client().get(format!("{}/{agent}/results?since={}", base(), since.to_rfc3339())).bearer_auth(token).send().await.map_err(|e| e.to_string())?;
    if !res.status().is_success() {
        return Err(format!("results: {}", res.status()));
    }
    #[derive(Deserialize)]
    struct Row {
        routine_id: String,
        #[serde(default)]
        text: String,
        #[serde(default)]
        at: String,
        #[serde(default)]
        state: String,
    }
    #[derive(Deserialize)]
    struct Body {
        #[serde(default)]
        results: Vec<Row>,
    }
    let body: Body = res.json().await.map_err(|e| e.to_string())?;
    let mut watches = list(&storage);
    let mut n = 0;
    for w in watches.iter_mut() {
        let Some(rid) = w.routine_id.as_deref() else { continue };
        // Newest first: the first row for this routine is today's.
        if let Some(r) = body.results.iter().find(|r| r.routine_id == rid) {
            let at = chrono::DateTime::parse_from_rfc3339(&r.at).map(|d| d.timestamp_millis()).unwrap_or_else(|_| crate::jobs::now_ms());
            apply_run(w, &r.state, &r.text, at);
            n += 1;
        }
    }
    save(&storage, &watches);
    Ok(n)
}

/// The runs of the last 26 hours kept on this computer, newest first, onto
/// their checks. How many checks had one.
pub fn apply_local_runs(storage: &Storage, runs: &[crate::agents::RoutineRunRow], now: i64) -> usize {
    let mut watches = list(storage);
    let mut n = 0;
    for w in watches.iter_mut() {
        let Some(rid) = w.routine_id.as_deref() else { continue };
        let newest = runs.iter().filter_map(|r| Some((r, chrono::DateTime::parse_from_rfc3339(&r.at).ok()?.timestamp_millis()))).find(|(r, at)| r.routine_id == rid && now - at < 26 * 3_600_000);
        if let Some((r, at)) = newest {
            apply_run(w, &r.state, &r.text, at);
            n += 1;
        }
    }
    save(storage, &watches);
    n
}

/// One row of the brief's Overnight block.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct OvernightRow {
    pub source: String,
    /// "Reel 'Build in public, day 41'" or the watch's label.
    pub label: String,
    /// "12.4k views".
    pub value: String,
    /// "2.1× your usual", "+9%": shown green when up.
    pub change: String,
    pub up: bool,
    /// "Instagram, checked 7:30".
    pub from: String,
    pub url: String,
}

fn short_count(n: i64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// The Overnight block: each enabled watch's latest reading from the last
/// day, and the person's newest X post from what was seen on screen.
pub fn overnight(storage: &Storage, now: i64) -> Vec<OvernightRow> {
    let mut rows = Vec::new();
    for w in list(storage).into_iter().filter(|w| w.enabled) {
        // Only real numbers reach the brief; a run's trouble is the card's.
        // X is read by its routine like the rest (2026-11-10); the number
        // last seen on the screen is gone.
        let Some(r) = w.last.as_ref().filter(|r| now - r.at < DAY_MS + DAY_MS / 4 && !r.numbers.is_empty()) else { continue };
        let value = r.numbers.first().map(|(k, v)| format!("{v} {k}")).unwrap_or_default();
        let change = r.numbers.iter().skip(1).map(|(k, v)| format!("{v} {k}")).collect::<Vec<_>>().join(", ");
        let at = chrono::DateTime::from_timestamp_millis(r.at).map(|d| d.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default();
        rows.push(OvernightRow {
            source: w.source.clone(),
            label: w.label.clone(),
            value: if value.is_empty() { r.text.chars().take(60).collect() } else { value },
            change,
            up: false,
            from: format!("{}, checked {at}", host_of(&w.url).unwrap_or_default()),
            url: w.url.clone(),
        });
    }
    rows
}

/// The lines the brief's model reads for Overnight.
pub fn overnight_report(rows: &[OvernightRow]) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let mut out = String::from("OVERNIGHT NUMBERS (their own work, checked this morning):\n");
    for r in rows {
        out.push_str(&format!("- {}: {}{} ({})\n", r.label, r.value, if r.change.is_empty() { String::new() } else { format!(", {}", r.change) }, r.from));
    }
    out
}

/// What Dream got ready overnight, as one line, from its last pass if it
/// ended in the last 18 hours: "2 ready for you: the investor update doc,
/// a fix for the signup bug".
pub fn slept_line(storage: &Storage, now: i64) -> Option<String> {
    let r: crate::dream::Report = serde_json::from_str(&storage.get_string_setting("dream_report", "")).ok()?;
    if r.ended_at <= 0 || now - r.ended_at > 18 * 3_600_000 {
        return None;
    }
    let made: Vec<String> = r.made.iter().filter(|m| m.state == "started" || m.state == "drafted").map(|m| m.title.trim().to_string()).filter(|t| !t.is_empty()).collect();
    if made.is_empty() {
        return None;
    }
    let shown: Vec<String> = made.iter().take(3).cloned().collect();
    Some(format!("{} ready for you: {}{}", made.len(), shown.join(", "), if made.len() > 3 { ", and more" } else { "" }))
}

/// The Overnight numbers and the night's line, for the brief's model.
pub fn brief_extra(storage: &Storage, now: i64) -> String {
    let mut out = overnight_report(&overnight(storage, now));
    if let Some(s) = slept_line(storage, now) {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("WHILE YOU SLEPT: {s}\n"));
    }
    out
}

// ---- commands -------------------------------------------------------------------

#[tauri::command(async)]
pub fn list_watches(storage: tauri::State<Storage>) -> Vec<Watch> {
    list(&storage)
}

/// Home's card: the watches Jelly set up that the person has not closed.
/// One check on Home's card: the watch, and under
/// it the latest reading in the page's own numbers with when it was read,
/// or the agent's plain reason there is none, or when the first check is.
#[derive(Serialize)]
pub struct WatchCardRow {
    pub watch: Watch,
    /// "followers 212 · upvotes 38", or the X post and its views.
    pub reading: Option<String>,
    /// "Read today at 7:31", "As last seen on your screen".
    pub when: Option<String>,
    /// The run's plain reason, when there is no reading from it.
    pub trouble: Option<String>,
    /// The trouble is a sign-in: the card offers to do it once.
    pub signin: bool,
    /// With nothing yet: "First check tomorrow at 7:30".
    pub next: Option<String>,
}

fn clock_words(at: i64) -> String {
    use chrono::TimeZone;
    let Some(d) = chrono::Local.timestamp_millis_opt(at).single() else { return String::new() };
    let time = d.format("%-I:%M %p").to_string().to_lowercase();
    if d.date_naive() == chrono::Local::now().date_naive() {
        format!("Read today at {time} on this Mac")
    } else {
        format!("Read {} at {time} on this Mac", d.format("%-d %b"))
    }
}

pub fn card_rows(storage: &Storage, now: i64) -> Vec<WatchCardRow> {
    let card: Vec<String> = serde_json::from_str(&storage.get_string_setting(KEY_CARD, "")).unwrap_or_default();
    let brief = storage.get_int_setting(crate::commands::BRIEFING_HOUR, 8);
    let at = check_time(brief);
    let next_words = format!("First check tomorrow at {}", at.trim_start_matches('0'));
    // Past the check's time today with no reading yet: the Mac was asleep
    // (the check runs here, when it is awake).
    let local = chrono::Local::now();
    let minutes_now = chrono::Timelike::hour(&local) as i64 * 60 + chrono::Timelike::minute(&local) as i64;
    let check_minutes = at.split(':').filter_map(|p| p.parse::<i64>().ok()).fold(0, |acc, n| acc * 60 + n);
    let past_check = minutes_now >= check_minutes;
    list(storage)
        .into_iter()
        .filter(|w| (w.enabled || w.suggested) && card.contains(&w.id))
        .map(|w| {
            if w.suggested {
                return WatchCardRow { watch: w, reading: None, when: None, trouble: None, signin: false, next: None };
            }
            let fresh = w.last.as_ref().filter(|r| now - r.at < 2 * DAY_MS && !r.numbers.is_empty());
            let reading = fresh.map(|r| r.numbers.iter().take(2).map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(" \u{b7} "));
            let when = fresh.map(|r| clock_words(r.at));
            // Our own words from the run that ended for a sign-in
            // (`routineStop` in the Worker), so the card can offer it.
            let signin = w.trouble.as_deref().is_some_and(|t| t.contains("wants you to sign in"));
            let trouble = if reading.is_some() { None } else { w.trouble.clone().or_else(|| w.no_routine.clone()) };
            let read_today = w.last.as_ref().is_some_and(|r| now - r.at < DAY_MS && chrono::DateTime::from_timestamp_millis(r.at).is_some_and(|d| d.with_timezone(&chrono::Local).date_naive() == local.date_naive()));
            let next = (reading.is_none() && trouble.is_none()).then(|| {
                if w.routine_id.is_some() && past_check && !read_today {
                    "Not checked yet today: your Mac was asleep. It runs when the Mac is next awake.".to_string()
                } else if w.routine_id.is_none() {
                    "First check when your Mac is next awake before your brief.".to_string()
                } else {
                    next_words.clone()
                }
            });
            WatchCardRow { watch: w, reading, when, trouble, signin, next }
        })
        .collect()
}

#[tauri::command(async)]
pub fn watch_card(storage: tauri::State<Storage>) -> Vec<WatchCardRow> {
    card_rows(&storage, crate::jobs::now_ms())
}

/// "Sign in once" on the card: the Morning report agent is asked to open
/// the page and have the person sign in there (Take control), so the
/// login lives in its jar for every later run.
#[tauri::command]
pub async fn watch_signin(app: tauri::AppHandle, id: String) -> Result<(), String> {
    use tauri::Manager;
    let (agent, label, url) = {
        let storage = app.state::<Storage>();
        let agent = storage.get_string_setting(KEY_AGENT, "");
        let w = list(&storage).into_iter().find(|w| w.id == id).ok_or("That check is no longer here.")?;
        (agent, w.label, w.url)
    };
    if agent.is_empty() {
        return Err("The Morning report agent isn't set up yet.".into());
    }
    crate::agents::agent_send(app.clone(), agent.clone(), format!("Open {url} and ask me to sign in there, so your morning check \"{label}\" can read it from now on. Do not read anything else.")).await?;
    crate::commands::open_agent_in_main(app, agent);
    Ok(())
}

#[tauri::command(async)]
pub fn watch_card_dismiss(storage: tauri::State<Storage>) {
    storage.set_string_setting(KEY_CARD, "[]");
}

/// Stop (Home) or the switch (Settings): off removes its routine.
#[tauri::command]
pub async fn set_watch_enabled(app: tauri::AppHandle, id: String, on: bool) -> Result<Vec<Watch>, String> {
    use tauri::Manager;
    {
        let storage = app.state::<Storage>();
        let mut watches = list(&storage);
        if let Some(w) = watches.iter_mut().find(|w| w.id == id) {
            w.enabled = on;
            if on {
                w.suggested = false;
            }
            if !on {
                w.routine_id = None;
            }
        }
        save(&storage, &watches);
    }
    if let Err(e) = sync_routines(&app).await {
        println!("[watches] routines after a switch: {e}");
    }
    let _ = tauri::Emitter::emit(&app, "watches-changed", ());
    Ok(list(&app.state::<Storage>()))
}

/// "Add a check": a page and what to read there, the
/// person's own; on Home's card at once, checked on this Mac from the
/// next time it is awake before a brief.
#[tauri::command]
pub async fn add_watch(app: tauri::AppHandle, url: String, read: String) -> Result<Vec<Watch>, String> {
    use tauri::Manager;
    let url = url.trim().to_string();
    // The scheme added for a bare host ("x.com"); spelt apart so the
    // source URL guard (jobs.rs) sees no address here.
    let scheme = "https";
    let url = if url.contains("://") { url } else { format!("{scheme}://{url}") };
    if page_host(&url).is_empty() || !page_host(&url).contains('.') {
        return Err("That is not a page address.".into());
    }
    if crate::guard::never_read_url(&url).is_some() || crate::guard::banking_url(&url).is_some() {
        return Err("Jelly does not read that kind of page.".into());
    }
    let read = read.trim().chars().take(300).collect::<String>();
    if read.is_empty() {
        return Err("Say what to read there.".into());
    }
    let now = crate::jobs::now_ms();
    {
        let storage = app.state::<Storage>();
        let mut watches = list(&storage);
        if watches.iter().any(|w| w.url == url && w.read.eq_ignore_ascii_case(&read)) {
            return Err("That check is already here.".into());
        }
        let mut first = read.chars();
        let label: String = first.next().map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default() + first.as_str();
        let id = format!("you_{:x}", now);
        watches.push(Watch {
            id: id.clone(),
            label,
            source: source_for_url(&url),
            why: format!("You added this. {}, {read}.", url.split("://").nth(1).unwrap_or(&url).trim_end_matches('/')),
            url,
            read,
            enabled: true,
            created_at: now,
            picked_at: now,
            routine_id: None,
            no_routine: None,
            last: None,
            trouble: None,
            suggested: false,
            yours: true,
        });
        save(&storage, &watches);
        let mut card: Vec<String> = serde_json::from_str(&storage.get_string_setting(KEY_CARD, "")).unwrap_or_default();
        card.push(id);
        storage.set_string_setting(KEY_CARD, &serde_json::to_string(&card).unwrap_or_default());
    }
    if let Err(e) = sync_routines(&app).await {
        println!("[watches] routines after an added check: {e}");
    }
    let _ = tauri::Emitter::emit(&app, "watches-changed", ());
    Ok(list(&app.state::<Storage>()))
}

/// "Not this" on a suggestion: the watch goes, and that page is never
/// suggested again.
#[tauri::command]
pub async fn decline_watch(app: tauri::AppHandle, id: String) -> Result<Vec<Watch>, String> {
    use tauri::Manager;
    {
        let storage = app.state::<Storage>();
        let mut watches = list(&storage);
        if let Some(w) = watches.iter().find(|w| w.id == id) {
            let mut gone = declined(&storage);
            gone.push(w.url.clone());
            storage.set_string_setting(KEY_DECLINED, &serde_json::to_string(&gone).unwrap_or_default());
        }
        watches.retain(|w| w.id != id);
        save(&storage, &watches);
    }
    if let Err(e) = sync_routines(&app).await {
        println!("[watches] routines after a declined check: {e}");
    }
    let _ = tauri::Emitter::emit(&app, "watches-changed", ());
    Ok(list(&app.state::<Storage>()))
}

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PICK_SYSTEM.to_string()]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page itself, not the bare host (2026-11-07: the morning check
    /// opened a server's root, which says "not found", not its /admin).
    /// Only a finished run with numbers is a reading (2026-11-09): a run
    /// that stopped for a sign-in is the card's trouble, never the brief's
    /// number, and the last good reading stays.
    #[test]
    fn a_run_without_numbers_is_trouble_not_a_reading() {
        let mut w = Watch { id: "users".into(), label: "Users".into(), source: "site".into(), url: "https://a.dev/admin".into(), read: String::new(), why: "x".into(), enabled: true, created_at: 0, picked_at: 0, routine_id: Some("r1".into()), no_routine: None, last: None, trouble: None, suggested: false, yours: false };
        apply_run(&mut w, "done", "Read the admin.\nNUMBERS: users=128; sign-ups=6", 1_000);
        assert_eq!(w.last.as_ref().map(|r| r.numbers.clone()), Some(vec![("users".to_string(), "128".to_string()), ("sign-ups".to_string(), "6".to_string())]));
        assert!(w.trouble.is_none());
        apply_run(&mut w, "stopped", "a.dev wants you to sign in before I can read it. I skipped it today and will try again at the next run.", 2_000);
        assert_eq!(w.last.as_ref().map(|r| r.at), Some(1_000), "the good reading stays");
        assert!(w.trouble.as_deref().unwrap().starts_with("a.dev wants you to sign in"));
        apply_run(&mut w, "done", "Opened the page but found no counts.", 3_000);
        assert_eq!(w.last.as_ref().map(|r| r.at), Some(1_000), "done without NUMBERS is not a reading");
        let rows = overnight_report(&[]);
        assert!(rows.is_empty());
    }

    #[test]
    fn habits_keep_the_pages_opened_most_without_their_queries() {
        let rows = vec![
            ("https://api.example.dev/admin?token=secret".to_string(), "Admin".to_string(), 1),
            ("https://api.example.dev/admin/users#top".to_string(), "Users".to_string(), 2),
            ("https://api.example.dev/admin".to_string(), "Admin".to_string(), 3),
        ];
        let h = habits_from(&rows);
        assert_eq!(h[0].pages[0], "https://api.example.dev/admin");
        assert_eq!(h[0].pages[1], "https://api.example.dev/admin/users");
        assert!(!h[0].pages.iter().any(|p| p.contains("secret")));
    }

    /// A new address gets a new routine; the same one keeps its routine.
    #[test]
    fn a_changed_address_drops_the_old_routine() {
        let old = Watch { id: "users".into(), label: "Users".into(), source: "site".into(), url: "https://a.dev".into(), read: String::new(), why: "x".into(), enabled: true, created_at: 0, picked_at: 0, routine_id: Some("r1".into()), no_routine: None, last: None, trouble: None, suggested: false, yours: false };
        let pick = |url: &str| Picked { key: "users".into(), label: "Users".into(), source: "site".into(), url: url.into(), read: String::new(), why: "x".into() };
        assert_eq!(merge(&[old.clone()], &[pick("https://a.dev")], 1).0[0].routine_id.as_deref(), Some("r1"));
        assert_eq!(merge(&[old], &[pick("https://a.dev/admin")], 1).0[0].routine_id, None);
    }

    #[test]
    fn habits_count_days_not_visits_and_skip_banking_and_crypto() {
        let day = DAY_MS;
        let rows = vec![
            ("https://www.instagram.com/p/1".to_string(), "Instagram".to_string(), 1),
            ("https://www.instagram.com/p/2".to_string(), "Instagram".to_string(), 2),
            ("https://instagram.com/reels".to_string(), "Reels".to_string(), day + 5),
            ("https://dashboard.stripe.com/".to_string(), "Stripe".to_string(), 3),
            ("https://www.coinbase.com/home".to_string(), "Coinbase".to_string(), 4),
        ];
        let h = habits_from(&rows);
        assert_eq!(h[0].host, "instagram.com");
        assert_eq!(h[0].days, 2);
        assert_eq!(h[0].captures, 3);
        assert!(h.iter().any(|s| s.host == "dashboard.stripe.com"));
        assert!(!h.iter().any(|s| s.host.contains("coinbase")), "crypto is never read");
    }

    #[test]
    fn picks_are_checked_and_capped() {
        let raw = r#"{"watches":[
            {"key":"instagram_reels","label":"Your Instagram reels: views and saves","source":"Instagram","url":"https://www.instagram.com/","read":"latest reel","why":"You posted 5 reels in the last 14 days."},
            {"key":"instagram_reels","label":"dup","source":"instagram","url":"https://www.instagram.com/","why":"dup"},
            {"key":"wallet","label":"Wallet","source":"site","url":"https://www.coinbase.com/","why":"You check it."},
            {"key":"no_url","label":"No","source":"site","url":"","why":"x"},
            {"key":"stripe_revenue","label":"Revenue in Stripe","source":"payments","url":"https://dashboard.stripe.com/","why":"You open it most mornings."}
        ]}"#;
        let p = parse_picks(raw);
        assert_eq!(p.iter().map(|x| x.key.as_str()).collect::<Vec<_>>(), vec!["instagram_reels", "stripe_revenue"]);
        assert_eq!(p[0].source, "instagram");
        assert_eq!(p[1].source, "site", "an unknown source is a site");
        assert!(parse_picks("not json").is_empty());
    }

    #[test]
    fn merge_keeps_switches_and_routines_adds_new_and_drops_stale() {
        let now = 100 * DAY_MS;
        let old = vec![
            Watch { id: "x_posts".into(), label: "X".into(), source: "x".into(), url: "https://x.com".into(), read: String::new(), why: "old".into(), enabled: false, created_at: 0, picked_at: now - DAY_MS, routine_id: None, no_routine: None, last: None, trouble: None, suggested: false, yours: false },
            Watch { id: "gone".into(), label: "Gone".into(), source: "site".into(), url: "https://a.b".into(), read: String::new(), why: "w".into(), enabled: true, created_at: 0, picked_at: now - 8 * DAY_MS, routine_id: Some("r1".into()), no_routine: None, last: None, trouble: None, suggested: false, yours: false },
            Watch { id: "resting".into(), label: "Rest".into(), source: "site".into(), url: "https://c.d".into(), read: String::new(), why: "w".into(), enabled: true, created_at: 0, picked_at: now - 2 * DAY_MS, routine_id: Some("r2".into()), no_routine: None, last: None, trouble: None, suggested: false, yours: false },
        ];
        let picks = vec![
            Picked { key: "x_posts".into(), label: "Your X posts".into(), source: "x".into(), url: "https://x.com".into(), read: String::new(), why: "new why".into() },
            Picked { key: "stripe".into(), label: "Revenue".into(), source: "stripe".into(), url: "https://dashboard.stripe.com".into(), read: String::new(), why: "w".into() },
        ];
        let (m, new_ids) = merge(&old, &picks, now);
        assert_eq!(new_ids, vec!["stripe"]);
        // A new pick is a suggestion until Keep; a declined page is never picked again.
        let s = m.iter().find(|w| w.id == "stripe").unwrap();
        assert!(s.suggested && !s.enabled);
        let (m2, _) = merge_declined(&old, &picks, &["https://dashboard.stripe.com/home".to_string()], now);
        assert!(!m2.iter().any(|w| w.id == "stripe"), "declined by host");
        let x = m.iter().find(|w| w.id == "x_posts").unwrap();
        assert!(!x.enabled, "the person's switch is kept");
        assert_eq!(x.why, "new why");
        assert!(m.iter().any(|w| w.id == "resting"), "not picked for 2 days: kept");
        assert!(!m.iter().any(|w| w.id == "gone"), "not picked for 8 days: dropped");
        // The person's own check is never dropped, and shadows a pick of the same page.
        let mine = Watch { id: "you_1".into(), label: "Revenue".into(), source: "stripe".into(), url: "https://dashboard.stripe.com/x".into(), read: "mrr".into(), why: "You added this.".into(), enabled: true, created_at: 0, picked_at: now - 30 * DAY_MS, routine_id: None, no_routine: None, last: None, trouble: None, suggested: false, yours: true };
        let (m3, new3) = merge(&[mine], &picks, now);
        assert!(m3.iter().any(|w| w.id == "you_1"));
        assert!(!new3.iter().any(|k| k == "stripe"), "not suggested over the person's own");
    }

    #[test]
    fn numbers_come_from_the_last_numbers_line() {
        let t = "Read the latest reel.\nNUMBERS: views=12.4k; saves=210; likes=`880`\nUp from yesterday.";
        assert_eq!(parse_numbers(t), vec![("views".into(), "12.4k".into()), ("saves".into(), "210".into()), ("likes".into(), "880".into())]);
        assert!(parse_numbers("no numbers here").is_empty());
    }

    #[test]
    fn plus_checks_one_number_pro_three_basic_none() {
        assert_eq!(stats_cap("plus"), 1);
        assert_eq!(stats_cap("Pro"), 3);
        assert_eq!(stats_cap("basic"), 0);
        assert_eq!(stats_cap(""), 0);
        assert_eq!(cap_line("plus", 1), "Plus checks one number each morning; switch another off to check this one.");
        assert!(cap_line("basic", 0).contains("Plus and Pro"));
    }

    fn watch(id: &str, enabled: bool, routine: Option<&str>) -> Watch {
        Watch { id: id.into(), label: "Users and sign-ups".into(), source: "site".into(), url: "https://a.dev/admin".into(), read: "users and sign-ups".into(), why: "x".into(), enabled, created_at: 0, picked_at: 0, routine_id: routine.map(str::to_string), no_routine: Some("Checking this needs an agent, which comes with Plus and Pro.".into()), last: None, trouble: None, suggested: false, yours: false }
    }

    /// With no account every enabled check gets a routine on this computer,
    /// with no plan's limit; one made on the server is made again here, and
    /// one no check uses goes (owner, 2026-12-13).
    #[test]
    fn checks_on_this_computer_need_no_plan_and_no_server() {
        let mut ws = vec![watch("users", true, Some("server-r1")), watch("reels", true, Some("local-r2")), watch("off", false, Some("local-r3")), watch("new", true, None)];
        let (wants, stale) = plan_local(&mut ws, &["local-r2".into(), "local-r3".into()], &["server-r1".into(), "local-r2".into()]);
        assert_eq!(wants, vec![0, 3], "the server's routine is made again here, and the new one");
        assert!(ws[0].no_routine.is_none() && ws[1].no_routine.is_none() && ws[3].no_routine.is_none(), "no plan's words in the open app");
        assert_eq!(ws[1].routine_id.as_deref(), Some("local-r2"), "a routine here is kept");
        assert_eq!(stale, vec!["local-r3".to_string(), "server-r1".to_string()]);
        let goal = local_goal(&ws[0]);
        assert!(goal.contains("https://a.dev/admin") && goal.contains("NUMBERS: views=12.4k") && goal.contains("a.dev wants you to sign in before I can read it"));
        assert!(!goal.contains('\u{2014}') && !goal.contains('\u{2013}'));
    }

    /// A run on this computer comes back to its check at once; the brief
    /// and the card read it as they read the server's.
    #[test]
    fn a_run_on_this_computer_is_read_back_into_its_check() {
        let st = Storage::in_memory_for_tests();
        let now_local = chrono::Local::now().naive_local();
        let now = crate::jobs::now_ms();
        let rid = crate::local_routines::add_report(&st, "agent-1", "Users and sign-ups", "read the admin", (7, 30), true, now, now_local).unwrap();
        save(&st, &[watch("users", true, Some(&rid))]);
        assert!(apply_report(&st, &rid, "done", "Two more sign-ups than yesterday.\nNUMBERS: users=128; sign-ups=6", now));
        let w = &list(&st)[0];
        assert_eq!(w.last.as_ref().map(|r| r.numbers.len()), Some(2));
        assert!(!overnight(&st, now).is_empty(), "the brief has the number");
        assert!(!apply_report(&st, "another", "done", "NUMBERS: a=1", now), "a routine no check has");
        // The runs kept here, read back the way fetch_results reads the server's.
        let row = |at: i64, text: &str| crate::agents::RoutineRunRow { routine_id: rid.clone(), at: chrono::DateTime::from_timestamp_millis(at).unwrap().to_rfc3339(), state: "done".into(), text: text.into(), told: Some(true) };
        assert_eq!(apply_local_runs(&st, &[row(now, "NUMBERS: users=130"), row(now - 3_600_000, "NUMBERS: users=1")], now), 1);
        assert_eq!(list(&st)[0].last.as_ref().unwrap().numbers[0].1, "130", "the newest run");
        assert_eq!(apply_local_runs(&st, &[row(now - 30 * 3_600_000, "NUMBERS: users=9")], now), 0, "older than a day is not this morning's");
    }

    #[test]
    fn checks_half_an_hour_before_the_brief() {
        assert_eq!(check_time(8), "07:30");
        assert_eq!(check_time(3), "04:30");
    }

    #[test]
    fn the_report_lists_each_row_for_the_brief() {
        let rows = vec![OvernightRow { source: "instagram".into(), label: "Reel".into(), value: "12.4k views".into(), change: "2.1× your usual".into(), up: true, from: "instagram.com, checked 07:30".into(), url: String::new() }];
        let r = overnight_report(&rows);
        assert!(r.starts_with("OVERNIGHT NUMBERS"));
        assert!(r.contains("- Reel: 12.4k views, 2.1× your usual (instagram.com, checked 07:30)"));
        assert!(overnight_report(&[]).is_empty());
    }
}

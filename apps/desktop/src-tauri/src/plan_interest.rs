//! Who wants to pay, before anyone can.
//!
//! Card payments are not live, so the paid plans' buttons -- "Interested"
//! on Plus, "Hell yeah, take my money" on Pro, in Billing and in
//! onboarding -- are a show of interest. Each click is kept here first and
//! then sent to the proxy (`/v1/plan-interest`) with the reader's session,
//! so the admin's "Ready to pay" list knows exactly who to write to the day
//! billing opens. A click made offline, or before signing in, waits in the
//! queue and goes on the five-minute tick; nothing is dropped for being
//! early.
//!
//! Every field is one of a fixed list the proxy also checks
//! (jellysync-proxy/src/plan_interest.ts); nothing a reader types goes.

use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::storage::Storage;

const PLANS: &[&str] = &["plus", "pro"];
const CYCLES: &[&str] = &["monthly", "annual"];
const SOURCES: &[&str] = &["billing", "onboarding"];
const CURRENT: &[&str] = &["basic", "plus", "pro"];

const QUEUE_KEY: &str = "plan_interest_pending";
/// Far more clicks than anyone makes; a bound so a stuck queue cannot grow.
const MAX_QUEUED: usize = 50;

/// One send at a time: the tick and a click can both call `maybe_send`.
static SENDING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Click {
    id: String,
    plan: String,
    cycle: String,
    source: String,
    current_plan: Option<String>,
    /// ms since the epoch, when the button was pressed.
    at: i64,
}

fn load(storage: &Storage) -> Vec<Click> {
    serde_json::from_str(&storage.get_string_setting(QUEUE_KEY, "[]")).unwrap_or_default()
}

fn save(storage: &Storage, queue: &[Click]) {
    storage.set_string_setting(QUEUE_KEY, &serde_json::to_string(queue).unwrap_or_else(|_| "[]".into()));
}

/// The click to keep, or why it is refused.
fn check(plan: &str, cycle: &str, source: &str, current: Option<&str>, at: i64) -> Result<Click, String> {
    if !PLANS.contains(&plan) {
        return Err(format!("unknown plan {plan:?}"));
    }
    if !CYCLES.contains(&cycle) {
        return Err(format!("unknown cycle {cycle:?}"));
    }
    if !SOURCES.contains(&source) {
        return Err(format!("unknown source {source:?}"));
    }
    Ok(Click {
        id: format!("{at}-{plan}-{source}"),
        plan: plan.into(),
        cycle: cycle.into(),
        source: source.into(),
        current_plan: current.filter(|c| CURRENT.contains(c)).map(str::to_string),
        at,
    })
}

/// Keeps a click and sends whatever is waiting.
pub fn record(app: &AppHandle, plan: &str, cycle: &str, source: &str, current: Option<&str>) -> Result<(), String> {
    let click = check(plan, cycle, source, current, chrono::Utc::now().timestamp_millis())?;
    let storage = app.state::<Storage>();
    let mut queue = load(&storage);
    queue.push(click);
    let start = queue.len().saturating_sub(MAX_QUEUED);
    save(&storage, &queue[start..]);
    maybe_send(app);
    Ok(())
}

/// Sends the waiting clicks, oldest first; each one leaves the queue only
/// once the proxy has taken it. Called after a click and on the tick.
pub fn maybe_send(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let queue = load(&storage);
    if queue.is_empty() {
        return;
    }
    let Some(token) = crate::backend::session_token() else {
        return;
    };
    if SENDING.swap(true, Ordering::SeqCst) {
        return;
    }
    let url = format!("{}/v1/plan-interest", crate::backend::proxy_base_public());
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let client = reqwest::Client::new();
        for click in queue {
            let body = serde_json::json!({
                "plan": click.plan,
                "cycle": click.cycle,
                "source": click.source,
                "current_plan": click.current_plan,
                "clicked_at": click.at,
            });
            let sent = client
                .post(&url)
                .bearer_auth(&token)
                .json(&body)
                .timeout(std::time::Duration::from_secs(20))
                .send()
                .await;
            match sent {
                Ok(r) if r.status().is_success() => {
                    let storage = app.state::<Storage>();
                    let left: Vec<Click> = load(&storage).into_iter().filter(|c| c.id != click.id).collect();
                    save(&storage, &left);
                    println!("[plan-interest] sent {} ({})", click.plan, click.source);
                }
                // A refusal will not change on a retry; drop it rather than
                // resend it every five minutes forever.
                Ok(r) if r.status().is_client_error() && r.status().as_u16() != 401 => {
                    let storage = app.state::<Storage>();
                    let left: Vec<Click> = load(&storage).into_iter().filter(|c| c.id != click.id).collect();
                    save(&storage, &left);
                    println!("[plan-interest] refused: HTTP {} -- dropped", r.status());
                }
                Ok(r) => {
                    println!("[plan-interest] not accepted: HTTP {} -- will try again", r.status());
                    break;
                }
                Err(e) => {
                    println!("[plan-interest] not sent: {e} -- will try again");
                    break;
                }
            }
        }
        SENDING.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_listed_values() {
        let c = check("pro", "annual", "billing", Some("basic"), 1).unwrap();
        assert_eq!((c.plan.as_str(), c.cycle.as_str(), c.source.as_str()), ("pro", "annual", "billing"));
        assert_eq!(c.current_plan.as_deref(), Some("basic"));
        assert!(check("basic", "monthly", "billing", None, 1).is_err());
        assert!(check("plus", "weekly", "billing", None, 1).is_err());
        assert!(check("plus", "monthly", "settings", None, 1).is_err());
        // A current plan off the list is dropped, not stored.
        assert_eq!(check("plus", "monthly", "onboarding", Some("gold"), 1).unwrap().current_plan, None);
    }

    #[test]
    fn lists_match_the_proxy() {
        // jellysync-proxy/src/plan_interest.ts INTEREST_PLANS, CYCLES, INTEREST_SOURCES.
        assert_eq!(PLANS, &["plus", "pro"]);
        assert_eq!(CYCLES, &["monthly", "annual"]);
        assert_eq!(SOURCES, &["billing", "onboarding"]);
    }
}

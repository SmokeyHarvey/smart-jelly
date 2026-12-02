//! The token ledger -- what every model call actually cost, and what the
//! local ones saved.
//!
//! Two engines answer questions in this app: the cloud model
//! (`openai.rs`, see its `MODEL`) and the former on-device one (via
//! `deliberation.rs`). Both APIs already return exact token counts with
//! every response and both clients were throwing them away -- so "how
//! much are we paying?" had no honest answer. This module is that
//! answer: real counts recorded at the places responses arrive, priced
//! at the cloud model's own rates, with local usage priced the same way
//! to show what it *would* have cost -- which is the savings number the
//! whole local-first position earns.
//!
//! **Cached input is priced separately** (2026-09-11). The provider
//! reports how much of a prompt it served from its cached prefix, and
//! that portion bills far below full rate. Pricing it at full rate --
//! which this module did until then -- overstated spend and, worse, made
//! cache effectiveness invisible in the only figures anyone reads. Since
//! the static `*_INSTRUCTIONS` blocks are the whole reason a cached
//! prefix exists here, "is caching working?" is a question the ledger
//! now has to be able to answer.
//!
//! **Shape: an in-memory ledger, flushed where a `Storage` handle already
//! lives.** The recording call sites (`openai::generate_json`,
//! `deliberation::generate_with`, `reflex::ask`) are free functions
//! without database access, and threading a `Storage` through every one
//! of their callers is the 19-call-site churn this codebase has been
//! burned by before. Instead `record` is callable from anywhere, and
//! `flush` runs wherever storage exists anyway -- the jobs loop each
//! cycle, and the dashboard read itself. Crash loss is bounded to a few
//! seconds of counts nobody is billed by.

use std::collections::HashMap;
use std::sync::Mutex;

// Cloud rates now live beside the model in `openai::cloud_rates_usd_per_mtok`,
// keyed off `openai::MODEL`, so they can never drift from the shipped model
// again (they did: stuck at gpt-4o-mini's rates after the terra swap).

#[derive(Default, Clone, Copy)]
struct Counts {
    input: i64,
    /// Subset of `input` served from the provider's cached prefix.
    cached: i64,
    /// Subset of `input` written to the cache (premium-billed).
    written: i64,
    output: i64,
    calls: i64,
}

type Key = (String, &'static str, &'static str); // (day, engine, purpose)

fn ledger() -> &'static Mutex<HashMap<Key, Counts>> {
    static CELL: std::sync::OnceLock<Mutex<HashMap<Key, Counts>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Records one model call. `engine` is `"cloud"` or `"local"`; `purpose`
/// names the pipeline stage (`"extraction"`, `"resolution"`, `"ask"`,
/// `"cleanup"`, `"reflex"`), because "where are the tokens going?" is as
/// much the question as "how many".
/// One-line visibility into prompt-cache effectiveness on a cloud call: how
/// many input tokens were served from the provider's cached prefix (our
/// static `*_INSTRUCTIONS`), which bill far below full rate and skip the
/// prefill (so they're faster too). A high cached % on the repeated task and
/// voice prompts is the win; a sudden drop flags a busted prefix. Applies
/// system-wide -- every reasoning call logs it.
pub fn log_cache(purpose: &str, model: &str, input: i64, cached: i64, output: i64) {
    let pct = if input > 0 { cached * 100 / input } else { 0 };
    println!("[cache] {purpose} ({model}): {input} in, {cached} cached ({pct}%), {output} out");
    #[cfg(test)]
    note_spend(model, input, cached, output);
}

/// What this test process has spent on chat calls, in millionths of a
/// dollar -- the benchmark harness's spending cap reads it. Priced from each
/// response's own model and token counts, every uncached input token at the
/// cache-WRITE rate: an upper bound, so a cap never lets a run overspend.
#[cfg(test)]
static SPEND_MICRO_USD: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
fn note_spend(model: &str, input: i64, cached: i64, output: i64) {
    let (rate_in, rate_out) = crate::openai::rates_for_model(model);
    let write = crate::openai::cache_write_rate_for_model(model).max(rate_in);
    let uncached = (input - cached).max(0) as f64;
    let usd = (uncached * write + cached.max(0) as f64 * rate_in * 0.1 + output.max(0) as f64 * rate_out) / 1e6;
    SPEND_MICRO_USD.fetch_add((usd * 1e6).round() as u64, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(test)]
pub fn spent_usd() -> f64 {
    SPEND_MICRO_USD.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1e6
}

/// `cached_tokens` is the portion of `input_tokens` the provider served
/// from cache -- a subset, never an addition. Pass 0 for any backend that
/// reports no cache information (every local engine).
pub fn record(engine: &'static str, purpose: &'static str, input_tokens: i64, cached_tokens: i64, output_tokens: i64) {
    let day = crate::storage::local_date_string_now();
    let mut map = ledger().lock().unwrap();
    let entry = map.entry((day, engine, purpose)).or_default();
    entry.input += input_tokens.max(0);
    // Clamped to `input`: a provider reporting more cached than prompt
    // tokens would otherwise drive the priced total negative.
    entry.cached += cached_tokens.clamp(0, input_tokens.max(0));
    // Only a prompt long enough to be cache-eligible writes anything; a
    // short one is plain input and never incurs the write premium.
    if input_tokens >= crate::openai::CACHE_MIN_PROMPT_TOKENS {
        entry.written += (input_tokens - cached_tokens).max(0);
    }
    entry.output += output_tokens.max(0);
    entry.calls += 1;
}

/// Whether reasoning is currently working, and why not if it is not.
///
/// Exists because failure here is silent. Reasoning is cloud-only now, so
/// an expired card, a revoked key or a dropped connection stops extraction,
/// mail triage and resolution dead -- and the only symptom is that Jelly
/// gradually stops noticing things. That happened twice in one day and was
/// mistaken both times for the app being broken.
///
/// Tracks CONSECUTIVE failures rather than a rate: one timeout is noise,
/// several in a row is an outage. Any success resets it, so a recovered
/// connection clears the warning without anyone restarting anything.
static CONSECUTIVE_FAILURES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

fn last_failure_cell() -> &'static Mutex<Option<String>> {
    static CELL: std::sync::OnceLock<Mutex<Option<String>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

/// How many failures in a row before the UI says anything. One is a blip;
/// three is worth interrupting someone over.
const FAILURE_STREAK_BEFORE_WARNING: u32 = 3;

/// Episodes of "Jelly can't think right now" since the last take -- one
/// each time a failure streak reaches the warning, however long it runs.
static TROUBLE_EPISODES: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// Hands the episodes counted so far to the caller, who records them.
pub fn take_trouble_episodes() -> i64 {
    TROUBLE_EPISODES.swap(0, std::sync::atomic::Ordering::Relaxed)
}

pub fn note_reasoning_failure(error: &str) {
    // A refusal the plans screen already explains is not trouble.
    if crate::backend::is_refusal(error) {
        return;
    }
    let streak = CONSECUTIVE_FAILURES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    if streak == FAILURE_STREAK_BEFORE_WARNING {
        TROUBLE_EPISODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // The banner shows plain words; the raw reply lives here only.
        println!("[usage] reasoning failing: {}", error.chars().take(200).collect::<String>());
    }
    *last_failure_cell().lock().unwrap() = Some(error.chars().take(200).collect());
}

pub fn note_reasoning_success() {
    CONSECUTIVE_FAILURES.store(0, std::sync::atomic::Ordering::Relaxed);
    *last_failure_cell().lock().unwrap() = None;
}

/// `None` when reasoning is fine; `Some(reason)` when it has failed
/// repeatedly and the reader should be told.
pub fn reasoning_trouble() -> Option<String> {
    if CONSECUTIVE_FAILURES.load(std::sync::atomic::Ordering::Relaxed) < FAILURE_STREAK_BEFORE_WARNING {
        return None;
    }
    let raw = last_failure_cell().lock().unwrap().clone()?;
    // Say what a person can act on, not what the API said.
    let lower = raw.to_lowercase();
    Some(if lower.contains("free credits are used up") {
        // The Free plan's grant does not renew.
        "the free credits are used up; Settings \u{203a} Account & plan has the plans".to_string()
    } else if lower.contains("plan_limit") || lower.contains("used this month") || lower.contains("your plan's allowance") {
        // The relay's plan meter, not a busy service: "busy for a moment"
        // would be wrong with the month used up.
        "this month\u{2019}s allowance is used up; Settings \u{203a} Account & plan shows what is left".to_string()
    } else if lower.contains("401") || lower.contains("invalid_api_key") {
        "the API key is not being accepted".to_string()
    } else if lower.contains("429") || lower.contains("quota") || lower.contains("billing") {
        // Whose account it is decides what is said:
        // on Smart Jelly's own account a person is never told about its
        // credit or its provider; on their own key they can act on it.
        if crate::backend::using_own_keys() {
            "your OpenAI key is out of credit or rate limited".to_string()
        } else {
            "it is busy for a moment; it will be back shortly".to_string()
        }
    } else if lower.contains("not signed in")
        || lower.contains("no openai key")
        || lower.contains("no reasoning backend")
    {
        // With no account, by choice, there is nothing to sign in to.
        if crate::own_ai::is_on() { "no AI is added yet; Settings \u{203a} How Jelly thinks has it".to_string() } else { "you\u{2019}re signed out".to_string() }
    } else if lower.contains("timeout") || lower.contains("timed out") || lower.contains("dns") || lower.contains("connect") {
        "the network is unreachable".to_string()
    } else {
        // Anything else is a provider's raw reply (status codes, model
        // names, bodies), which a person must never read. It is logged
        // when the streak starts.
        "it is having trouble for a moment; it will try again shortly".to_string()
    })
}

/// The most recent reasoning call's engine + model, so the UI can show
/// what actually just answered instead of what the toggle merely
/// *intends*. Distinct from the ledger above: this is one slot, not an
/// accumulator, overwritten on every call -- "what ran last," not "what
/// ran ever." Exists because "auto" mode can silently fall back from
/// cloud to local (no key, a dead request, a Keychain read failing) with
/// nothing in the UI showing the difference; this makes that visible
/// rather than discovered later from a token bill that never grew.
#[derive(Clone, serde::Serialize)]
pub struct LastBackend {
    pub engine: String,
    pub model: String,
    pub purpose: String,
    pub at_epoch_ms: i64,
}

fn last_backend_cell() -> &'static Mutex<Option<LastBackend>> {
    static CELL: std::sync::OnceLock<Mutex<Option<LastBackend>>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| Mutex::new(None))
}

/// Purposes that actually route through `is_available()` and can
/// genuinely fall back from cloud to local -- extraction, resolution,
/// dismissal/audit review, reply-settles, command extraction, the
/// briefing, and the verdict. `intent` (voice router), `hype`, `world`
/// (digest) and `eval` never check `is_available()` at all: they are
/// always local, by design, in every reasoning mode short of explicit
/// "cloud". Live 2026-09-07: without this filter, a HyPE/world-digest
/// call landing moments after a real cloud resolution overwrote the
/// indicator back to "Local", making auto mode look broken when task
/// reasoning was working exactly as configured -- exactly the false
/// signal this tracker exists to prevent, just aimed at the wrong calls.
const TRACKED_PURPOSES: &[&str] =
    &["extraction", "resolution", "review", "reply_settles", "addressed", "command", "briefing", "verdict"];

/// Called from the exact two places a reasoning call actually completes
/// (`openai::generate_inner`, `deliberation::generate_with`) -- the same
/// call sites `record` already sits at, so no new plumbing anywhere else
/// is needed to keep this current.
pub fn note_last_backend(engine: &str, model: &str, purpose: &str) {
    if !TRACKED_PURPOSES.contains(&purpose) {
        return;
    }
    let mut slot = last_backend_cell().lock().unwrap();
    *slot = Some(LastBackend {
        engine: engine.to_string(),
        model: model.to_string(),
        purpose: purpose.to_string(),
        at_epoch_ms: chrono::Utc::now().timestamp_millis(),
    });
}

/// `None` until the first reasoning call of this run completes.
pub fn last_backend() -> Option<LastBackend> {
    last_backend_cell().lock().unwrap().clone()
}

/// Moves everything recorded so far into the database. Cheap when the
/// ledger is empty (the common case for any given tick).
pub fn flush(storage: &crate::storage::Storage) {
    let drained: Vec<(Key, Counts)> = {
        let mut map = ledger().lock().unwrap();
        map.drain().collect()
    };
    for ((day, engine, purpose), c) in drained {
        storage.add_token_usage_full(&day, engine, purpose, c.input, c.cached, c.written, c.output, c.calls);
    }
}

#[derive(Clone, Copy, Default, serde::Serialize)]
pub struct UsageBucket {
    pub input_tokens: i64,
    /// Subset of `input_tokens` billed at the cached rate.
    pub cached_tokens: i64,
    /// Subset of `input_tokens` written to the prompt cache, billed at a
    /// premium from gpt-5.6 onward. Only a cache-eligible prompt writes.
    pub written_tokens: i64,
    pub output_tokens: i64,
    pub calls: i64,
}

#[derive(Clone, serde::Serialize)]
pub struct PurposeUsage {
    pub purpose: String,
    pub engine: String,
    pub input_tokens: i64,
    pub cached_tokens: i64,
    pub output_tokens: i64,
    pub calls: i64,
}

#[derive(Clone, serde::Serialize)]
pub struct UsageSummary {
    pub today_cloud: UsageBucket,
    pub today_local: UsageBucket,
    pub month_cloud: UsageBucket,
    pub month_local: UsageBucket,
    /// What the cloud calls actually cost, in USD.
    pub cloud_cost_today_usd: f64,
    pub cloud_cost_month_usd: f64,
    /// What the local calls *would* have cost at the same cloud rates --
    /// the number the local-first architecture is saving.
    pub saved_today_usd: f64,
    pub saved_month_usd: f64,
    /// Last 30 days by pipeline stage, biggest spender first.
    pub by_purpose_month: Vec<PurposeUsage>,
}

/// Cached input is a SUBSET of `input_tokens`, so the uncached remainder
/// is `input - cached` -- summing the two columns would double-count the
/// cached half at full rate, which is the exact error this fix removes.
fn price(bucket: &UsageBucket) -> f64 {
    price_at(bucket, crate::openai::MODEL)
}

/// Prices a bucket at the model that actually answered it.
///
/// Routing is per purpose now, so a day's spend is the sum of purposes
/// priced at their own model -- not everything at the flagship's rate.
/// Getting this wrong would report a saving that never happened, which is
/// exactly how the ledger misled once already.
/// What one purpose's bucket cost.
///
/// Almost every purpose is billed in tokens, but `transcribe` is billed
/// per SECOND of audio -- and this ledger stores those seconds in the
/// `input_tokens` column, because there is nowhere else to put them. Left
/// to the generic path they were priced as if they were flagship tokens,
/// which is simply a wrong number (found 2026-09-24). Priced here at the
/// transcription rate instead.
fn price_for(purpose: &str, b: &UsageBucket) -> f64 {
    if purpose == "transcribe" {
        // `input_tokens` holds seconds of audio for this purpose only.
        // Assumes TRANSCRIBE_MODEL, which every shipped path uses; the
        // comparison harness's full model costs twice this, and the
        // proxy's ledger -- which does carry the model -- is the one to
        // trust when they disagree.
        const PER_MINUTE: f64 = 0.003;
        return b.input_tokens.max(0) as f64 / 60.0 * PER_MINUTE;
    }
    price_at(b, crate::openai::model_for(purpose))
}

fn price_at(bucket: &UsageBucket, model: &str) -> f64 {
    let (input_rate, output_rate) = crate::openai::rates_for_model(model);
    let cached_rate = input_rate * 0.10;
    let cached = bucket.cached_tokens.clamp(0, bucket.input_tokens.max(0));
    let uncached = (bucket.input_tokens - cached).max(0);
    // Cache WRITES are billed on top from gpt-5.6, and they are counted
    // separately rather than blended into `uncached`: only a prompt that
    // was cache-eligible (>= CACHE_MIN_PROMPT_TOKENS) writes anything, so
    // classifying at record time is exact where a blended rate would just
    // be a second guess stacked on the first.
    let written = bucket.written_tokens.clamp(0, uncached);
    let plain = (uncached - written).max(0);
    let write_rate = crate::openai::cache_write_rate_for_model(model);
    (plain as f64 * input_rate
        + written as f64 * write_rate
        + cached as f64 * cached_rate
        + bucket.output_tokens as f64 * output_rate)
        / 1_000_000.0
}

/// The dashboard's read. Flushes first so "today" always includes the
/// call that just happened.
pub fn summarize(storage: &crate::storage::Storage) -> UsageSummary {
    flush(storage);
    let today = crate::storage::local_date_string_now();
    let month_start = crate::storage::local_date_string_days_ago(30);
    let rows = storage.token_usage_since(&month_start);

    let mut s = UsageSummary {
        today_cloud: UsageBucket::default(),
        today_local: UsageBucket::default(),
        month_cloud: UsageBucket::default(),
        month_local: UsageBucket::default(),
        cloud_cost_today_usd: 0.0,
        cloud_cost_month_usd: 0.0,
        saved_today_usd: 0.0,
        saved_month_usd: 0.0,
        by_purpose_month: Vec::new(),
    };
    let mut by_purpose: HashMap<(String, String), UsageBucket> = HashMap::new();
    let mut today_by_purpose: HashMap<(String, String), UsageBucket> = HashMap::new();
    for row in rows {
        let is_cloud = row.engine == "cloud";
        let month_bucket = if is_cloud { &mut s.month_cloud } else { &mut s.month_local };
        // `cached_tokens` has to be carried across with the rest.
        //
        // It was recorded into `token_usage` correctly and then dropped
        // here, on the way back out -- and because `summarize` flushes
        // first and then re-reads everything from the database, EVERY
        // bucket came back with zero cached tokens. `cost_usd` prices the
        // cached portion at a tenth of the input rate, so a zero meant
        // every figure on the Dashboard was billed at full rate and
        // overstated real spend whenever prompt caching was working.
        //
        // The compiler was saying so the whole time ("field `cached_tokens`
        // is never read"); the warning was about the one field, but the
        // consequence was every cost number in the app.
        month_bucket.input_tokens += row.input_tokens;
        month_bucket.cached_tokens += row.cached_tokens;
        month_bucket.output_tokens += row.output_tokens;
        month_bucket.calls += row.calls;
        if row.day == today {
            let day_bucket = if is_cloud { &mut s.today_cloud } else { &mut s.today_local };
            day_bucket.input_tokens += row.input_tokens;
            day_bucket.cached_tokens += row.cached_tokens;
            day_bucket.output_tokens += row.output_tokens;
            day_bucket.calls += row.calls;
        }
        let p = by_purpose.entry((row.purpose, row.engine)).or_default();
        p.input_tokens += row.input_tokens;
        p.cached_tokens += row.cached_tokens;
        p.output_tokens += row.output_tokens;
        p.calls += row.calls;
    }
    // Summed per purpose, each at its own model's rates. Pricing the
    // aggregate would charge nano work at flagship rates and hide the
    // whole point of routing.
    s.cloud_cost_today_usd = today_by_purpose
        .iter()
        .map(|((purpose, engine), b)| {
            if engine == "cloud" { price_for(purpose, b) } else { 0.0 }
        })
        .sum();
    s.cloud_cost_month_usd = by_purpose
        .iter()
        .map(|((purpose, engine), b)| {
            if engine == "cloud" { price_for(purpose, b) } else { 0.0 }
        })
        .sum();
    s.saved_today_usd = price(&s.today_local);
    s.saved_month_usd = price(&s.month_local);
    s.by_purpose_month = by_purpose
        .into_iter()
        .map(|((purpose, engine), b)| PurposeUsage {
            purpose,
            engine,
            input_tokens: b.input_tokens,
            cached_tokens: b.cached_tokens,
            output_tokens: b.output_tokens,
            calls: b.calls,
        })
        .collect();
    s.by_purpose_month
        .sort_by_key(|p| -(p.input_tokens + p.output_tokens));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The savings math is the product's honesty claim -- it must price
    /// local tokens at exactly the cloud's own rates, or the number is
    /// marketing rather than measurement.
    #[test]
    fn savings_are_priced_at_the_clouds_own_rates() {
        // cached_tokens: 0 -- this test pins the FULL-rate arithmetic, so
        // no discount may apply. The cached path has its own test above.
        let bucket = UsageBucket { input_tokens: 1_000_000, cached_tokens: 0, written_tokens: 0, output_tokens: 1_000_000, calls: 10 };
        // 1M in + 1M out priced at the SHIPPED model's own rates -- derived,
        // not hardcoded, so this never drifts from openai::MODEL again.
        let (in_rate, out_rate) = crate::openai::cloud_rates_usd_per_mtok();
        assert!((price(&bucket) - (in_rate + out_rate)).abs() < 1e-9);
        assert!(in_rate > 0.0 && out_rate > 0.0, "cloud rates must be non-zero");
        // Zero usage prices at zero, not NaN.
        assert_eq!(price(&UsageBucket::default()), 0.0);
    }

    /// Routing must follow measured evidence, and the ledger must price
    /// each purpose at the model that actually answered it.
    ///
    /// Two failure modes this pins. First, a purpose quietly falling
    /// through to the expensive default and nobody noticing the saving
    /// never arrived. Second -- worse -- a high-consequence purpose being
    /// routed cheap by someone editing the table without reading why the
    /// expensive ones are there.
    #[test]
    fn routing_sends_cheap_work_cheap_and_keeps_consequential_work_expensive() {
        use crate::openai::{model_for, MID_MODEL, MODEL, NANO_MODEL};

        // Measured perfect against terra, and the highest-volume purposes.
        for p in ["classify_mail", "needs_reply"] {
            assert_eq!(model_for(p), NANO_MODEL, "{p} measured 100% on the cheapest tier");
        }

        // Judgement, but nothing the reader is waiting on.
        for p in ["extraction", "world", "fact_attribution"] {
            assert_eq!(model_for(p), MID_MODEL, "{p} belongs in the middle tier");
        }

        // These decide whether something is finished, or are read as prose.
        // `is_broadcast` additionally measured WORSE on every cheap model.
        for p in ["resolution", "reply_settles", "mail_resolves", "ask", "is_broadcast"] {
            assert_eq!(
                model_for(p), MODEL,
                "{p} must stay on the flagship -- its failure is invisible until it has cost someone something"
            );
        }

        // And the ledger has to know what each tier costs, or a routing
        // change shows up as a saving that was never made.
        let (nano_in, _) = crate::openai::rates_for_model(NANO_MODEL);
        let (mid_in, _) = crate::openai::rates_for_model(MID_MODEL);
        let (flag_in, _) = crate::openai::rates_for_model(MODEL);
        // Equal since 2026-11-16: gpt-5-nano shuts down and the cheapest
        // tier is the middle one's model.
        assert!(nano_in <= mid_in, "nano must not price above mid");
        assert!(mid_in < flag_in, "mid must price below the flagship");
    }

    /// One failure is noise; a streak is an outage worth reporting.
    ///
    /// Reasoning is cloud-only, so when it stops the app does not error --
    /// extraction, mail triage and resolution simply stop happening, and
    /// the only symptom is Jelly gradually noticing less. That occurred
    /// twice in one day and was read both times as the app being broken.
    #[test]
    fn repeated_reasoning_failures_are_reported_and_recovery_clears_them() {
        note_reasoning_success(); // known starting state
        assert!(reasoning_trouble().is_none(), "a healthy backend says nothing");

        note_reasoning_failure("OpenAI returned HTTP 500: upstream");
        assert!(reasoning_trouble().is_none(), "a single failure is noise, not an outage");

        for _ in 0..3 {
            note_reasoning_failure("OpenAI returned HTTP 429: You exceeded your current quota");
        }
        let msg = reasoning_trouble().expect("a streak must be reported");
        assert!(
            !msg.to_lowercase().contains("openai account") && (msg.contains("busy") || msg.contains("your OpenAI key")),
            "on Smart Jelly's account the provider and its credit are never named; got {msg:?}"
        );

        // A raw provider reply never reaches the banner (2026-11-28).
        for _ in 0..3 {
            note_reasoning_failure("OpenAI returned HTTP 502 Bad Gateway: gpt-6-sol upstream body");
        }
        let msg = reasoning_trouble().expect("a streak must be reported");
        assert!(
            !msg.contains("OpenAI") && !msg.contains("502") && !msg.contains("gpt") && !msg.contains("body"),
            "no provider, status or body in the banner; got {msg:?}"
        );

        note_reasoning_success();
        assert!(reasoning_trouble().is_none(), "recovery must clear it without a restart");
    }

    /// A cache write costs more than plain input, and only a cacheable
    /// prompt writes at all.
    ///
    /// The ledger once understated a period's bill about 2.4x because it modelled the read
    /// discount and ignored the write premium that gpt-5.6 introduced.
    /// The account showed 0.53 cache reads per write, which is the shape
    /// of the problem: below 1.0, caching costs more than it saves, and
    /// the ledger was reporting none of that cost.
    ///
    /// The premium is per MODEL, not universal: the published table shows
    /// a dash for gpt-5.6-terra and $2.50 for gpt-6-sol. Charging every
    /// model the premium overstated Terra on every dashboard, and it is
    /// the term that decides whether Sol is cheaper than Terra for our
    /// input-heavy work -- so both halves are pinned here (2026-09-23).
    #[test]
    fn a_cache_write_is_priced_above_plain_input_and_only_when_eligible() {
        for m in ["gpt-6-sol", "gpt-6-luna", "gpt-6-astra", "gpt-5.6-terra", "gpt-5.6-luna"] {
            let input = crate::openai::rates_for_model(m).0;
            assert!(
                crate::openai::cache_write_rate_for_model(m) > input,
                "{m} charges to write; a premium under 1x is not modelled"
            );
        }
        for m in ["gpt-5-nano", "gpt-5.4-nano", "gpt-4o", "gpt-4o-mini"] {
            let input = crate::openai::rates_for_model(m).0;
            assert_eq!(
                crate::openai::cache_write_rate_for_model(m), input,
                "{m} charges nothing extra to write -- pricing it higher invents cost"
            );
        }

        // Written tokens cost more only on a model that charges for them.
        let bucket = |written| UsageBucket { input_tokens: 100_000, cached_tokens: 0, written_tokens: written, output_tokens: 0, calls: 1 };
        assert!(
            price_at(&bucket(100_000), "gpt-6-sol") > price_at(&bucket(0), "gpt-6-sol"),
            "on gpt-6-sol the same tokens must cost more when written to cache"
        );
        assert_eq!(
            price_at(&bucket(100_000), "gpt-5-nano"), price_at(&bucket(0), "gpt-5-nano"),
            "on gpt-5-nano a write is plain input"
        );

        // A short prompt is not cache-eligible, so it must record no write
        // and stay at the plain rate.
        let day = crate::storage::local_date_string_now();
        let storage = crate::storage::Storage::in_memory_for_tests();
        record("cloud", "needs_reply", 500, 0, 10);
        flush(&storage);
        let row = storage.token_usage_since(&day).into_iter().find(|r| r.purpose == "needs_reply");
        assert_eq!(
            row.map(|r| r.written_tokens), Some(0),
            "a sub-1024-token prompt cannot be cached, so it must not be charged as a write"
        );
    }

    /// Cached tokens must survive the round trip through the database.
    ///
    /// The pricing arithmetic was right and tested; what was wrong was
    /// that `summarize` rebuilt its buckets from `token_usage` rows and
    /// silently left `cached_tokens` at zero. Since it flushes and then
    /// re-reads everything, that applied to every number it produced --
    /// full-rate pricing on every figure the Dashboard shows, with the
    /// cache discount never once applied.
    ///
    /// Nothing failed and no figure looked absurd, which is exactly why
    /// it survived: the only symptom was costs that were too high by an
    /// amount nobody had a second source for. Asserted end-to-end through
    /// real storage rather than on the arithmetic, because the arithmetic
    /// was never the broken part.
    #[test]
    fn cached_tokens_survive_the_round_trip_through_storage() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let day = crate::storage::local_date_string_now();
        storage.add_token_usage_full(&day, "cloud", "classify_mail", 10_000, 8_000, 0, 1_000, 1);

        let rows = storage.token_usage_since(&day);
        let row = rows.iter().find(|r| r.purpose == "classify_mail").expect("the row should be there");
        assert_eq!(row.cached_tokens, 8_000, "storage must persist the cached portion");

        let summary = summarize(&storage);
        assert_eq!(
            summary.today_cloud.cached_tokens, 8_000,
            "the cached portion must survive rehydration -- at zero, every cost is priced at full rate"
        );
        // And the discount has to actually reach the money.
        let full_rate = price(&UsageBucket { input_tokens: 10_000, cached_tokens: 0, written_tokens: 0, output_tokens: 1_000, calls: 1 });
        assert!(
            summary.cloud_cost_today_usd < full_rate,
            "a bucket that is 80% cached must cost less than the same bucket at full rate: \
             got {} vs {full_rate}",
            summary.cloud_cost_today_usd
        );
    }

    /// Cached input is a SUBSET of input, not an addition. The bug this
    /// pins: pricing the full `prompt_tokens` at full rate, which is what
    /// the ledger did until 2026-09-11 -- it overstated spend and made
    /// cache effectiveness invisible in the only numbers anyone reads.
    #[test]
    fn cached_input_is_discounted_and_never_double_counted() {
        let (in_rate, out_rate) = crate::openai::cloud_rates_usd_per_mtok();
        let cached_rate = crate::openai::cached_rate_usd_per_mtok();
        assert!(cached_rate < in_rate, "a cached token must cost less than a fresh one");

        // 1M input of which 800k was cached, plus 100k output.
        let bucket = UsageBucket {
            input_tokens: 1_000_000,
            cached_tokens: 800_000,
            written_tokens: 0,
            output_tokens: 100_000,
            calls: 1,
        };
        let expected = (200_000.0 * in_rate + 800_000.0 * cached_rate + 100_000.0 * out_rate) / 1_000_000.0;
        assert!((price(&bucket) - expected).abs() < 1e-9);

        // The same bucket priced the OLD way -- every input token at full
        // rate -- must come out strictly more expensive, or the fix did
        // nothing.
        let old_way = (1_000_000.0 * in_rate + 100_000.0 * out_rate) / 1_000_000.0;
        assert!(price(&bucket) < old_way, "the whole point is that cached tokens bill lower");

        // Fully cached input still costs something, and never goes negative.
        let all_cached = UsageBucket { input_tokens: 500, cached_tokens: 500, written_tokens: 0, output_tokens: 0, calls: 1 };
        assert!(price(&all_cached) > 0.0);

        // A provider reporting more cached than prompt tokens must not
        // drive the total below zero.
        let impossible = UsageBucket { input_tokens: 100, cached_tokens: 9_999, written_tokens: 0, output_tokens: 0, calls: 1 };
        assert!(price(&impossible) >= 0.0, "nonsense input must never produce negative spend");
    }

    /// record + flush round-trip is exercised in storage's own tests;
    /// here: recording is additive and never counts a call twice.
    #[test]
    fn recording_accumulates_within_a_day() {
        record("local", "test-purpose", 100, 0, 20);
        record("local", "test-purpose", 50, 0, 10);
        let map = ledger().lock().unwrap();
        let day = crate::storage::local_date_string_now();
        let c = map.get(&(day, "local", "test-purpose")).expect("recorded");
        assert!(c.input >= 150 && c.output >= 30 && c.calls >= 2);
    }
}

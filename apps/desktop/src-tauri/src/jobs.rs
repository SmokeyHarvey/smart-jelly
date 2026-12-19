//! Durable job queue. The one way pipeline stages
//! talk to each other: a producer writes a row in `jobs`, this worker
//! claims it, runs the handler for its `kind`, and marks it done or
//! re-queues it with backoff. Replaces the previous pattern of spawning an
//! unbounded thread per session close / per embed, which had no retry, no
//! visibility, and died with the process.
//!
//! Handlers must be idempotent: a job can run twice (a crash between
//! finishing and marking done, or a retry after a partial failure), so
//! every write they do is an upsert or a dedup-checked insert.

use crate::embeddings;
use crate::storage::{Job, Storage};
use crate::tasks;
use crate::vector_store::VectorStore;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tauri::{AppHandle, Manager};

pub const KIND_EMBED_EVENT: &str = "embed_event";
pub const KIND_EXTRACT_SESSION: &str = "extract_session";
/// Phase 4 Stage 3: the episodic summary written when a session ends.
/// Retired: summarising moved off the session-close path onto a delayed
/// consolidation pass (`tasks::consolidate_old_sessions`). The constant
/// stays only so `KNOWN_JOB_KINDS` still recognises rows queued by an
/// older build and discards them cleanly instead of failing five times.
pub const KIND_SUMMARISE_SESSION: &str = "summarise_session";
pub const KIND_STRUCTURE_EVENT: &str = "structure_event";
pub const KIND_RESOLVE_TASKS: &str = "resolve_tasks";
pub const KIND_EXTRACT_CONVERSATION: &str = "extract_conversation";
/// HyPE (RAG order #5): regenerate a conversation's question entry
/// points after its content changed. Enqueued behind extraction, which
/// is already debounced, so churny conversations don't regenerate per
/// message.
pub const KIND_HYPE_CONVERSATION: &str = "hype_conversation";
/// Intelligence Layer 1: digest a conversation into world-model entity
/// updates. Same debounced trigger as HyPE.
pub const KIND_WORLD_DIGEST: &str = "world_digest";
pub const KIND_CLASSIFY_DISMISSAL: &str = "classify_dismissal";
pub const KIND_AUDIT_RESOLUTION: &str = "audit_resolution";
/// Mail triage (v9): classifies a batch of newly-captured mailbox
/// messages (already split one-per-email by the same conversation
/// parsing chat apps use) into noise-or-category. One job per capture
/// tick, not one per email -- see `mail::enqueue_mail_classification`'s
/// doc comment.
pub const KIND_CLASSIFY_MAIL: &str = "classify_mail";
/// Mail's resolution watcher: does a newly-arrived email settle a
/// previously-surfaced item?
///
/// Queued as of 2026-09-13. It used to run **inline in the capture
/// path**, once per newly-captured mail row, and each call scans every
/// open mail item and may then make a cloud model call
/// (`classify_mail_resolves`). Opening Gmail with thirty new emails
/// therefore meant thirty scans and up to thirty sequential model calls
/// executing synchronously inside capture, holding the storage mutex --
/// which froze the whole app, most visibly when opening Mail Digest,
/// though that view was only the bystander.
///
/// Task resolution has always been a job for exactly this reason. This
/// is the same pattern applied to the half that was left behind.
pub const KIND_RESOLVE_MAIL: &str = "resolve_mail";
/// The notes for a call, written as soon as it ends. One job per note; it waits
/// for a cloud transcript still on
/// its way, and does nothing if the reader wrote the notes first.
pub const KIND_SUMMARISE_MEETING: &str = "summarise_meeting";
/// Cross-app resolution, stage D: the person-scoped twin of
/// `KIND_RESOLVE_TASKS` -- checks every open task a person has, in any
/// app/thread, against their own recent activity anywhere, instead of
/// one thread's own history. Gated on `resolution::cross_app_resolution_enabled`
/// (on by default -- see that function's doc comment for why stage E's
/// review gate makes this safe to default on). See
/// `resolution::resolve_person_now`'s doc comment for the judgment
/// itself.
pub const KIND_RESOLVE_TASKS_FOR_PERSON: &str = "resolve_tasks_for_person";
/// Folds closed sessions into episodes -- see `episodes.rs`. Periodic
/// rather than triggered by a session closing: an episode usually spans
/// several sessions, so the useful unit of work is "whatever has settled
/// since last time", not "this one session".
pub const KIND_BUILD_EPISODES: &str = "build_episodes";
/// Rewrites the reader's profile one-pager -- see `profile.rs`.
pub const KIND_REFRESH_PROFILE: &str = "refresh_profile";
/// Reads episodes and meetings into the world model, generalises tastes,
/// and prunes stale statuses -- see `reconcile.rs`.
pub const KIND_RECONCILE_WORLD: &str = "reconcile_world";
/// Learns how the reader does things from their own record -- see
/// `procedural.rs`.
pub const KIND_LEARN_PROCEDURES: &str = "learn_procedures";
/// Measures the reader's days and reasons out the portrait -- see
/// `portrait.rs`.
pub const KIND_REFRESH_PORTRAIT: &str = "refresh_portrait";

/// Every kind this build knows how to run.
///
/// A job whose kind is not here belongs to a feature that no longer
/// exists. It cannot succeed however many times it is retried, so it is
/// discarded at startup rather than burning five attempts and then sitting
/// in the sidebar as a permanent warning.
///
/// Real case: `backfill_passages` outlived the passage work when that was
/// removed. It failed five times, gave up, and showed the reader "1 job
/// gave up" for days -- about a feature that no longer existed. A warning
/// that cannot be acted on teaches people to ignore the warnings that can.
pub const KNOWN_JOB_KINDS: &[&str] = &[
    crate::situation::KIND,
    KIND_EMBED_EVENT,
    KIND_EXTRACT_SESSION,
    KIND_SUMMARISE_SESSION,
    KIND_STRUCTURE_EVENT,
    KIND_RESOLVE_TASKS,
    KIND_EXTRACT_CONVERSATION,
    KIND_HYPE_CONVERSATION,
    KIND_WORLD_DIGEST,
    KIND_CLASSIFY_DISMISSAL,
    KIND_AUDIT_RESOLUTION,
    KIND_CLASSIFY_MAIL,
    KIND_RESOLVE_MAIL,
    KIND_SUMMARISE_MEETING,
    KIND_RESOLVE_TASKS_FOR_PERSON,
    // Missing until 2026-10-16: run_job handles all five, but the startup
    // sweep deleted any still queued ("discarded 5 job(s) for features this
    // build no longer has" at every launch), so episodes, the profile, the
    // world, learned routines and the portrait lost their pending work.
    KIND_BUILD_EPISODES,
    KIND_REFRESH_PROFILE,
    KIND_RECONCILE_WORLD,
    KIND_LEARN_PROCEDURES,
    KIND_REFRESH_PORTRAIT,
    crate::loop_settle::KIND,
];

/// What the queue runs first.
///
/// The column existed and almost nothing set it, so "the reader is
/// waiting for this" and "backfill six hundred thousand embeddings"
/// competed by row id. New mail could sit behind the whole backlog --
/// about two hours at the worst observed queue depth -- while the reader
/// stared at a Mail Digest that had already captured the message.
///
/// Three bands, by who is waiting:
///
/// * `URGENT` -- the reader is looking at the result right now.
/// * `DERIVED` -- work that turns a capture into something usable soon.
/// * `BULK` -- indexing and enrichment. Correct whenever it lands.
pub const PRIORITY_URGENT: i64 = 2;
pub const PRIORITY_DERIVED: i64 = 1;
pub const PRIORITY_BULK: i64 = 0;

const POLL_INTERVAL: Duration = Duration::from_millis(1000);
/// Embed jobs claimed and written together. Embedding is per-item work,
/// but the vector write is per-*batch* work, and that write is what used
/// to dominate (see `VectorStore::add_new`).
const EMBED_BATCH: usize = 32;
/// How long embedding jobs wait before being looked at again while
/// nothing can make a vector. A new key releases them at once.
const EMBED_HOLD_MS: i64 = 10 * 60_000;
/// Vectors appended between compactions -- every append is its own small
/// file in LanceDB, so this bounds fragmentation.
const COMPACT_EVERY_N_VECTORS: usize = 250;
/// Data files above which the table is compacted at startup. A store
/// written by a build that appended per event carries thousands of them
/// (live 2026-08-26: 1,846 files / 152MB for ~1,800 vectors, pushing
/// appends from 90ms to 4s), and the every-N-appends counter alone would
/// take days of normal use to work that off.
const MAX_FRAGMENTS_BEFORE_COMPACTION: usize = 64;
const MAX_ATTEMPTS: i64 = 5;
/// A parked job waits this long before `revive_failed` gives it another
/// run -- long enough for a network drop or a model outage to pass.
const REVIVE_AFTER_MS: i64 = 60 * 60_000;
/// And gets at most this many more runs before it stays parked.
pub const MAX_REVIVALS: i64 = 3;

/// Runs on the five-minute tick: parked jobs get another run by
/// themselves instead of waiting for someone to press retry. See
/// `Storage::revive_failed_jobs`.
pub fn revive_failed(app: &AppHandle) {
    let now = now_ms();
    let revived = app.state::<Storage>().revive_failed_jobs(now, now - REVIVE_AFTER_MS, MAX_REVIVALS);
    if revived > 0 {
        println!("[jobs] revived {revived} parked job(s) for another run");
    }
}
/// A job left `running` longer than this is assumed orphaned by a crash
/// and re-queued at startup.
const STALE_RUNNING_MS: i64 = 10 * 60_000;

/// Exponential backoff: 5s, 20s, 45s, 80s... capped at 10 minutes.
pub fn backoff_ms(attempts: i64) -> i64 {
    let a = attempts.max(1);
    (5_000 * a * a).min(10 * 60_000)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock before UNIX epoch")
        .as_millis() as i64
}

pub struct JobWorker {
    running: Arc<AtomicBool>,
}

impl JobWorker {
    pub fn start(app: AppHandle) -> Self {
        let running = Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        std::thread::spawn(move || worker_loop(app, flag));
        Self { running }
    }

    /// Not called anywhere yet (the worker lives as long as the app);
    /// kept so a future "pause pipeline" control has a real handle.
    #[allow(dead_code)]
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

fn worker_loop(app: AppHandle, running: Arc<AtomicBool>) {
    let storage = app.state::<Storage>();
    let requeued = storage.requeue_stale_jobs(now_ms() - STALE_RUNNING_MS);
    if requeued > 0 {
        println!("[jobs] re-queued {requeued} job(s) left running by a previous run");
    }
    let orphaned = storage.discard_unknown_jobs(KNOWN_JOB_KINDS);
    if orphaned > 0 {
        println!("[jobs] discarded {orphaned} job(s) for features this build no longer has");
    }
    println!("[jobs] worker started");
    // Embedding-text migration: vectors embedded before v2 carry bare
    // content, no app/window header (see embeddings::embeddable_event_text
    // for why headers matter). Re-enqueue every event once; the embed
    // jobs upsert, so old vectors are replaced, not doubled. The version
    // marker makes this run exactly once per data directory.
    if storage.get_string_setting("hype_backfill_done", "no") != "yes" {
        // Deliberately DO NOT backfill old conversations. HyPE only adds
        // hypothetical-question retrieval entry points ON TOP of the base
        // embeddings, which are indexed separately (KIND_EMBED_EVENT, Apple
        // on-device) -- so old chats stay searchable without it. Running HyPE
        // across the whole history is a burst of local-model calls that
        // spikes CPU/RAM/heat on install or update ("hype & world running on
        // local fries the hardware", live 2026-09-07). Only NEW conversation
        // activity gets HyPE, enqueued as it happens (see the embed handler).
        // No backlog to race through == no heat spike, by construction.
        println!("[jobs] HyPE backfill skipped by design -- only new activity is indexed");
        storage.set_string_setting("hype_backfill_done", "yes");
    }
    // v2: the first backfill ran before the relevance gate, so it
    // learned strangers from channels the reader isn't in (~90% noise,
    // live 2026-09-06). Wipe and re-digest under the gate -- only
    // relevant conversations survive now.
    // DESTRUCTIVE, and therefore opt-in ONLY. This wipes every task and
    // world entity -- correct for a dev machine whose data was
    // contaminated (2026-09-06), catastrophic for anyone else who builds
    // this branch. A global version flag alone would fire on every fresh
    // install; requiring an explicit env var means it can never run
    // unless someone deliberately asks for it. The user's own machine
    // already completed it (clean_slate_version="1"), so it will not
    // re-run there regardless.
    let clean_slate_requested = std::env::var("JELLYSYNC_CLEAN_SLATE").as_deref() == Ok("1");
    if clean_slate_requested && storage.get_string_setting("clean_slate_version", "0") != "1" {
        println!("[jobs] CLEAN SLATE (opt-in via JELLYSYNC_CLEAN_SLATE): wiping tasks + world, re-extracting");
        storage.clear_all_tasks_and_reset_extraction();
        storage.clear_world_entities();
        let conversations = storage.list_conversations(500);
        for (i, c) in conversations.iter().enumerate() {
            storage.enqueue_job(
                KIND_EXTRACT_CONVERSATION,
                &serde_json::json!({ "conversation_id": c.id }),
                Some(now_ms() + (i as i64) * 8_000),
            );
        }
        storage.set_string_setting("clean_slate_version", "1");
        storage.set_string_setting("world_backfill_version", "3");
    }
    if storage.get_string_setting("world_backfill_version", "1") != "3" {
        // Same reasoning as the HyPE backfill above: do NOT re-digest the
        // whole history. The World tab starts empty and fills in from new
        // activity forward, instead of replaying every old conversation
        // through the local model on install/update (the heat spike). The old
        // world data was ~90% noise anyway, so a clean forward-only start is
        // an upgrade, not a loss. NOTE: no clear_world_entities() here -- a
        // machine that already built its world (dev, already at v3) keeps it;
        // a fresh install is empty already, so there is nothing to clear.
        println!("[jobs] world-model backfill skipped by design -- World fills from new activity");
        storage.set_string_setting("world_backfill_version", "3");
    }
    if storage.get_string_setting("world_backfill_done", "no") != "yes" {
        storage.set_string_setting("world_backfill_done", "yes");
    }
    if storage.get_string_setting("embedding_text_version", "1") != "2" {
        let ids = storage.all_event_ids();
        println!("[jobs] embedding-text v2 migration: re-enqueueing {} event embedding(s)", ids.len());
        for id in &ids {
            storage.enqueue_job(KIND_EMBED_EVENT, &serde_json::json!({ "event_id": id }), None);
        }
        storage.set_string_setting("embedding_text_version", "2");
    }
    {
        let vectors = app.state::<VectorStore>();
        let fragments = vectors.fragment_count();
        if fragments > MAX_FRAGMENTS_BEFORE_COMPACTION {
            println!("[jobs] vector store is {fragments} files -- compacting before serving jobs");
            let started = std::time::Instant::now();
            crate::rt::block_on(vectors.optimize());
            println!("[jobs] startup compaction took {:?}, now {} file(s)", started.elapsed(), vectors.fragment_count());
        }
    }
    // Loops handed to agents in earlier days settle soon after launch
    // (Ready for your OK held work long finished).
    crate::loop_settle::enqueue(&storage, 90_000);
    let mut vectors_since_compaction = 0usize;
    let mut embeds_held = false;
    let mut ticks: u64 = 0;
    while running.load(Ordering::SeqCst) {
        // Persist whatever the token ledger has accumulated -- this loop
        // already owns a Storage handle and ticks constantly, which makes
        // it the natural flush point (see usage.rs's doc comment for why
        // recording and persisting are split at all).
        crate::usage::flush(&storage);
        crate::egress::flush(&storage);
        crate::answers::flush(&storage);

        // Re-sweep jobs wedged in `running`, not just at startup.
        //
        // Real stall, live 2026-09-11: an `audit_resolution` job sat
        // `running` for 11+ minutes with 40 world digests queued behind
        // it. The worker claims ONE job at a time, so a single wedged
        // job halts the entire pipeline -- nothing extracts, nothing
        // resolves, nothing digests. The sweep that recovers this
        // existed but only ran before the loop started, so the only
        // cure was restarting the app, and a machine left running just
        // stayed stalled (with the local model still grinding on the
        // request that hung, which is what made it a heat problem too).
        //
        // Every 60 ticks, so the cost is one indexed UPDATE a minute.
        ticks = ticks.wrapping_add(1);
        if ticks % 60 == 0 {
            let requeued = storage.requeue_stale_jobs(now_ms() - STALE_RUNNING_MS);
            if requeued > 0 {
                println!("[jobs] re-queued {requeued} job(s) wedged in running past {STALE_RUNNING_MS}ms");
            }
        }
        // Voice has priority over background thinking. While a
        // conversation is live, don't claim a new CPU-heavy model job --
        // the voice and the answer models need the cores now; the queue is
        // durable and waits a few seconds without harm (live 2026-09-06:
        // a background digest doubled speech generation time).
        if crate::voice_out::conversation_active() {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        }
        let Some(job) = storage.claim_next_job(now_ms()) else {
            std::thread::sleep(POLL_INTERVAL);
            continue;
        };
        // Embeddings are claimed and written as a batch -- one vector
        // write for up to `EMBED_BATCH` events instead of one per event.
        if job.kind == KIND_EMBED_EVENT {
            // Nothing here can make a vector (no account and no key): the
            // embedding jobs wait, untried, and run once something can.
            // Failing them asked again every minute for ever, and search
            // works on the words meanwhile.
            if !crate::openai::can_embed() {
                let held = storage.hold_jobs_of_kind(KIND_EMBED_EVENT, &[job.id], now_ms() + EMBED_HOLD_MS);
                if !embeds_held {
                    println!("[jobs] no way to embed yet -- {held} embedding job(s) wait");
                    embeds_held = true;
                }
                continue;
            }
            embeds_held = false;
            let mut batch = vec![job];
            batch.extend(storage.claim_more_jobs_of_kind(KIND_EMBED_EVENT, EMBED_BATCH - 1, now_ms()));
            let started = std::time::Instant::now();
            // A panic in one batch fails that batch, never the worker.
            let written = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_embed_batch(&app, &batch))) {
                Ok(n) => n,
                Err(p) => {
                    let why = panic_text(&p);
                    for j in &batch {
                        storage.fail_job(j.id, &format!("panicked: {why}"), None);
                    }
                    println!("[jobs] embed batch of {} panicked ({why}) -- those jobs given up, worker carries on", batch.len());
                    0
                }
            };
            vectors_since_compaction += written;
            println!("[jobs] embed batch: {} job(s), {written} vector(s) in {:?}", batch.len(), started.elapsed());
            if vectors_since_compaction >= COMPACT_EVERY_N_VECTORS {
                vectors_since_compaction = 0;
                let vectors = app.state::<VectorStore>();
                crate::rt::block_on(vectors.optimize());
            }
            continue;
        }
        let started = std::time::Instant::now();
        // A panic inside one job is that job's failure, never the
        // worker's death. Live 2026-10-16: a scrubber panic on one
        // captured line killed this thread on every launch, the job it
        // was holding was re-queued at the next start and killed it
        // again, and no background job (mail, meeting prep, indexing)
        // had completed for days with nothing in the UI to say so.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_job(&app, &job)))
            .unwrap_or_else(|p| Err(format!("panicked: {}", panic_text(&p))));
        match outcome {
            Ok(()) => {
                storage.complete_job(job.id);
                println!("[jobs] #{} {} done in {:?}", job.id, job.kind, started.elapsed());
            }
            Err(e) => {
                let attempts = job.attempts + 1;
                let retry_after = (attempts < MAX_ATTEMPTS).then(|| now_ms() + backoff_ms(attempts));
                storage.fail_job(job.id, &e, retry_after);
                println!(
                    "[jobs] #{} {} failed (attempt {attempts}/{MAX_ATTEMPTS}): {e}{}",
                    job.id,
                    job.kind,
                    if retry_after.is_some() { " -- will retry" } else { " -- giving up" }
                );
            }
        }
    }
    println!("[jobs] worker stopped");
}

/// Embeds every event in `batch` and writes their vectors in one append.
/// Each job is completed or failed individually, so one unreadable event
/// can't fail the rest. Returns how many vectors were written.
/// The message a panic carried, for the job's error and the log.
fn panic_text(p: &Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<String>().cloned().or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_else(|| "a panic".to_string())
}

fn run_embed_batch(app: &AppHandle, batch: &[Job]) -> usize {
    let storage = app.state::<Storage>();
    let mut texts: Vec<String> = Vec::with_capacity(batch.len());
    let mut ids: Vec<i64> = Vec::with_capacity(batch.len());
    let mut embedded_jobs: Vec<i64> = Vec::with_capacity(batch.len());
    for job in batch {
        let event_id = serde_json::from_str::<serde_json::Value>(&job.payload)
            .ok()
            .and_then(|p| p.get("event_id").and_then(|v| v.as_i64()));
        let Some(event_id) = event_id else {
            storage.fail_job(job.id, "missing event_id", None);
            continue;
        };
        match storage.get_events_by_ids(&[event_id]).into_iter().next() {
            // Purged before we got to it -- nothing to embed, not an error.
            None => storage.complete_job(job.id),
            Some(event) => {
                texts.push(embeddings::embeddable_event_text(
                    &event.app_name,
                    event.window_title.as_deref(),
                    &event.content,
                ));
                ids.push(event_id);
                embedded_jobs.push(job.id);
            }
        }
    }
    if !texts.is_empty() {
        // One request for the whole slice. The embeddings endpoint takes an
        // array, and for short inputs the per-request overhead dwarfs the
        // tokens -- so batching here is most of the speed, not a micro-
        // optimisation.
        match crate::openai::embed_batch(&texts) {
            Ok(vectors) => {
                let rows: Vec<(i64, Vec<f32>)> = ids.iter().copied().zip(vectors).collect();
                let vectors_store = app.state::<VectorStore>();
                // Marked embedded ONLY if the write actually landed. This
                // previously ignored the result: a schema mismatch rejected
                // every append while the events were flagged done, leaving
                // them permanently unsearchable with nothing reporting it.
                match crate::rt::block_on(vectors_store.upsert_many(&rows)) {
                    Ok(()) => storage.mark_embedded(&ids, now_ms()),
                    Err(e) => {
                        for id in &embedded_jobs {
                            storage.fail_job(*id, &format!("vector write failed: {e}"), Some(now_ms() + 60_000));
                        }
                        println!("[embed] {e}");
                        return 0;
                    }
                }
            }
            Err(e) => {
                // Fail the jobs rather than completing them: an event with
                // no vector must be retried, not silently left unsearchable.
                // Embedding is the one path where a quiet failure is
                // invisible until someone cannot find something.
                for id in &embedded_jobs {
                    storage.fail_job(*id, &format!("embedding failed: {}", e.0), Some(now_ms() + 60_000));
                }
                println!("[embed] batch of {} failed: {}", texts.len(), e.0);
                return 0;
            }
        }
    }
    let done = embedded_jobs.len();
    for id in embedded_jobs {
        storage.complete_job(id);
    }
    done
}

fn run_job(app: &AppHandle, job: &Job) -> Result<(), String> {
    let payload: serde_json::Value = serde_json::from_str(&job.payload).map_err(|e| format!("bad payload: {e}"))?;
    match job.kind.as_str() {
        // Normally handled in batch by `run_embed_batch`; this single-job
        // path stays correct for a re-queued straggler.
        KIND_EMBED_EVENT => {
            let event_id = payload.get("event_id").and_then(|v| v.as_i64()).ok_or("missing event_id")?;
            let storage = app.state::<Storage>();
            let Some(event) = storage.get_events_by_ids(&[event_id]).into_iter().next() else {
                // Purged before we got to it -- nothing to embed, not an error.
                return Ok(());
            };
            let text = embeddings::embeddable_event_text(
                &event.app_name,
                event.window_title.as_deref(),
                &event.content,
            );
            let vector = crate::openai::embed_batch(&[text])
                .map_err(|e| e.0)?
                .into_iter()
                .next()
                .ok_or("embedding returned no vector")?;
            let vectors = app.state::<VectorStore>();
            // Upsert, not add: the header-migration repair re-enqueues
            // events that already have a vector, and re-embedding must
            // replace it rather than double it.
            crate::rt::block_on(vectors.upsert_many(&[(event_id, vector)]))?;
            // Without this the event stays unmarked and lazy fill re-queues
            // it on every search, paying for the same vector forever.
            storage.mark_embedded(&[event_id], now_ms());
            Ok(())
        }
        KIND_EXTRACT_SESSION => {
            let session_id = payload.get("session_id").and_then(|v| v.as_str()).ok_or("missing session_id")?;
            let app_name = payload.get("app_name").and_then(|v| v.as_str()).ok_or("missing app_name")?;
            let started_at = payload.get("started_at").and_then(|v| v.as_i64()).ok_or("missing started_at")?;
            let ended_at = payload.get("ended_at").and_then(|v| v.as_i64()).ok_or("missing ended_at")?;
            tasks::extract_session_now(app, session_id, app_name, started_at, ended_at).map_err(|e| e.0)
        }
        KIND_STRUCTURE_EVENT => {
            let event_id = payload.get("event_id").and_then(|v| v.as_i64()).ok_or("missing event_id")?;
            let annotated: Vec<crate::conversations::ParsedMessage> = payload
                .get("messages")
                .cloned()
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();
            let thread_title = payload.get("thread_title").and_then(|v| v.as_str()).map(str::to_string);
            let thread_is_group = payload.get("thread_is_group").and_then(|v| v.as_bool());
            crate::conversations::structure_event_now(app, event_id, annotated, thread_title, thread_is_group)
        }
        KIND_RESOLVE_TASKS => {
            let conversation_id = payload.get("conversation_id").and_then(|v| v.as_str()).ok_or("missing conversation_id")?;
            crate::resolution::resolve_thread_now(app, conversation_id).map_err(|e| e.0)
        }
        crate::situation::KIND => crate::situation::run(app, &payload),
        KIND_RESOLVE_TASKS_FOR_PERSON => {
            let person_id = payload.get("person_id").and_then(|v| v.as_str()).ok_or("missing person_id")?;
            crate::resolution::resolve_person_now(app, person_id).map_err(|e| e.0)
        }
        KIND_EXTRACT_CONVERSATION => {
            let conversation_id = payload.get("conversation_id").and_then(|v| v.as_str()).ok_or("missing conversation_id")?;
            let result = tasks::extract_conversation_now(app, conversation_id).map(|_| ()).map_err(|e| e.0);
            if result.is_ok() {
                // The conversation just changed enough to extract from --
                // its question entry points are stale too. Delayed a
                // minute so a burst of extractions doesn't stack model
                // work; the handler is delete-then-add idempotent.
                //
                // `enqueue_job_debounced`, not `enqueue_job`: the delay
                // alone never coalesced anything, it only moved each
                // duplicate further into the future. Measured from the
                // real ledger 2026-09-11, 236 extractions had produced
                // 752 world digests -- see that method's doc comment.
                let storage = app.state::<Storage>();
                storage.enqueue_job_debounced(
                    KIND_HYPE_CONVERSATION,
                    &serde_json::json!({ "conversation_id": conversation_id }),
                    Some(now_ms() + 60_000),
                );
                storage.enqueue_job_debounced(
                    KIND_WORLD_DIGEST,
                    &serde_json::json!({ "conversation_id": conversation_id }),
                    Some(now_ms() + 120_000),
                );
            }
            result
        }
        KIND_WORLD_DIGEST => {
            let conversation_id = payload.get("conversation_id").and_then(|v| v.as_str()).ok_or("missing conversation_id")?;
            let storage = app.state::<Storage>();
            let Some((app_name, title, digest)) = storage.conversation_digest(conversation_id, 30) else {
                return Ok(());
            };
            // Such a chat already kept is no one chat either (conversations.rs).
            if title.trim().eq_ignore_ascii_case(app_name.trim()) {
                return Ok(());
            }
            // The world model must not fill with strangers. A channel the
            // reader isn't addressed in taught the world view ~90%
            // irrelevant entities (live 2026-09-06) -- so digest only
            // conversations that pass the SAME relevance gate extraction
            // uses. A group with no message for the reader is skipped.
            let msgs = storage.get_conversation_messages(conversation_id);
            let identities = storage.get_self_identities();
            if !crate::relevance::thread_has_anything_for_me_in(
                &msgs,
                &app_name,
                &title,
                storage.thread_is_group(&app_name, &title),
                &identities,
            ) {
                return Ok(());
            }
            // The day the newest message was sent: what "my birthday is
            // tomorrow" is resolved against.
            let latest = storage
                .conversation_latest_ts(conversation_id)
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|d| d.with_timezone(&chrono::Local).date_naive());
            let source = crate::storage::FactSource { conversation_id, app_name: &app_name, excerpt: &digest, origin: "thread" };
            digest_into_world(&storage, &digest, latest, &source)?;
            Ok(())
        }
        KIND_HYPE_CONVERSATION => {
            let conversation_id = payload.get("conversation_id").and_then(|v| v.as_str()).ok_or("missing conversation_id")?;
            let storage = app.state::<Storage>();
            let Some((app_name, title, digest)) = storage.conversation_digest(conversation_id, 30) else {
                return Ok(()); // no messages -- nothing to index
            };
            // Same relevance gate world-digest uses: don't spend a local
            // LLM call HyPE-indexing a channel the reader isn't addressed
            // in. Irrelevant conversations are the majority, so this is
            // most of the steady-state heat/battery cost the RAG features
            // added (reviewer flagged it live 2026-09-06) -- and it stops
            // indexing strangers' chatter as retrieval entry points.
            let msgs = storage.get_conversation_messages(conversation_id);
            let identities = storage.get_self_identities();
            if !crate::relevance::thread_has_anything_for_me_in(
                &msgs,
                &app_name,
                &title,
                storage.thread_is_group(&app_name, &title),
                &identities,
            ) {
                return Ok(());
            }
            let questions = crate::deliberation::hype_questions(&digest).map_err(|e| e.0)?;
            if questions.is_empty() {
                return Ok(());
            }
            // Same space as the events index. These used to go through the
            // on-device 512-wide encoder while queries came from the cloud
            // model, so nothing could ever match.
            let vecs = crate::openai::embed_batch(&questions).map_err(|e| e.0)?;
            let rows: Vec<(String, Vec<f32>)> =
                questions.iter().cloned().zip(vecs).collect();
            let vectors = app.state::<VectorStore>();
            crate::rt::block_on(vectors.replace_questions("conv", conversation_id, &rows))?;
            println!("[jobs] hype: {} question(s) indexed for conversation", rows.len());
            Ok(())
        }
        KIND_RECONCILE_WORLD => {
            let n = crate::reconcile::run_now(app)?;
            if n > 0 {
                println!("[world] reconciled {n} source(s)");
            }
            Ok(())
        }
        KIND_REFRESH_PROFILE => {
            crate::profile::refresh_now(app).map(|_| ())
        }
        KIND_LEARN_PROCEDURES => crate::procedural::learn_now(app).map(|_| {
            // What was learned reaches the library's files.
            crate::library::refresh_soon(app);
        }),
        crate::loop_settle::KIND => crate::loop_settle::run(app),
        KIND_REFRESH_PORTRAIT => crate::portrait::reason_now(app).map(|_| ()),
        KIND_BUILD_EPISODES => {
            let n = crate::episodes::build_now(app)?;
            if n > 0 {
                println!("[episodes] wrote {n} episode(s)");
            }
            Ok(())
        }
        KIND_CLASSIFY_DISMISSAL => {
            let task_id = payload.get("task_id").and_then(|v| v.as_str()).ok_or("missing task_id")?;
            tasks::classify_dismissal_now(app, task_id).map_err(|e| e.0)
        }
        KIND_AUDIT_RESOLUTION => {
            let task_id = payload.get("task_id").and_then(|v| v.as_str()).ok_or("missing task_id")?;
            crate::resolution::audit_resolution_now(app, task_id).map_err(|e| e.0)
        }
        KIND_CLASSIFY_MAIL => crate::mail::classify_mail_now(app, &payload).map_err(|e| e.0),
        KIND_RESOLVE_MAIL => crate::resolution::resolve_mail_now(app, &payload),
        KIND_SUMMARISE_MEETING => crate::commands::summarise_meeting_job(app, &payload),
        other => Err(format!("unknown job kind {other}")),
    }
}


/// Teaches the world model from one piece of text: the entities in it
/// (people, projects, organisations) with their status and relation to the
/// reader, what is no longer true, and remembered dates. Shared by a
/// conversation's digest, text the reader imported and a document read
/// from the reader's own Supermemory (2026-11-07). Returns how many
/// entities were revised.
pub fn digest_into_world(
    storage: &Storage,
    digest: &str,
    latest: Option<chrono::NaiveDate>,
    source: &crate::storage::FactSource,
) -> Result<usize, String> {
    // Show the model its current understanding of the names in
    // play, so it revises rather than re-invents.
    let words: Vec<String> = digest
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
            // Stage 3: the relation goes in the KNOWN block too.
            // The prompt's rule about keeping a previously-set
            // relation was unfollowable until this line existed --
            // see `WorldEntity::relation`'s own doc comment.
            match &e.relation {
                Some(rel) => format!("- {} ({}): {} [{}] [relation to user: {}]", e.name, e.kind, e.summary, status, rel),
                None => format!("- {} ({}): {} [{}]", e.name, e.kind, e.summary, status),
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let known = if known.is_empty() { "(none yet)".to_string() } else { known };
    let (updates, retired, dates) = crate::deliberation::digest_world_dated(&known, digest, latest).map_err(|e| e.0)?;
    let count = updates.len();
    crate::reconcile::apply_retirements(storage, &retired, now_ms());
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
            source,
        );
    }
    if count > 0 {
        println!("[jobs] world: {count} entit(y/ies) revised");
    }
    // After the entities, so a person first met in this very text
    // already exists to hold the date.
    for d in dates {
        let value = crate::remembered_dates::format_value(d.month, d.day);
        if storage.record_remembered_date(&d.person, &d.kind, &value, &d.quote, source) {
            println!("[jobs] dates: {} {} {}", d.person, d.kind, value);
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No real person's name may appear inside a shipped prompt.
    ///
    /// Two harms otherwise:
    ///  1. Every user's app sends those names to THEIR API provider on
    ///     every call, and anyone can read them out of the binary.
    ///  2. A real name in an example contaminates the judgement: the
    ///     model treats it as a literal entity rather than a placeholder,
    ///     and a user who shares that name is exposed to that failure.
    ///
    /// Placeholder names (Alex, Jordan, Kevin, Dana, Taylor, Morgan...)
    /// are the convention these prompts already used elsewhere; this
    /// keeps it from drifting back.
    #[test]
    fn no_real_names_in_shipped_prompts() {
        // Names that must never appear in a prompt. Listing them here is
        // safe -- a test never ships and is never sent to a provider,
        // unlike a prompt constant.
        const REAL_IDENTITIES: &[&str] = &[
            "Nishant", "Adil", "Kamran", "Paresh", "Sharad", "Esha", "Swara", "Chinchole",
            "Northfield", "Green Bowl",
        ];
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&src_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            // Only the prompt constants themselves are in scope. Doc
            // comments explaining which real bug a rule came from are
            // fine and genuinely useful -- they are never transmitted.
            // Test fixtures are also exempt: an eval case drawn from a
            // real thread is the point of the eval set.
            let mut in_prompt = false;
            let mut in_tests = false;
            for (i, line) in text.lines().enumerate() {
                if line.contains("mod tests") {
                    in_tests = true;
                }
                if in_tests {
                    continue;
                }
                if line.contains("_INSTRUCTIONS: &str") {
                    in_prompt = true;
                }
                if in_prompt {
                    for name in REAL_IDENTITIES {
                        if line.contains(name) {
                            offenders.push(format!(
                                "{}:{} -- {name} in a shipped prompt",
                                path.file_name().unwrap().to_string_lossy(),
                                i + 1
                            ));
                        }
                    }
                    // A raw-string or escaped-continuation prompt ends at
                    // an unescaped `";` / `"#;` at end of line.
                    let t = line.trim_end();
                    if (t.ends_with("\";") && !t.ends_with("\\\";")) || t.ends_with("\"#;")
                        || (t.ends_with("\");") && !t.ends_with("\\\");")) || t.ends_with("\"#);") {
                        in_prompt = false;
                    }
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "real identities must never be baked into a prompt that is shipped and transmitted:\n{}",
            offenders.join("\n")
        );
    }

    /// Enforced: the only host this crate may talk to is
    /// localhost. Scans every string literal containing `http` in `src/`
    /// (comments are skipped -- doc links are fine).
    #[test]
    fn no_non_localhost_urls_in_source() {
        let src_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut offenders = Vec::new();
        for entry in std::fs::read_dir(&src_dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let mut in_tests = false;
            for (i, line) in text.lines().enumerate() {
                // Test fixtures may legitimately contain example URLs;
                // by convention `mod tests` is the tail of every file.
                if line.contains("mod tests") {
                    in_tests = true;
                }
                if in_tests {
                    continue;
                }
                // Strip trailing `// comments` without eating the `//` in
                // `http://`; skip this test's own literals.
                let code = line.replace("://", ":__").split("//").next().unwrap_or("").replace(":__", "://");
                if !(code.contains("http://") || code.contains("https://")) {
                    continue;
                }
                if code.contains("127.0.0.1") || code.contains("localhost") {
                    continue;
                }
                // NOTE: the Kokoro model-weight download used to be
                // allowed here. It was removed on 2026-09-16 and must not
                // come back; the module itself went on 2026-09-21. The
                // app has no ONNX runtime, so the 337 MB it fetched sat
                // unused on disk. With no allowlist entry, any attempt to
                // fetch it again is blocked by the guard rather than
                // quietly succeeding.
                //
                // Our own inference proxy, added 2026-09-21. It is now
                // the normal destination for every model call: it holds
                // the provider keys so a reader does not need one, and
                // the app reaches it with a session token from signing in.
                //
                // Allowed as an exact host prefix rather than a bare
                // "workers.dev" match. That domain is shared by every
                // Cloudflare Worker anyone has ever deployed, so a wildcard
                // here would sanction the whole platform instead of the two
                // Workers we actually run.
                //
                // The wss:// form is the same host: the voice agent is a
                // WebSocket, and `backend::agent_ws_url` rewrites the scheme
                // rather than holding a second literal that could drift.
                // Deepgram itself is never named here -- the app reaches
                // it only through the proxy, which holds the key.
                if code.contains("https://jellysync-proxy.jellysync.workers.dev")
                    || code.contains("https://jellysync-proxy-staging.jellysync.workers.dev")
                    || (code.contains("wss://") && code.contains("replacen"))
                {
                    continue;
                }
                // The one sanctioned cloud destination: OpenAI reasoning.
                // It is opt-in (Auto/Cloud mode) and Keychain-key-gated, so
                // no data leaves the machine unless the user turns it on and
                // supplies a key. Pinned to the exact chat-completions path.
                if code.contains("https://api.openai.com/v1/chat/completions") {
                    continue;
                }
                // GitHub, for an agent's coding job (coding.rs, 2026-10-29):
                // never fetched by the app. One literal reads "owner/repo" out
                // of the project's own git remote; one checks a page is
                // GitHub's before macOS opens it; the last is GitHub's "open
                // a pull request" page, opened in the person's browser after
                // they pressed Push. The push itself is git's own.
                if path.file_name().and_then(|n| n.to_str()) == Some("coding.rs") && (code.contains("strip_prefix(\"https://github.com/\")") || code.contains("url.starts_with(\"https://github.com/\")") || code.contains("format!(\"https://github.com/{r}/compare/{range}?expand=1\")") || code.contains("const OPENABLE: [&str; 4] = [")) {
                    continue;
                }
                // The catalogue on Connected apps (connectors.rs HOSTED):
                // each service's own hosted
                // connector, reached only after the person presses Connect or
                // Set up on it and signs in on that service's page. Named one
                // by one, in that file only.
                const HOSTED_CONNECTORS: [&str; 13] = [
                    "\"https://mcp.notion.com/mcp\"",
                    "\"https://mcp.linear.app/mcp\"",
                    "\"https://mcp.atlassian.com/v2/mcp\"",
                    "\"https://mcp.sentry.dev/mcp\"",
                    "\"https://mcp.supabase.com/mcp\"",
                    "\"https://mcp.cloudflare.com/mcp\"",
                    "\"https://mcp.stripe.com\"",
                    "\"https://mcp.intercom.com/mcp\"",
                    "\"https://mcp.canva.com/mcp\"",
                    "\"https://connect.clueso.io/mcp\"",
                    "\"https://api.githubcopilot.com/mcp/\"",
                    "\"https://mcp.asana.com/v2/mcp\"",
                    "\"https://mcp.hubspot.com\"",
                ];
                if path.file_name().and_then(|n| n.to_str()) == Some("connectors.rs") && code.trim_start().starts_with("Hosted { id: \"") && code.matches("https://").count() == 1 && HOSTED_CONNECTORS.iter().any(|u| code.contains(u)) {
                    continue;
                }
                // Cloud coding services (cloud_coding.rs),
                // each started only after the person connected
                // it themselves and chose it in Connect apps › Coding, with
                // their own token or key from the Keychain:
                // GitHub's API for Copilot's coding agent, a token check and
                // the repository list; GitHub's device sign-in pair; Cursor's
                // cloud agents API. The last two are never fetched: a
                // pull request address built from a repository name, and
                // the "https://" used to find addresses in a tool's output.
                if path.file_name().and_then(|n| n.to_str()) == Some("cloud_coding.rs")
                    && (code.contains("const GITHUB_API: &str = \"https://api.github.com\";")
                        || code.contains("const GITHUB_DEVICE_CODE: &str = \"https://github.com/login/device/code\";")
                        || code.contains("const GITHUB_DEVICE_TOKEN: &str = \"https://github.com/login/oauth/access_token\";")
                        || code.contains("const CURSOR_API: &str = \"https://api.cursor.com\";")
                        || code.contains("const GITHUB_WEB: &str = \"https://github.com/\";")
                        || code.contains("const HTTPS: &str = \"https://\";"))
                {
                    continue;
                }
                // The phone on the home Wi-Fi with no server (phone_lan.rs):
                // the pairing link and the page's own address on this Mac's
                // local network, which has no certificates. Nothing is
                // fetched by it.
                if path.file_name().and_then(|n| n.to_str()) == Some("phone_lan.rs") && code.contains("const HTTP: &str = \"http://\";") {
                    continue;
                }
                // The agents' browser with no account (local_browser.rs):
                // a bare host the agent opens is read as https, as a
                // browser's address bar does. Nothing is fetched by it.
                if path.file_name().and_then(|n| n.to_str()) == Some("local_browser.rs") && code.contains("const HTTPS: &str = \"https://\";") {
                    continue;
                }
                // A connector the person adds by a bare host (connectors.rs
                // `reached_by`) is read as https; nothing is fetched by it
                // (owner, 2026-12-12: "provide every app connection which
                // has automation/mcp/api option open").
                if path.file_name().and_then(|n| n.to_str()) == Some("connectors.rs") && code.contains("const HTTPS: &str = \"https://\";") {
                    continue;
                }
                // The yes card's Open button (actions.rs `first_link`): the
                // link a connected app gives back for what it made, read
                // from its answer. Nothing is fetched by it (owner,
                // 2026-12-12: "go with A").
                if path.file_name().and_then(|n| n.to_str()) == Some("actions.rs") && code.contains("const HTTPS: &str = \"https://\";") {
                    continue;
                }
                // Claude Code's official install command (coding_setup.rs):
                // text shown for the person to copy
                // into Terminal when the tool isn't installed. The app never
                // fetches it or runs it.
                if path.file_name().and_then(|n| n.to_str()) == Some("coding_setup.rs") && code.contains("\"curl -fsSL https://claude.ai/install.sh | bash\"") {
                    continue;
                }
                // The same for Gemini's and Grok's own apps (Antigravity
                // CLI, Grok Build), from their makers' install guides
                // (owner, 2026-12-03: plans people can connect). Shown to
                // copy, never fetched or run by the app.
                if path.file_name().and_then(|n| n.to_str()) == Some("coding_setup.rs")
                    && (code.contains("\"curl -fsSL https://antigravity.google/cli/install.sh | bash\"") || code.contains("\"curl -fsSL https://x.ai/cli/install.sh | bash\""))
                {
                    continue;
                }
                // Speech to text. The ONLY destination that receives audio
                // rather than text, and the only one that can carry other
                // people's voices off this machine.
                //
                // Added deliberately on 2026-09-18: Apple's on-device
                // recogniser cannot transcribe code-switched Hinglish at
                // all -- measured, not assumed -- and no amount of tuning
                // moves it, because it forces whatever it hears into the
                // single language it was given.
                //
                // Gated the same way as reasoning (opt-in, Keychain key)
                // and additionally OFF by default with its own setting,
                // because consenting to cloud reasoning over your own text
                // is not the same as consenting to send a room full of
                // other people's voices.
                if code.contains("https://api.openai.com/v1/audio/transcriptions") {
                    continue;
                }
                // The Batch API, same destination and same gate: work that
                // would otherwise go to chat/completions synchronously, sent
                // instead as a batch with a completion window. Three paths
                // rather than one because the exchange is upload, create,
                // then collect -- each pinned exactly, so a typo or a new
                // endpoint still trips this guard.
                if code.contains("https://api.openai.com/v1/files")
                    || code.contains("https://api.openai.com/v1/batches")
                {
                    continue;
                }
                // Embeddings, same destination and same key gate. Separate
                // entry rather than a prefix match on the host, so a new
                // OpenAI endpoint still has to be added here deliberately.
                if code.contains("https://api.openai.com/v1/embeddings") {
                    continue;
                }
                // Pictures with no account (local_images.rs, owner
                // 2026-12-11: "The open app should not lack with anything";
                // 2026-12-12: "any ai key"): only with the person's own key
                // for pictures (OpenAI, Google or xAI), sent only what is to
                // be drawn, and each service's list of models to tell a
                // pasted key's service. Pinned per address, in that file.
                if path.file_name().and_then(|n| n.to_str()) == Some("local_images.rs")
                    && [
                        "const OPENAI_IMAGES_URL: &str = \"https://api.openai.com/v1/images/generations\";",
                        "const OPENAI_MODELS_URL: &str = \"https://api.openai.com/v1/models\";",
                        "const GOOGLE_API: &str = \"https://generativelanguage.googleapis.com/v1beta/\";",
                        "const XAI_IMAGES_URL: &str = \"https://api.x.ai/v1/images/generations\";",
                        "const XAI_IMAGE_MODELS_URL: &str = \"https://api.x.ai/v1/image-generation-models\";",
                    ]
                    .iter()
                    .any(|a| code.contains(a))
                {
                    continue;
                }
                // The Responses API, added 2026-09-30 for one thing: the
                // hosted web_search tool behind the meeting helper's live
                // answers, when a question needs current facts. Same
                // destination and same gate as the rest (the proxy when
                // signed in; this direct path only for a developer key).
                if code.contains("https://api.openai.com/v1/responses") {
                    continue;
                }
                // The agents' browser (agent_browser.rs, 2026-10-14): the sign-in
                // pages Connect apps opens in a visible Chrome window for the
                // person to type into, the scheme check on an address the person
                // gave, and Google's own list of the accounts signed in to that
                // browser. These are pages a browser opens on this Mac for the
                // person; nothing of the user's data is sent to them by Smart
                // Jelly. Pinned per address, and only in that file.
                if path.file_name().and_then(|n| n.to_str()) == Some("agent_browser.rs")
                    && [
                        "\"https://accounts.google.com/\"",
                        "\"https://www.linkedin.com/login\"",
                        "\"https://x.com/login\"",
                        "\"https://github.com/login\"",
                        "\"https://www.reddit.com/login\"",
                        "\"https://www.instagram.com/accounts/login/\"",
                        "\"https://accounts.google.com/ListAccounts?gpsia=1&source=ChromiumBrowser&json=standard\"",
                        // 2026-10-15: the account chooser when that list is empty,
                        // and the pages that mean another account is signed in.
                        "\"https://accounts.google.com/AccountChooser?hl=en\"",
                        "starts_with(\"https://myaccount.google.com\")",
                        // A host-only cookie set again by its own address (the
                        // cookie's host, from the browser itself; nothing is sent).
                        "format!(\"https://{d}{path}\")",
                        "starts_with(\"https://\")",
                        "\"A site address starts with https://\"",
                    ]
                    .iter()
                    .any(|u| code.contains(u))
                {
                    continue;
                }
                // The company's own site, for signing in (signin.rs, added
                // 2026-10-01). Production sign-in starts at smartjelly.ai,
                // which forwards `/auth/*` to the relay above, so Google's
                // account chooser and the address bar show the company's
                // domain instead of workers.dev. It carries no user data:
                // only the sign-in round trip. Matched with its closing
                // quote, so "https://smartjelly.ai.example.com" still trips.
                if code.contains("\"https://smartjelly.ai\"") {
                    continue;
                }
                // NLI model weights (mDeBERTa, MIT) -- a software asset
                // carrying no user data. Pinned to the exact repo revision
                // path on the HuggingFace CDN.
                if code.contains("https://huggingface.co/MoritzLaurer/mDeBERTa-v3-base-mnli-xnli/resolve/main/") {
                    continue;
                }
                // Studio (2026-10-07): the address of a post read off X or
                // LinkedIn, rebuilt so the reader can open it in their own
                // browser. Jelly never fetches these; posts are read only
                // from the page the reader has open. Pinned to the exact
                // shapes, each with its opening `format!("`.
                if code.contains("format!(\"https://x.com/{h}/status/{}\"")
                    || code.contains("format!(\"https://www.linkedin.com/{}/posts/\"")
                    || code.contains("format!(\"https://www.linkedin.com/{}/recent-activity/all/\"")
                {
                    continue;
                }
                // The Google apps connector (2026-10-08): the reader's own
                // Google account, reached straight from this Mac with their
                // consent -- never through Smart Jelly's servers. Only in the
                // two connector files, and only Google's sign-in and API
                // hosts (plus the Gmail address a synced email is filed
                // under, which is never fetched).
                let file = path.file_name().unwrap().to_string_lossy();
                // A meeting written down in pieces with the reader's OWN
                // Deepgram key (meeting_batch.rs, 2026-10-14): their key,
                // their account. Everyone else goes through the relay.
                if file == "meeting_batch.rs" && code.contains("\"https://api.deepgram.com/v1/listen\"") {
                    continue;
                }
                // Calendly (calendly.rs, 2026-10-17): its token and API
                // addresses, reached from this Mac with the reader's own
                // consent; the Worker only passes the browser back.
                if file == "calendly.rs" && ["https://auth.calendly.com/oauth/", "https://api.calendly.com\"", "https://api.calendly.com/scheduled_events/E1", "https://meet.google.com/abc-defg-hij"].iter().any(|h| code.contains(h)) {
                    continue;
                }
                // Supermemory (supermemory.rs, 2026-11-07): the person's own
                // Supermemory, reached from this computer with their consent
                // on Supermemory's own page; only its sign-in, API and MCP
                // hosts. Allowed again by the owner, 2026-12-03.
                if file == "supermemory.rs"
                    && ["\"https://api.supermemory.ai/api/auth/oauth2\"", "\"https://api.supermemory.ai\"", "\"https://mcp.supermemory.ai/mcp\"", "\"https://www.notion.so/x\""].iter().any(|h| code.contains(h))
                {
                    continue;
                }
                // The phone app's address as the server names it (phone.rs):
                // only the check that it is an https one.
                // Nothing is fetched from it.
                if file == "phone.rs" && code.contains("Some(o) if o.starts_with(\"https://\")") {
                    continue;
                }
                // A meeting's brief (meeting_brief.rs, 2026-10-16): call
                // links recognised in text, and the likely company site
                // named to the research model. Nothing is fetched.
                if file == "meeting_brief.rs"
                    && (code.contains("w.starts_with(\"https://meet.google.com/\")") || code.contains("Their company's website is most likely https://{d}"))
                {
                    continue;
                }
                // The open app's one voice key (voice_key.rs, owner
                // 2026-12-12: "a general voice model key where user can add
                // any key of his choice for voice"): straight to the service
                // the person chose, with their key. Only those services' API hosts.
                if file == "voice_key.rs"
                    && code.trim_start().starts_with("const ")
                    && ["\"https://api.deepgram.com/v1/", "\"https://api.openai.com/v1/", "\"https://api.elevenlabs.io/v1/", "\"https://api.fish.audio/"].iter().any(|h| code.contains(h))
                {
                    continue;
                }
                // A deck's pictures with no account (deck.rs, owner
                // 2026-12-13: "they should be able to do all the things they
                // can do with main app"): put in the person's own Google
                // Drive, fetched by Slides from Drive's link while the deck
                // is built, then deleted. Pinned per address, in that file.
                if file == "deck.rs"
                    && ["const DRIVE_FETCH: &str = \"https://drive.google.com/uc?export=download&id=\";", "const DRIVE_UPLOAD: &str = \"https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart&fields=id\";"].iter().any(|a| code.contains(a))
                {
                    continue;
                }
                // Photos for an article and Look's real pictures with no
                // account (screen_look.rs, same owner words): Openverse's
                // search of openly licensed pictures, which needs no key;
                // only the search words are sent. Pinned, in that file.
                if file == "screen_look.rs" && code.contains("const OPENVERSE_SEARCH: &str = \"https://api.openverse.org/v1/images/\";") {
                    continue;
                }
                if matches!(file.as_ref(), "google_auth.rs" | "google_sync.rs" | "actions.rs" | "deck.rs")
                    && [
                        "https://accounts.google.com/o/oauth2/v2/auth",
                        "https://oauth2.googleapis.com/token",
                        "https://oauth2.googleapis.com/revoke",
                        "https://www.googleapis.com/auth/",
                        "https://www.googleapis.com/calendar/v3/",
                        "https://www.googleapis.com/drive/v3/",
                        "https://people.googleapis.com/v1/",
                        "https://gmail.googleapis.com/gmail/v1/",
                        "https://mail.google.com/mail/u/0/#all/",
                        "https://mail.google.com/mail/u/?authuser=",
                        // The actions the reader confirms (actions.rs), and
                        // the links back to what they made.
                        "https://slides.googleapis.com/v1/presentations",
                        "https://docs.googleapis.com/v1/documents",
                        "https://docs.google.com/presentation/d/",
                        "https://docs.google.com/document/d/",
                        "https://sheets.googleapis.com/v4/spreadsheets",
                        "https://docs.google.com/spreadsheets/d/",
                        "https://mail.google.com/mail/u/0/#",
                        // An email with files goes through Gmail's upload
                        // endpoint; without Google connected, an unasked
                        // draft opens in Gmail's compose window instead.
                        "https://gmail.googleapis.com/upload/gmail/v1/users/me/",
                        "https://mail.google.com/mail/?view=cm",
                    ]
                    .iter()
                    .any(|h| code.contains(h))
                {
                    continue;
                }
                offenders.push(format!("{}:{}: {}", path.file_name().unwrap().to_string_lossy(), i + 1, line.trim()));
            }
        }
        assert!(offenders.is_empty(), "non-localhost URL literals found:\n{}", offenders.join("\n"));
    }

    #[test]
    fn queue_claims_in_order_retries_with_backoff_and_reports_stats() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        let a = storage.enqueue_job("embed_event", &serde_json::json!({"event_id": 1}), None);
        let b = storage.enqueue_job("embed_event", &serde_json::json!({"event_id": 2}), None);
        let later = storage.enqueue_job("extract_session", &serde_json::json!({}), Some(now_ms() + 60_000));
        assert!(a < b && b < later);

        let first = storage.claim_next_job(now_ms()).expect("a runnable job");
        assert_eq!(first.id, a);
        assert_eq!(first.status, "running");
        // Claimed job isn't handed out twice; the future one isn't runnable yet.
        let second = storage.claim_next_job(now_ms()).expect("second job");
        assert_eq!(second.id, b);
        assert!(storage.claim_next_job(now_ms()).is_none());

        storage.complete_job(first.id);
        storage.fail_job(second.id, "ollama down", Some(now_ms() - 1));
        let retried = storage.claim_next_job(now_ms()).expect("retried job is runnable again");
        assert_eq!(retried.id, b);
        assert_eq!(retried.attempts, 1);
        assert_eq!(retried.last_error.as_deref(), Some("ollama down"));
        storage.fail_job(retried.id, "gave up", None);

        // Crash recovery: a job stuck `running` gets re-queued.
        let third = storage.claim_next_job(now_ms() + 60_001).expect("future job now due");
        assert_eq!(third.id, later);
        assert_eq!(storage.requeue_stale_jobs(now_ms() + 70_000), 1);
        assert_eq!(storage.claim_next_job(now_ms() + 60_001).map(|j| j.id), Some(later));

        let stats = storage.job_stats();
        let find = |kind: &str, status: &str| stats.iter().find(|s| s.kind == kind && s.status == status).map(|s| s.count);
        assert_eq!(find("embed_event", "done"), Some(1));
        assert_eq!(find("embed_event", "failed"), Some(1));
        assert_eq!(find("extract_session", "running"), Some(1));
    }

    /// Embedding with nothing to embed with is not a failure: the jobs
    /// wait with no attempt counted and run once released.
    #[test]
    fn held_embedding_jobs_wait_untried_and_run_when_released() {
        let storage = crate::storage::Storage::in_memory_for_tests();
        // Each job is due at `now` exactly: left to stamp itself, one could
        // land a millisecond after `now` and not be runnable yet.
        let now = now_ms();
        let a = storage.enqueue_job(KIND_EMBED_EVENT, &serde_json::json!({"event_id": 1}), Some(now));
        let b = storage.enqueue_job(KIND_EMBED_EVENT, &serde_json::json!({"event_id": 2}), Some(now));
        let other = storage.enqueue_job(KIND_EXTRACT_SESSION, &serde_json::json!({}), Some(now));
        let claimed = storage.claim_next_job(now).expect("the first embedding job");
        assert_eq!(claimed.id, a);
        assert_eq!(storage.hold_jobs_of_kind(KIND_EMBED_EVENT, &[claimed.id], now + EMBED_HOLD_MS), 2);
        // Only the other kind is runnable; nothing was failed or counted.
        assert_eq!(storage.claim_next_job(now).map(|j| j.id), Some(other));
        assert!(storage.claim_next_job(now).is_none());
        assert_eq!(storage.failed_job_count(), 0);
        // Released (a key was added): both run, as first attempts.
        storage.hold_jobs_of_kind(KIND_EMBED_EVENT, &[], now);
        let first = storage.claim_next_job(now).expect("released");
        assert_eq!((first.id, first.attempts, first.last_error), (a, 0, None));
        assert_eq!(storage.claim_more_jobs_of_kind(KIND_EMBED_EVENT, 8, now).iter().map(|j| j.id).collect::<Vec<_>>(), vec![b]);
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert_eq!(backoff_ms(1), 5_000);
        assert_eq!(backoff_ms(2), 20_000);
        assert_eq!(backoff_ms(3), 45_000);
        assert_eq!(backoff_ms(50), 600_000);
    }
}

#[cfg(test)]
mod known_kinds_tests {
    /// Every job kind this file declares is one the startup sweep keeps
    /// (2026-10-16: five were missing, and their queued work was deleted at
    /// every launch).
    #[test]
    fn every_declared_kind_survives_the_startup_sweep() {
        let src = include_str!("jobs.rs");
        let mut declared = Vec::new();
        for line in src.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("pub const KIND_") {
                if let Some(v) = rest.split('"').nth(1) {
                    declared.push(v.to_string());
                }
            }
        }
        assert!(declared.len() >= 18, "found {} kinds", declared.len());
        let missing: Vec<&String> = declared.iter().filter(|k| !super::KNOWN_JOB_KINDS.contains(&k.as_str())).collect();
        assert!(missing.is_empty(), "job kinds the startup sweep would delete: {missing:?}");
    }
}

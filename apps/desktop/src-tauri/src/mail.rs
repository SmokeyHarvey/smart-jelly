//! Mail triage (v9): turns captured mailbox messages -- already split
//! one-per-email by the same conversation-parsing pipeline every chat app
//! uses (`is_mailbox`) -- into a short list of things actually worth a
//! glance, everything else silently dropped. See `storage::MailItem`'s
//! doc comment for the lifecycle this feeds, and
//! `deliberation::classify_mail_batch` for the noise-filter prompt.
//!
//! All five categories now ship (widened from the original delivery/work-
//! only rollout once classification quality was proven against a live
//! probe -- `deliberation::tests::live_mail_classify_probe`). Security
//! ships last in the reasoning, not in the code: `SHIPPED_CATEGORIES` is a
//! flat list because a wrong verdict there is no cheaper to catch after
//! the fact than any other category once the prompt itself has been
//! validated -- what actually protects it is `Storage::
//! sweep_mail_item_retention` never auto-expiring it regardless.
//!
//! The resolution watcher and retention sweep
//! (`resolution::resolve_mail_items` / `sweep_mail_retention` below) are
//! wired into the live capture/periodic-job pipeline (`conversations.rs`,
//! `lib.rs`), not just tested storage methods sitting unused.

use crate::jobs;
use crate::storage::Storage;
use tauri::{AppHandle, Emitter, Manager};

/// Categories whose rows may carry a real date worth honouring: an event
/// happens at a time, and work can be a dated statutory obligation. The
/// rest ("delivery", "billing", "security") are governed by their own
/// retention windows.
const DATED_CATEGORIES: &[&str] = &["event", "work"];

/// Categories actually surfaced to storage. The prompt recognizes all
/// five; this stays a caller-side filter (not folded into the prompt)
/// so a future category can be held back the same way delivery/work
/// were, without touching `MAIL_CLASSIFY_INSTRUCTIONS`.
const SHIPPED_CATEGORIES: &[&str] = &["delivery", "work", "billing", "event", "security"];

/// Enqueues classification for a batch of newly-captured mailbox
/// messages from one capture tick. `messages` is `(sender, text,
/// ts_utc)` for exactly the messages `insert_message_full` reported as
/// genuinely new this tick -- never a full re-scan of the conversation,
/// which would re-classify (and, worse, re-surface) mail the reader
/// already triaged. One job per tick, not one per email -- see this
/// module's own doc comment.
pub fn enqueue_mail_classification(
    storage: &Storage,
    event_id: i64,
    app_name: &str,
    account_id: Option<&str>,
    site: Option<&str>,
    messages: &[(String, String, i64)],
) {
    if messages.is_empty() {
        return;
    }
    // Chunked and staggered, because nothing bounded this before.
    //
    // Mail is the heaviest purpose per call in the system (measured
    // 2026-09-12: 10-30x every other one, and the only one where OUTPUT
    // dominates). One capture of a mail list handed every message it saw
    // to a single model call, and an inbox can hold thousands of emails
    // -- a first sync is one unbounded burst.
    //
    // Being precise about what this does and does not do: chunking
    // bounds the size of any single prompt, and staggering bounds how
    // fast spend can accumulate, so a runaway is observable and
    // interruptible instead of already-charged. It does **not** make the
    // total materially smaller -- the same emails still cost roughly the
    // same to read. Actually reducing the total is the classifier
    // cascade, which is a later, measured change.
    let already_queued = storage.queued_job_count(jobs::KIND_CLASSIFY_MAIL).max(0);
    for (chunk_index, chunk) in messages.chunks(MAX_MAIL_ROWS_PER_CALL).enumerate() {
        let rows: Vec<serde_json::Value> = chunk
            .iter()
            .map(|(sender, text, ts)| serde_json::json!({ "sender": sender, "text": text, "ts_utc": ts }))
            .collect();
        let payload = serde_json::json!({ "event_id": event_id, "app_name": app_name, "account_id": account_id, "site": site, "messages": rows });
        // Same dedup guard as before, now per chunk -- a re-captured
        // mailbox must not re-enqueue work already waiting.
        if storage.has_queued_job(jobs::KIND_CLASSIFY_MAIL, &payload.to_string()) {
            continue;
        }
        // The newest batch is not made to queue behind the backfill.
        //
        // The stagger bounds how fast spend accumulates, which is right,
        // but it was applied by queue position: a single new email landed
        // with `already_queued * 20s` of deferral AND then sat behind
        // every job ahead of it -- about two hours against a real inbox
        // backlog. That punished exactly the mail most worth reading.
        //
        // So the first chunk of any capture -- the mail just observed --
        // runs immediately and at higher priority, and only the remaining
        // chunks, which are the bulk backfill, are staggered. Spend is
        // still bounded, because the bulk is still the bulk; what changed
        // is that recency now outranks position.
        let is_newest = chunk_index == 0;
        let slot = already_queued + chunk_index as i64;
        let delay = if is_newest { 0 } else { (slot * MAIL_BATCH_STAGGER_MS).min(MAX_MAIL_DEFER_MS) };
        let priority = if is_newest { jobs::PRIORITY_URGENT } else { jobs::PRIORITY_BULK };
        storage.enqueue_job_with_priority(
            jobs::KIND_CLASSIFY_MAIL,
            &payload,
            Some(jobs::now_ms() + delay),
            priority,
        );
    }
}

/// The line shown on a mail card, derived from the email itself.
///
/// Deliberately dumb: first sentence, capped, whitespace collapsed. This
/// is display truncation, not comprehension -- it makes no judgement
/// about what the mail means, which is exactly why it is safe to do
/// without a model. (The rule this respects: never hand-roll language
/// *understanding*; formatting is not understanding.)
///
/// A real email's first sentence is usually the point -- "Delivery
/// attempt unsuccessful.", "We couldn't process your payment of 1,499."
/// -- which is why this is good enough to replace a generated summary
/// for the common case.
pub fn display_summary(raw_excerpt: &str) -> String {
    let collapsed = raw_excerpt.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    // First sentence, if one ends early enough to be a useful line on
    // its own. A sentence break past the cap is no better than the cap.
    const MAX: usize = 140;
    let first_break = collapsed
        .char_indices()
        .find(|(i, c)| matches!(c, '.' | '!' | '?') && *i >= 20 && *i <= MAX)
        .map(|(i, _)| i + 1);
    let cut = first_break.unwrap_or_else(|| {
        if collapsed.chars().count() <= MAX {
            collapsed.len()
        } else {
            // Break on a word boundary rather than mid-word.
            collapsed
                .char_indices()
                .take_while(|(i, _)| *i <= MAX)
                .filter(|(_, c)| c.is_whitespace())
                .last()
                .map(|(i, _)| i)
                .unwrap_or(collapsed.len().min(MAX))
        }
    });
    let mut out = collapsed[..cut.min(collapsed.len())].trim().to_string();
    if out.len() < collapsed.len() && !out.ends_with(['.', '!', '?']) {
        out.push('…');
    }
    out
}

/// Emails per model call.
///
/// Bounds one prompt rather than the total: the instructions amortise
/// across the batch, so very small chunks waste input tokens, while a
/// 500-row chunk is an enormous prompt AND an enormous structured
/// response. 20 keeps a call in the same order of magnitude as the
/// batches measured live.
const MAX_MAIL_ROWS_PER_CALL: usize = 20;

/// Gap between queued mail batches. Turns a full-inbox backfill into a
/// drip that can be watched and stopped, instead of a single charge that
/// has already happened by the time anyone notices.
const MAIL_BATCH_STAGGER_MS: i64 = 20_000;

/// Ceiling on the stagger, so a very deep backlog still drains rather
/// than scheduling work a day out.
const MAX_MAIL_DEFER_MS: i64 = 60 * 60_000;

/// The `classify_mail` job handler. Idempotent by construction: a
/// re-run classifies the same batch again, and `Storage::insert_mail_item`'s
/// own cross-app/re-capture dedup guard (72h word-overlap check) absorbs
/// the duplicate insert either way.
pub fn classify_mail_now(app: &AppHandle, payload: &serde_json::Value) -> Result<(), crate::deliberation::DeliberationError> {
    let storage = app.state::<Storage>();
    let event_id = payload.get("event_id").and_then(|v| v.as_i64()).ok_or_else(|| crate::deliberation::DeliberationError("missing event_id".into()))?;
    let app_name = payload.get("app_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let account_id = payload.get("account_id").and_then(|v| v.as_str()).map(str::to_string);
    let site = payload.get("site").and_then(|v| v.as_str()).map(str::to_string);
    let messages: Vec<(String, String, i64)> = payload
        .get("messages")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    let sender = m.get("sender")?.as_str()?.to_string();
                    let text = m.get("text")?.as_str()?.to_string();
                    let ts = m.get("ts_utc")?.as_i64()?;
                    Some((sender, text, ts))
                })
                .collect()
        })
        .unwrap_or_default();
    if messages.is_empty() {
        return Ok(());
    }
    // Ignored senders are dropped BEFORE the model call, not after it.
    //
    // This used to be checked only on the response (see the backstop
    // further down), which meant "stop showing me these emails" stopped
    // the display and changed the cost by zero -- mail is the most
    // expensive purpose per call in the whole system, and an ignored
    // sender's was being paid for indefinitely. See
    // `Storage::drop_ignored_mail_senders`.
    //
    // `rows` is rebuilt from the FILTERED list, so `row_index` in the
    // response still indexes the same slice the model was shown. Getting
    // that wrong would silently attach one email's verdict to another
    // email's content, which is far worse than the cost it saves.
    let messages = storage.drop_ignored_mail_senders(messages);
    if messages.is_empty() {
        return Ok(());
    }
    // Second free filter: mail we have already judged noise.
    //
    // Matched on sender AND a SimHash of the body, so this skips the
    // four-hundredth near-identical shipping notice without skipping a
    // genuinely different email from the same sender -- see
    // `Storage::is_known_mail_noise`. Repeat promotional mail is the bulk
    // of a real inbox, and re-deciding it costs the most expensive
    // purpose in the system.
    let now = crate::jobs::now_ms();
    let before = messages.len();
    let messages: Vec<(String, String, i64)> = messages
        .into_iter()
        .filter(|(sender, text, _)| !storage.is_known_mail_noise(sender, text, now))
        .collect();
    if before != messages.len() {
        println!("[mail] {} of {before} row(s) already known noise -- not re-classified", before - messages.len());
    }
    if messages.is_empty() {
        return Ok(());
    }
    // SHADOW: predict before asking, compare after. Decides nothing.
    //
    // Tier 1 of the planned cascade, running with its output discarded.
    // Each email is embedded on-device (free -- Apple's encoder is
    // already in the binary) and a k-NN over previously-judged mail
    // predicts the verdict. The cloud model still decides everything; the
    // prediction is logged beside it so agreement can be measured per
    // category before anything is promoted.
    //
    // Nothing here can change what the user sees. That is the point: the
    // one failure this classifier could cause -- learning to call real
    // mail noise -- is invisible in use, so it has to be measured against
    // the model's own verdicts for a while before it is allowed an
    // opinion that counts.
    let embeddings: Vec<Vec<f32>> = messages
        .iter()
        .map(|(sender, text, _)| crate::embeddings::embed(&format!("{sender}\n{text}")))
        .collect();
    let predictions: Vec<Option<(Option<String>, f32)>> =
        embeddings.iter().map(|e| storage.predict_mail_label(e)).collect();

    let rows: Vec<(usize, String, String)> = messages.iter().enumerate().map(|(i, (s, t, _))| (i, s.clone(), t.clone())).collect();
    let raw = crate::deliberation::classify_mail_batch(&rows)?;
    let json: serde_json::Value = serde_json::from_str(raw.trim())
        .map_err(|e| crate::deliberation::DeliberationError(format!("mail classify: unparseable response: {e} -- {raw}")))?;
    let items = json.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default();

    // Remember what the classifier DIDN'T return, so the next
    // near-identical copy costs nothing.
    //
    // The prompt drops noise silently rather than labelling it, so a row
    // whose index is absent from `items` is one the model judged not
    // worth surfacing. That absence is the only thing cached -- a row it
    // DID return is a real item and is never written, which is what
    // makes it impossible to cache away a security or billing notice.
    //
    // Recorded before the insert loop, from the response alone, so an
    // insert failing (dedup, a bad date) cannot change what is
    // remembered about the judgement.
    let returned: std::collections::HashSet<usize> = items
        .iter()
        .filter_map(|i| i.get("row_index").and_then(|v| v.as_u64()).map(|v| v as usize))
        .collect();
    let mut remembered = 0;
    for (idx, (sender, text, _)) in messages.iter().enumerate() {
        if !returned.contains(&idx) {
            storage.remember_mail_noise(sender, text, now);
            remembered += 1;
        }
    }
    if remembered > 0 {
        println!("[mail] remembered {remembered} row(s) as noise -- near-identical repeats will skip the model");
    }

    // SHADOW, second half: record the verdict as a labelled example, and
    // score the prediction that was made before the call.
    //
    // Agreement is reported per direction rather than as one rate,
    // because the two mistakes are not equal. A shadow that would have
    // dropped mail the model kept is the dangerous kind -- invisible if
    // promoted -- and it is counted separately so it cannot be averaged
    // away by being tidy about promos.
    {
        let verdict_for = |idx: usize| -> Option<String> {
            items
                .iter()
                .find(|i| i.get("row_index").and_then(|v| v.as_u64()).map(|v| v as usize) == Some(idx))
                .and_then(|i| i.get("category").and_then(|v| v.as_str()))
                .map(str::to_string)
        };
        let (mut agreed, mut scored, mut would_have_dropped, mut would_have_kept) = (0, 0, 0, 0);
        for (idx, emb) in embeddings.iter().enumerate() {
            let truth = verdict_for(idx);
            storage.record_mail_example(emb, truth.as_deref(), now);
            if let Some((predicted, confidence)) = predictions.get(idx).cloned().flatten() {
                scored += 1;
                if predicted == truth {
                    agreed += 1;
                } else if predicted.is_none() {
                    would_have_dropped += 1; // the dangerous direction
                } else if truth.is_none() {
                    would_have_kept += 1;
                }
                println!(
                    "[mail/shadow] row {idx}: model={:?} knn={:?} ({:.0}% confident)",
                    truth.as_deref().unwrap_or("noise"),
                    predicted.as_deref().unwrap_or("noise"),
                    confidence * 100.0,
                );
            }
        }
        if scored > 0 {
            println!(
                "[mail/shadow] {agreed}/{scored} agreed | would have WRONGLY DROPPED {would_have_dropped} | \
                 wrongly kept {would_have_kept} | {} labelled examples so far",
                storage.mail_example_count(),
            );
        } else {
            println!(
                "[mail/shadow] not predicting yet -- {} labelled example(s), need {}",
                storage.mail_example_count(),
                60,
            );
        }
    }

    let mut inserted = 0;

    let mut scheduled = false;
    for item in items {
        let Some(row_index) = item.get("row_index").and_then(|v| v.as_u64()).map(|v| v as usize) else { continue };
        let Some((sender, raw_excerpt, ts)) = messages.get(row_index) else { continue };
        let Some(category) = item.get("category").and_then(|v| v.as_str()) else { continue };
        if !SHIPPED_CATEGORIES.contains(&category) {
            continue;
        }
        // Stage 6: "forget everything about X" -- a sender the reader
        // has explicitly told Jelly to stop surfacing never gets a new
        // item, no matter how the classifier scores this one.
        //
        // Kept as a backstop even though the batch is now pre-filtered
        // above, and not redundant: the reader can say "forget about X"
        // while this very batch is in flight, and this is the only check
        // that sees the list as it stands when the row is about to be
        // written. Cheap, since by here the expensive part is already
        // paid for.
        if storage.is_mail_sender_ignored(sender) {
            continue;
        }
        // The card's line, taken from the email rather than written by
        // the model.
        //
        // The model's one-line summary, falling back to the first
        // sentence when it doesn't return one.
        //
        // History worth keeping, because the round trip was instructive.
        // The summary is 44% of the response and output is 83% of this
        // purpose's cost, so it is the single largest line in the mail
        // bill; it was removed on 2026-09-12 for exactly that reason,
        // gated on the scorecard rather than assumed (three runs, 11/11,
        // MISSED at 0, output ~700 -> ~410 tokens).
        //
        // Restored 2026-09-13 on the reader's call, and the accounting
        // was the wrong frame. The summary IS the card -- everything else
        // on it is routing -- so cutting it saved ~37% of a call by
        // removing the only part a person actually reads. It is also
        // charged per SURFACED row, never for the noise the classifier
        // drops, so it scales with what the reader sees rather than with
        // the size of their inbox: cents a week, not the headline share.
        //
        // The fallback below is new and worth keeping either way: before
        // the removal there was none, so a response missing `summary`
        // produced a blank card.
        let derived = display_summary(raw_excerpt);
        let summary = item
            .get("summary")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&derived);
        if summary.is_empty() {
            continue;
        }
        // Taken from the row, not generated.
        //
        // The prompt used to ask for `resolve_watch_sender` and described
        // it as "usually the same sender". Measured 2026-09-12 against
        // the mail scorecard: it was the sender echoed back verbatim in
        // **7 of 7** items, ~16% of the response for a string already
        // in the request.
        //
        // Behaviour-identical rather than merely cheaper:
        // `resolve_mail_items_for_sender` matches on `watch_sender` OR
        // the item's own sender, so the same-sender case was already
        // covered by the fallback, and setting it here produces exactly
        // the value the model was returning.
        //
        // What is given up, honestly: a resolution arriving from a
        // DIFFERENT sender than the original (a shop's notice resolved
        // by its courier). The model never once proposed that, and the
        // scorecard would show it if a future prompt could -- but it is
        // a real capability and this is the line to revisit if
        // cross-sender mail resolution ever matters.
        let watch_sender = Some(sender.as_str());
        let watch_topic = item.get("resolve_watch_topic").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty());
        // Deterministic in Rust, never the model's own date arithmetic --
        // same rule `Task::deadline_ts` already follows. A phrase that
        // doesn't parse leaves `event_ts` `None`, which
        // `sweep_mail_item_retention` treats as "never auto-expire" rather
        // than guessing at a window.
        // Parsed for any category, not just "event": a work row can carry a
        // statutory deadline, and `sweep_mail_item_retention` uses that date
        // as the retention window instead of the category default.
        let event_ts = DATED_CATEGORIES.contains(&category)
            .then(|| item.get("event_ts_label").and_then(|v| v.as_str()))
            .flatten()
            .and_then(|label| crate::tasks::parse_deadline_label(label, *ts));
        // Who actually wrote it. False unless the model says a human did,
        // because this decides whether the row may appear as something the
        // reader owes an answer to -- and a machine in that list is worse
        // than a person missing from it, who is still in the mail list.
        let from_person = item.get("from_person").and_then(|v| v.as_bool()).unwrap_or(false);
        if let Some(id) = storage.insert_mail_item(event_id, &app_name, category, sender, summary, raw_excerpt, *ts, watch_sender, watch_topic, event_ts, account_id.as_deref(), site.as_deref()) {
            if from_person {
                storage.set_mail_item_from_person(&id, true);
            }
            inserted += 1;
            // A calendar invitation is a meeting, not only a mail item:
            // it goes on the list so the preparation is written before the
            // call (an invitation once sat in Gmail, was read, and
            // produced neither).
            // The model reads the booking (any wording, any date style,
            // "Accepted:", Calendly's "New Event:"...); the old subject
            // parser stays as the fallback (an acceptance and a Calendly
            // booking were once both dropped).
            let booked = item.get("meeting").and_then(|m| meeting_from_model(m, raw_excerpt, now));
            let done = match booked {
                Some(m) => schedule_meeting(&storage, &app_name, event_id, raw_excerpt, &m, now),
                None => schedule_invitation(&storage, &app_name, event_id, raw_excerpt, *ts, now),
            };
            if done {
                scheduled = true;
            }
        }
    }
    println!("[mail] classified batch of {} -> {inserted} surfaced (categories: {SHIPPED_CATEGORIES:?})", messages.len());
    if scheduled {
        let _ = app.emit("tasks-changed", ());
        crate::meeting_helper::ensure_prep_for_upcoming(app);
    }
    // Tell the UI that mail items appeared.
    //
    // Without this the digest, the popover's Need Attention tab and the
    // sidebar badge only ever discovered a new item by being remounted --
    // so classifying mail looked like the view was hanging, when in fact
    // the rows had landed and nothing had asked for them again. Every
    // other writer of `mail_items` (the triage commands in commands.rs,
    // the retention sweep below, mail resolution) already emits this;
    // classification, the one path that actually CREATES items, was the
    // only one that did not.
    //
    // Emitted per batch rather than per item, and only when something was
    // surfaced: a staggered sync lands in several batches, and each one
    // should light up the UI as it completes instead of all of them
    // waiting for the last. `inserted == 0` means the model judged the
    // whole batch noise, which changes nothing the user can see.
    if inserted > 0 {
        let _ = app.emit("mail-items-changed", ());
    }
    Ok(())
}

/// Mail triage (v9) stage 2: the retention sweep, run from the same
/// 5-minute reminder-scheduler thread `tasks::scan_and_remind` already
/// uses (lib.rs) -- cheap when nothing's due, same reasoning as that
/// function's own doc comment. Archives `seen` items whose category
/// window has elapsed; `Storage::sweep_mail_item_retention` is where the
/// actual per-category windows (and Security's permanent exemption) live.
/// When the classification rules change, the last week of mail that was
/// never kept is classified once more under the new rules: mail is only
/// ever classified when it is first seen, so without this a rule fix
/// reaches only mail that has not arrived yet. Once per rules version.
pub fn reclassify_after_rule_change(storage: &Storage) {
    const KEY: &str = "mail_reclassified_for_rules";
    let version = crate::deliberation::mail_classify_prompt_version();
    let done = storage.get_string_setting(KEY, "");
    if done == version {
        return;
    }
    // Recorded first: a crash part-way must not re-queue the week again.
    storage.set_string_setting(KEY, &version);
    let since = crate::jobs::now_ms() - 7 * 86_400_000;
    // Grouped by conversation, so each batch carries its mailbox's own
    // account and site.
    let mut groups: Vec<((String, String, String), i64, Vec<(String, String, i64)>)> = Vec::new();
    for (event_id, app_name, title, url, sender, text, ts) in storage.mail_rows_never_kept(since) {
        let url_opt = (!url.is_empty()).then_some(url.as_str());
        let is_mailbox = crate::relevance::is_mailbox(&app_name, &title)
            || matches!(url_opt.and_then(crate::conversations::site_from_url), Some("Gmail" | "Outlook"));
        if !is_mailbox {
            continue;
        }
        let key = (app_name, title, url);
        match groups.iter_mut().find(|(k, _, _)| *k == key) {
            Some((_, ev, rows)) => {
                *ev = (*ev).max(event_id);
                rows.push((sender, text, ts));
            }
            None => groups.push((key, event_id, vec![(sender, text, ts)])),
        }
    }
    let total: usize = groups.iter().map(|(_, _, r)| r.len()).sum();
    for ((app_name, title, url), event_id, rows) in groups {
        let account_id = crate::relevance::extract_account_id(&app_name, &title);
        let url_opt = (!url.is_empty()).then_some(url.as_str());
        let site = Storage::is_browser_app(&app_name).then(|| crate::conversations::site_from_url_or_title(url_opt, &title)).flatten();
        enqueue_mail_classification(storage, event_id, &app_name, account_id.as_deref(), site, &rows);
    }
    println!("[mail] rules changed: {total} row(s) from the last week queued to be judged again");
}

pub fn sweep_mail_retention(app: &AppHandle) {
    let storage = app.state::<Storage>();
    let archived = storage.sweep_mail_item_retention(jobs::now_ms());
    if archived > 0 {
        println!("[mail] retention sweep: {archived} item(s) archived");
        let _ = app.emit("mail-items-changed", ());
    }
}

// ======================= invitations are meetings ============================

/// A Google Calendar invitation as Gmail shows it:
/// "Invitation: Nishant Chinchole and Maxim Yates @ Tue 13 Oct 2026 2:30am - 2:55am (IST) (nishant@example.com)".
/// Also "Updated invitation: ..." and "Updated invitation with note: ...".
pub struct Invitation {
    pub title: String,
    pub start_ts: i64,
    pub when_label: String,
}

/// Reads an invitation subject out of a mail row's text. The date is
/// read in this Mac's own time zone, which is the zone Gmail wrote the
/// subject in for this account; the zone in brackets is checked only
/// loosely. `None` for anything that is not an invitation.
pub fn parse_invitation(text: &str) -> Option<Invitation> {
    use chrono::{Local, TimeZone};
    let lower = text.to_lowercase();
    // "Invitation: ...", "Updated invitation: ...", and an acceptance of
    // the reader's own invitation ("Accepted: ..."), which is the same
    // meeting confirmed.
    let start = ["invitation", "accepted"].iter().filter_map(|k| lower.find(k)).min()?;
    let after = &text[start..];
    let colon = after.find(':')?;
    let rest = after[colon + 1..].trim_start();
    let at = rest.find(" @ ")?;
    let title = rest[..at].trim().to_string();
    let when = &rest[at + 3..];
    // "Tue 13 Oct 2026 2:30am - 2:55am (IST)" (day first) or
    // "Fri Oct 16, 2026 3:30pm - 4pm (GMT+5:30)" (month first), as the
    // account's Gmail locale writes it.
    let month_of = |w: &str| -> Option<u32> {
        Some(match w.to_lowercase().trim_end_matches(',') {
            "jan" => 1, "feb" => 2, "mar" => 3, "apr" => 4, "may" => 5, "jun" => 6,
            "jul" => 7, "aug" => 8, "sep" => 9, "sept" => 9, "oct" => 10, "nov" => 11, "dec" => 12,
            _ => return None,
        })
    };
    let mut parts = when.split_whitespace();
    let _weekday = parts.next()?;
    let a = parts.next()?;
    let b = parts.next()?;
    let (day, month): (u32, u32) = match (a.trim_end_matches(',').parse::<u32>().ok(), month_of(a)) {
        (Some(d), _) => (d, month_of(b)?),
        (None, Some(m)) => (b.trim_end_matches(',').parse().ok()?, m),
        _ => return None,
    };
    let year: i32 = parts.next()?.trim_end_matches(',').parse().ok()?;
    let time = parts.next()?.to_lowercase();
    let (clock, pm) = if let Some(c) = time.strip_suffix("pm") { (c, true) } else if let Some(c) = time.strip_suffix("am") { (c, false) } else { (time.as_str(), false) };
    let (h, m) = match clock.split_once(':') {
        Some((h, m)) => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        None => (clock.parse::<u32>().ok()?, 0),
    };
    let hour = match (h, pm) { (12, false) => 0, (12, true) => 12, (h, true) => h + 12, (h, false) => h };
    if hour > 23 || m > 59 || title.is_empty() {
        return None;
    }
    let start = Local.with_ymd_and_hms(year, month, day, hour, m, 0).single()?;
    let when_label = start.format("%a %-d %b, %-I:%M %p").to_string();
    Some(Invitation { title, start_ts: start.timestamp_millis(), when_label })
}

/// The other side of "A and B": the title with the reader's own name
/// taken out, or the title itself when it is not a pair of names.
pub fn other_party(title: &str, own_name: &str) -> Option<String> {
    let names: Vec<&str> = title.split(" and ").map(str::trim).filter(|s| !s.is_empty()).collect();
    if names.len() != 2 {
        return None;
    }
    let own = own_name.trim().to_lowercase();
    let own_first = own.split_whitespace().next().unwrap_or("").to_string();
    let mine = |n: &str| {
        let l = n.to_lowercase();
        !own.is_empty() && (l == own || (!own_first.is_empty() && l.starts_with(&own_first)))
    };
    names.iter().find(|n| !mine(n)).map(|n| n.to_string())
}

/// A meeting read out of an email: who, what, when, and whether it was
/// called off.
#[derive(Debug, Clone, PartialEq)]
pub struct BookedMeeting {
    pub with: Option<String>,
    pub title: String,
    pub start_ts: i64,
    pub cancelled: bool,
    /// The email moves an already booked meeting to `start_ts` (the model
    /// says so; a reschedule is not a second meeting). Without it
    /// a call moved by mail stayed at its old hour, and Jelly asked how
    /// it went.
    pub moved: bool,
}

/// The classifier's `meeting` object, checked before anything is put on
/// the list: the start must be a real ISO time with its offset, its day of
/// the month must be written in the email itself (a guard against a
/// misread date), and it must be ahead of now and within two months.
pub fn meeting_from_model(m: &serde_json::Value, text: &str, now: i64) -> Option<BookedMeeting> {
    use chrono::Datelike;
    let start = chrono::DateTime::parse_from_rfc3339(m.get("start")?.as_str()?.trim()).ok()?;
    let day = start.day().to_string();
    let says_day = text
        .split(|c: char| !c.is_ascii_digit())
        .any(|n| n.trim_start_matches('0') == day);
    if !says_day {
        return None;
    }
    let start_ts = start.timestamp_millis();
    let cancelled = m.get("cancelled").and_then(|c| c.as_bool()).unwrap_or(false);
    let moved = !cancelled && m.get("moved").and_then(|c| c.as_bool()).unwrap_or(false);
    if !cancelled && (start_ts < now - 5 * 60_000 || start_ts > now + 60 * 86_400_000) {
        return None;
    }
    let clean = |v: Option<&serde_json::Value>| v.and_then(|x| x.as_str()).map(str::trim).filter(|x| !x.is_empty() && !x.eq_ignore_ascii_case("null")).map(str::to_string);
    let with = clean(m.get("with"));
    let title = clean(m.get("title")).or_else(|| with.clone()).unwrap_or_else(|| "Meeting".to_string());
    Some(BookedMeeting { with, title, start_ts, cancelled, moved })
}

/// Puts an invitation on the list as an upcoming meeting, once: a future
/// start, no open task already pointing at that hour with that person.
fn schedule_invitation(storage: &Storage, app_name: &str, event_id: i64, text: &str, ts: i64, now: i64) -> bool {
    let Some(inv) = parse_invitation(text) else { return false };
    let _ = ts;
    let own = storage.get_string_setting("user_name", "");
    let with = other_party(&inv.title, &own);
    let m = BookedMeeting { with, title: inv.title, start_ts: inv.start_ts, cancelled: false, moved: false };
    if m.start_ts < now - 5 * 60_000 || m.start_ts > now + 30 * 86_400_000 {
        return false;
    }
    schedule_meeting(storage, app_name, event_id, text, &m, now)
}

/// How close two starts must be to be one call.
const SAME_CALL_MS: i64 = 20 * 60_000;

/// The people a meeting names, less the reader: "Pranav Sharma and
/// Nishant" -> ["Pranav Sharma"]. None when it names nobody ("Meeting:
/// 30 Minute Meeting").
pub fn people_named(who: Option<&str>, own: &str) -> Option<Vec<String>> {
    let who = who?.trim();
    let own = own.trim().to_lowercase();
    let own_first = own.split_whitespace().next().unwrap_or("").to_string();
    let names: Vec<String> = who
        .split(" and ")
        .flat_map(|p| p.split(','))
        .flat_map(|p| p.split(" & "))
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .filter(|n| {
            let l = n.to_lowercase();
            own.is_empty() || !(l == own || (!own_first.is_empty() && l == own_first) || (!own_first.is_empty() && l.starts_with(&format!("{own_first} "))))
        })
        .map(str::to_string)
        .collect();
    (!names.is_empty()).then_some(names)
}

/// Who an open meeting is with: its contact, or the "Call with X" in its
/// description.
fn task_people(t: &crate::storage::Task, own: &str) -> Option<Vec<String>> {
    people_named(t.contact.as_deref().or_else(|| t.description.strip_prefix("Call with ")), own)
}

/// One call, read twice (an invitation, its acceptance, a Calendly
/// confirmation, a chat with the link): about the same start, and no two
/// different people named (one booking once became four loops and two
/// preps -- "Meeting: 30 Minute Meeting", "Meeting: Meeting", "Call with
/// A and B", "Call with A").
pub fn same_call(a_start: i64, a: Option<&[String]>, b_start: i64, b: Option<&[String]>) -> bool {
    if (a_start - b_start).abs() > SAME_CALL_MS {
        return false;
    }
    match (a, b) {
        (Some(x), Some(y)) => x.iter().any(|p| y.iter().any(|q| crate::resolution::same_person(p, q))),
        _ => true,
    }
}

/// The open meeting already on the list for this booking.
fn same_meeting(storage: &Storage, m: &BookedMeeting, own: &str) -> Option<crate::storage::Task> {
    let mine = people_named(m.with.as_deref(), own);
    storage.list_tasks().into_iter().find(|t| {
        t.status == "open"
            && t.kind == "meeting"
            && t.deadline_ts.is_some_and(|d| same_call(d, task_people(t, own).as_deref(), m.start_ts, mine.as_deref()))
    })
}

/// The open meeting a reschedule moves: the same people (or, when nobody
/// is named, the same title) at another hour within two weeks of the new
/// one; the nearest wins.
fn meeting_being_moved(storage: &Storage, m: &BookedMeeting, own: &str) -> Option<crate::storage::Task> {
    const WINDOW_MS: i64 = 14 * 86_400_000;
    let mine = people_named(m.with.as_deref(), own);
    let title = m.title.trim().to_lowercase();
    storage
        .list_tasks()
        .into_iter()
        .filter(|t| t.status == "open" && t.kind == "meeting")
        .filter_map(|t| {
            let d = t.deadline_ts?;
            if (d - m.start_ts).abs() > WINDOW_MS || (d - m.start_ts).abs() <= SAME_CALL_MS {
                return None;
            }
            let same = match (task_people(&t, own), mine.as_deref()) {
                (Some(theirs), Some(ours)) => theirs.iter().any(|p| ours.iter().any(|q| crate::resolution::same_person(p, q))),
                _ => {
                    let d = t.description.trim().to_lowercase();
                    !title.is_empty() && (d == title || d.strip_prefix("meeting: ") == Some(title.as_str()))
                }
            };
            same.then_some((d, t))
        })
        .min_by_key(|(d, _)| (d - m.start_ts).abs())
        .map(|(_, t)| t)
}

/// Two times a whole number of days apart, to within five minutes: a
/// daily or weekly series, whose earlier occurrence may well have
/// happened in person (jelly-line-46's review, 2026-10-22), not a move.
fn recurring_gap(a: i64, b: i64) -> bool {
    const DAY: i64 = 86_400_000;
    const TOLERANCE: i64 = 5 * 60_000;
    let gap = (b - a).abs();
    if gap < DAY - TOLERANCE {
        return false;
    }
    let off = gap % DAY;
    off <= TOLERANCE || DAY - off <= TOLERANCE
}

/// Two open meetings are one booking: the same people, or the same
/// description when neither names anyone.
fn same_booking(a: &crate::storage::Task, b: &crate::storage::Task, own: &str) -> bool {
    match (task_people(a, own), task_people(b, own)) {
        (Some(x), Some(y)) => x.iter().any(|p| y.iter().any(|q| crate::resolution::same_person(p, q))),
        (None, None) => a.description.trim().eq_ignore_ascii_case(b.description.trim()),
        _ => false,
    }
}

/// Open meetings that are one call read twice are made one (every brief
/// pass): the one that names the person is kept, else the oldest; the
/// rest are dismissed. Returns how many were dismissed.
pub fn merge_duplicate_meetings(storage: &Storage) -> usize {
    let own = storage.get_string_setting("user_name", "");
    let mut open: Vec<crate::storage::Task> = storage.list_tasks().into_iter().filter(|t| t.status == "open" && t.kind == "meeting" && t.deadline_ts.is_some()).collect();
    // Named first, then oldest: the first of each call is the keeper.
    open.sort_by_key(|t| (task_people(t, &own).is_none(), t.created_at));
    // Repair (2026-10-22): the title dedupe dismissed the LATER time of a
    // moved booking and kept the earlier one. A meeting dismissed in the
    // last three days, still ahead, with the same booking open at a passed
    // time, comes back; the passed one is then dismissed below.
    let now_ms = crate::jobs::now_ms();
    let mut open = open;
    for t in storage.dismissed_upcoming_meetings(now_ms - 3 * 86_400_000, now_ms) {
        let stale_twin = open.iter().any(|o| o.deadline_ts.is_some_and(|d| d < now_ms && !recurring_gap(d, t.deadline_ts.unwrap_or(d))) && same_booking(o, &t, &own));
        if stale_twin {
            storage.update_task_status(&t.id, "open");
            println!("[mail] a moved meeting's new time restored");
            open.push(t);
        }
    }
    let mut kept: Vec<(i64, Option<Vec<String>>)> = Vec::new();
    let mut gone = 0;
    // A booking still open at a passed time, with the same booking open at
    // a later time within two weeks, was moved: the earlier one goes.
    let now = crate::jobs::now_ms();
    let past: Vec<&crate::storage::Task> = open.iter().filter(|t| t.deadline_ts.is_some_and(|d| d < now)).collect();
    let mut moved_from: Vec<String> = Vec::new();
    for p in &past {
        let pd = p.deadline_ts.unwrap_or(0);
        let later = open.iter().any(|t| {
            t.id != p.id
                && t.deadline_ts.is_some_and(|d| d > pd + SAME_CALL_MS && d - pd <= 14 * 86_400_000 && !recurring_gap(pd, d))
                && same_booking(p, t, &own)
        });
        if later {
            moved_from.push(p.id.clone());
        }
    }
    for id in &moved_from {
        storage.update_task_status(id, "dismissed");
        println!("[mail] earlier time of a moved meeting dismissed");
        gone += 1;
    }
    let open: Vec<crate::storage::Task> = open.into_iter().filter(|t| !moved_from.contains(&t.id)).collect();
    for t in open {
        let start = t.deadline_ts.unwrap_or(0);
        let who = task_people(&t, &own);
        if kept.iter().any(|(s, p)| same_call(*s, p.as_deref(), start, who.as_deref())) {
            storage.update_task_status(&t.id, "dismissed");
            println!("[mail] duplicate meeting dismissed: {:?}", t.description);
            gone += 1;
        } else {
            kept.push((start, who));
        }
    }
    gone
}

/// A booking onto the list as an upcoming meeting (so the preparation is
/// written before the call), once: an invitation, its acceptance and a
/// Calendly confirmation for the same call are one meeting. A cancelled
/// booking takes the meeting off the list instead.
/// A booking read from a calendar app (Calendly, `calendly.rs`): the same
/// rules as one read from mail, with no capture behind it.
pub fn schedule_booking(storage: &Storage, app_name: &str, text: &str, m: &BookedMeeting, now: i64) -> bool {
    schedule_meeting_from(storage, app_name, None, text, m, now)
}

fn schedule_meeting(storage: &Storage, app_name: &str, event_id: i64, text: &str, m: &BookedMeeting, now: i64) -> bool {
    schedule_meeting_from(storage, app_name, Some(event_id), text, m, now)
}

fn schedule_meeting_from(storage: &Storage, app_name: &str, event_id: Option<i64>, text: &str, m: &BookedMeeting, now: i64) -> bool {
    use chrono::{Local, TimeZone};
    // Who, less the reader ("Pranav Sharma and Nishant" -> Pranav Sharma).
    let own = storage.get_string_setting("user_name", "");
    let with = people_named(m.with.as_deref(), &own).map(|p| p.join(", "));
    let m = &BookedMeeting { with, ..m.clone() };
    let description = match &m.with {
        Some(w) => format!("Call with {w}"),
        None => format!("Meeting: {}", m.title),
    };
    if let Some(existing) = same_meeting(storage, m, &own) {
        if m.cancelled {
            storage.update_task_status(&existing.id, "dismissed");
            println!("[mail] meeting cancelled by mail: {description:?}");
            return true;
        }
        // A vaguer copy learns who the call is with.
        if let (Some(w), None) = (&m.with, task_people(&existing, &own)) {
            storage.set_task_contact_and_kind(&existing.id, w, "meeting");
            storage.set_task_description(&existing.id, &description);
        }
        return false;
    }
    if m.cancelled || m.start_ts < now - 5 * 60_000 {
        return false;
    }
    // Moved: the email says so, or the same booking (same people, or the
    // same title when nobody is named) arrives for a new time while its
    // earlier time has passed unattended (an attended call is closed by
    // `resolve_tasks_from_meetings`). A booking site's reminder for the
    // new time was once read, its reschedule email was not, and both
    // times stayed on the list.
    let earlier_unattended = || meeting_being_moved(storage, m, &own).filter(|t| t.deadline_ts.is_some_and(|d| d < now && d < m.start_ts && !recurring_gap(d, m.start_ts)));
    if m.moved || earlier_unattended().is_some() {
        if let Some(old) = if m.moved { meeting_being_moved(storage, m, &own) } else { earlier_unattended() } {
            let label = Local.timestamp_millis_opt(m.start_ts).single().map(|d| d.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default();
            storage.set_task_deadline(&old.id, Some(&label), Some(m.start_ts));
            println!("[mail] meeting moved by mail: {:?} to {label}", old.description);
            return true;
        }
    }
    let when_label = Local.timestamp_millis_opt(m.start_ts).single().map(|d| d.format("%a %-d %b, %-I:%M %p").to_string()).unwrap_or_default();
    let subject: String = text.lines().next().unwrap_or(text).chars().take(200).collect();
    let task = storage.insert_task_at(
        &description,
        event_id,
        None,
        app_name,
        None,
        text,
        Some(m.start_ts),
        Some(&when_label),
        "high",
        Some("A calendar booking in your mail."),
        None,
        Some(&subject),
    );
    match &m.with {
        Some(w) => storage.set_task_contact_and_kind(&task.id, w, "meeting"),
        None => storage.set_task_kind(&task.id, "meeting"),
    }
    println!("[mail] booking scheduled as a meeting: {description:?} at {when_label}");
    true
}

#[cfg(test)]
mod invitation_tests {
    use super::*;

    #[test]
    fn one_call_read_four_ways_is_one_meeting() {
        let own = "Nishant Chinchole";
        assert_eq!(people_named(Some("Pranav Sharma and Nishant Chinchole"), own), Some(vec!["Pranav Sharma".to_string()]));
        assert_eq!(people_named(Some("Nishant"), own), None);
        assert_eq!(people_named(None, own), None);
        let pranav = people_named(Some("Pranav Sharma"), own);
        let rahul = people_named(Some("Rahul Mehta"), own);
        let t = 1_800_000_000_000;
        // Unnamed copies and the named one, at the same start: one call.
        assert!(same_call(t, None, t, pranav.as_deref()));
        assert!(same_call(t, pranav.as_deref(), t + 10 * 60_000, people_named(Some("Pranav Sharma and Nishant Chinchole"), own).as_deref()));
        // Two different people at the same time, or an hour apart: two calls.
        assert!(!same_call(t, pranav.as_deref(), t, rahul.as_deref()));
        assert!(!same_call(t, pranav.as_deref(), t + 3_600_000, pranav.as_deref()));
    }

    #[test]
    fn duplicate_meetings_already_on_the_list_are_merged_into_the_named_one() {
        let storage = Storage::in_memory_for_tests();
        storage.set_string_setting("user_name", "Nishant Chinchole");
        let start = crate::jobs::now_ms() + 3_600_000;
        let add = |d: &str, contact: Option<&str>| {
            let t = storage.insert_task_at(d, None, None, "Google Chrome", None, "x", Some(start), None, "high", None, None, None);
            match contact {
                Some(c) => storage.set_task_contact_and_kind(&t.id, c, "meeting"),
                None => storage.set_task_kind(&t.id, "meeting"),
            }
            t.id
        };
        add("Meeting: 30 Minute Meeting", None);
        add("Meeting: Meeting", None);
        add("Call with Pranav Sharma and Nishant Chinchole", Some("Pranav Sharma and Nishant Chinchole"));
        let named = add("Call with Pranav Sharma", Some("Pranav Sharma"));
        assert_eq!(merge_duplicate_meetings(&storage), 3);
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 1);
        assert!(open[0].id == named || open[0].description.contains("Pranav"));
        assert_eq!(merge_duplicate_meetings(&storage), 0);
    }

    #[test]
    fn a_gmail_invitation_row_reads_as_a_meeting() {
        let inv = parse_invitation("Invitation: Nishant Chinchole and Maxim Yates @ Tue 13 Oct 2026 2:30am - 2:55am (IST) (nishant@example.com) - Maxim Yates").unwrap();
        assert_eq!(inv.title, "Nishant Chinchole and Maxim Yates");
        use chrono::{Local, TimeZone};
        assert_eq!(inv.start_ts, Local.with_ymd_and_hms(2026, 10, 13, 2, 30, 0).unwrap().timestamp_millis());
        assert_eq!(other_party(&inv.title, "Nishant").as_deref(), Some("Maxim Yates"));
        assert_eq!(other_party(&inv.title, "").as_deref(), Some("Nishant Chinchole"), "with no own name the first is taken");
        assert!(parse_invitation("Updated invitation with note: Launch review @ Fri 16 Oct 2026 4pm - 5pm (IST)").is_some());
        assert_eq!(parse_invitation("Updated invitation with note: Launch review @ Fri 16 Oct 2026 4pm - 5pm (IST)").unwrap().title, "Launch review");
        assert!(parse_invitation("Your order has shipped").is_none());
        assert!(other_party("Launch review", "Nishant").is_none());
    }

    #[test]
    fn us_dates_and_acceptances_read_as_meetings() {
        use chrono::{Local, TimeZone};
        let inv = parse_invitation("Accepted: Sinead Bhatt and Nishant Chinchole @ Fri Oct 16, 2026 3:30pm - 4pm (GMT+5:30) (nishant@smartjelly.ai)").unwrap();
        assert_eq!(inv.title, "Sinead Bhatt and Nishant Chinchole");
        assert_eq!(inv.start_ts, Local.with_ymd_and_hms(2026, 10, 16, 15, 30, 0).unwrap().timestamp_millis());
        assert_eq!(other_party(&inv.title, "Nishant").as_deref(), Some("Sinead Bhatt"));
    }

    #[test]
    fn the_model_reading_of_a_booking_is_checked_before_use() {
        let text = "New Event: Sinead Bhatt - 03:30pm Fri, 16 Oct 2026 - 30 Minute Meeting";
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-16T09:00:00+05:30").unwrap().timestamp_millis();
        let ok = serde_json::json!({"with": "Sinead Bhatt", "title": "30 Minute Meeting", "start": "2026-10-16T15:30:00+05:30"});
        let m = meeting_from_model(&ok, text, now).unwrap();
        assert_eq!(m.with.as_deref(), Some("Sinead Bhatt"));
        assert_eq!(m.start_ts, chrono::DateTime::parse_from_rfc3339("2026-10-16T15:30:00+05:30").unwrap().timestamp_millis());
        // A day the email never mentions is a misreading.
        let wrong_day = serde_json::json!({"with": "Sinead Bhatt", "start": "2026-10-17T15:30:00+05:30"});
        assert!(meeting_from_model(&wrong_day, text, now).is_none());
        // Not a time at all, or already over.
        assert!(meeting_from_model(&serde_json::json!({"start": "Friday 3:30"}), text, now).is_none());
        let past = serde_json::json!({"start": "2026-10-16T08:00:00+05:30"});
        assert!(meeting_from_model(&past, text, now).is_none());
    }

    #[test]
    fn one_booking_is_one_meeting_and_a_cancellation_takes_it_off() {
        let storage = Storage::in_memory_for_tests();
        // The mail rows these would point at are not part of this test.
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-16T09:00:00+05:30").unwrap().timestamp_millis();
        let start = chrono::DateTime::parse_from_rfc3339("2026-10-16T15:30:00+05:30").unwrap().timestamp_millis();
        let m = BookedMeeting { with: Some("Sinead Bhatt".into()), title: "30 Minute Meeting".into(), start_ts: start, cancelled: false, moved: false };
        assert!(schedule_meeting(&storage, "Google Chrome", 1, "Accepted: Sinead Bhatt and Nishant Chinchole @ Fri Oct 16, 2026 3:30pm", &m, now));
        // The Calendly confirmation for the same call adds nothing.
        assert!(!schedule_meeting(&storage, "Google Chrome", 2, "New Event: Sinead Bhatt - 03:30pm Fri, 16 Oct 2026", &m, now));
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].description, "Call with Sinead Bhatt");
        assert_eq!(open[0].kind, "meeting");
        assert_eq!(open[0].deadline_ts, Some(start));
        // Called off: the meeting leaves the list.
        let off = BookedMeeting { cancelled: true, ..m };
        assert!(schedule_meeting(&storage, "Google Chrome", 3, "Canceled event: Sinead Bhatt", &off, now));
        assert!(storage.list_tasks().into_iter().all(|t| t.status != "open"));
    }

    /// A call moved by mail: the old hour must not stay on the list.
    #[test]
    fn a_rescheduled_booking_moves_the_meeting_instead_of_adding_one() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-21T09:00:00+05:30").unwrap().timestamp_millis();
        let first = chrono::DateTime::parse_from_rfc3339("2026-10-22T00:30:00+05:30").unwrap().timestamp_millis();
        let later = chrono::DateTime::parse_from_rfc3339("2026-10-23T18:00:00+05:30").unwrap().timestamp_millis();
        let title = "Chat with the Founder between Northfield Team and Nishant Chinchole";
        let booked = BookedMeeting { with: None, title: title.into(), start_ts: first, cancelled: false, moved: false };
        assert!(schedule_meeting(&storage, "Google Chrome", 1, "Chat with the Founder, Thu Oct 22, 2026 12:30am", &booked, now));
        let moved = BookedMeeting { start_ts: later, moved: true, ..booked.clone() };
        assert!(schedule_meeting(&storage, "Google Chrome", 2, "Rescheduled: Chat with the Founder, Fri Oct 23, 2026 6pm", &moved, now));
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 1, "one call, moved, not two");
        assert_eq!(open[0].deadline_ts, Some(later));
        // A new, unrelated booking at another hour is still its own meeting.
        let other = BookedMeeting { with: Some("Maxim Yates".into()), title: "Call".into(), start_ts: later + 3_600_000, cancelled: false, moved: true };
        assert!(schedule_meeting(&storage, "Google Chrome", 3, "Call with Maxim Yates Fri Oct 23, 2026 7pm", &other, now));
        assert_eq!(storage.list_tasks().into_iter().filter(|t| t.status == "open").count(), 2);
    }

    /// The reschedule email was never read, only the
    /// reminder for the new time; the earlier, unattended time stayed open
    /// beside it.
    #[test]
    fn the_same_booking_at_a_later_time_moves_an_unattended_earlier_one() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let title = "Chat with the Founder between Northfield Team and Nishant Chinchole";
        let first = chrono::DateTime::parse_from_rfc3339("2026-10-22T00:30:00+05:30").unwrap().timestamp_millis();
        let later = chrono::DateTime::parse_from_rfc3339("2026-10-23T00:50:00+05:30").unwrap().timestamp_millis();
        let booked = BookedMeeting { with: None, title: title.into(), start_ts: first, cancelled: false, moved: false };
        let before = chrono::DateTime::parse_from_rfc3339("2026-10-21T09:00:00+05:30").unwrap().timestamp_millis();
        assert!(schedule_meeting(&storage, "Google Chrome", 1, "Reminder: Chat with the Founder - Thu, Oct 22, 2026 12:30am", &booked, before));
        // A day later, the earlier time has passed: a reminder for the new time.
        let now = chrono::DateTime::parse_from_rfc3339("2026-10-22T18:00:00+05:30").unwrap().timestamp_millis();
        let reminder = BookedMeeting { start_ts: later, ..booked.clone() };
        assert!(schedule_meeting(&storage, "Google Chrome", 2, "Reminder: Chat with the Founder - Fri, Oct 23, 2026 12:50am", &reminder, now));
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 1, "one meeting, at its new time");
        assert_eq!(open[0].deadline_ts, Some(later));
    }

    #[test]
    fn a_pair_already_on_the_list_is_repaired_and_a_booking_naming_no_one_gets_a_prep() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = crate::jobs::now_ms();
        let title = "Chat with the Founder between Northfield Team and Nishant Chinchole";
        let old = BookedMeeting { with: None, title: title.into(), start_ts: now + 3_600_000, cancelled: false, moved: false };
        assert!(schedule_meeting(&storage, "Google Chrome", 1, "Reminder", &old, now));
        let new = BookedMeeting { start_ts: now + 26 * 3_600_000, ..old.clone() };
        assert!(schedule_meeting(&storage, "Google Chrome", 2, "Reminder", &new, now));
        // As live: the earlier one is now in the past, both still open.
        let past_id = storage.list_tasks().into_iter().find(|t| t.deadline_ts == Some(now + 3_600_000)).unwrap().id;
        storage.set_task_deadline_ts(&past_id, now - 18 * 3_600_000);
        assert_eq!(merge_duplicate_meetings(&storage), 1);
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].deadline_ts, Some(now + 26 * 3_600_000));
        assert!(storage.upcoming_meeting_tasks().iter().any(|(t, _)| t.id == open[0].id), "a booking naming no one is still a meeting to prepare");
        // Read as an event (meeting_brief::judge_bookings): no prep.
        storage.set_task_kind(&open[0].id, "event");
        assert!(!storage.upcoming_meeting_tasks().iter().any(|(t, _)| t.id == open[0].id), "an event gets no meeting prep");
    }

    /// Live 2026-10-22: the launch dedupe kept the earlier time and
    /// dismissed the new one. Meetings are left out of it, and the list is
    /// repaired: the new time back, the passed one gone.
    #[test]
    fn the_title_dedupe_leaves_meetings_alone_and_a_wrongly_dismissed_new_time_comes_back() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = crate::jobs::now_ms();
        let title = "Chat with the Founder between Northfield Team and Nishant Chinchole";
        let old = BookedMeeting { with: None, title: title.into(), start_ts: now + 3_600_000, cancelled: false, moved: false };
        assert!(schedule_meeting(&storage, "Google Chrome", 1, "Reminder", &old, now));
        let new = BookedMeeting { start_ts: now + 26 * 3_600_000, ..old.clone() };
        assert!(schedule_meeting(&storage, "Google Chrome", 2, "Reminder", &new, now));
        assert_eq!(storage.dedupe_open_tasks(), 0, "two times of one booking are not title duplicates");
        // As live: the new time was dismissed, the earlier one has passed.
        let tasks = storage.list_tasks();
        let new_id = tasks.iter().find(|t| t.deadline_ts == Some(now + 26 * 3_600_000)).unwrap().id.clone();
        let old_id = tasks.iter().find(|t| t.deadline_ts == Some(now + 3_600_000)).unwrap().id.clone();
        storage.update_task_status(&new_id, "dismissed");
        storage.set_task_deadline_ts(&old_id, now - 18 * 3_600_000);
        merge_duplicate_meetings(&storage);
        let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0].id, new_id);
    }

    #[test]
    fn a_weekly_series_is_not_read_as_a_move() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = crate::jobs::now_ms();
        let weekly = BookedMeeting { with: None, title: "Weekly sync".into(), start_ts: now + 3_600_000, cancelled: false, moved: false };
        assert!(schedule_meeting(&storage, "Google Chrome", 1, "Weekly sync", &weekly, now));
        let id = storage.list_tasks()[0].id.clone();
        storage.set_task_deadline_ts(&id, now - 2 * 3_600_000);
        let next = BookedMeeting { start_ts: now - 2 * 3_600_000 + 7 * 86_400_000, ..weekly.clone() };
        assert!(schedule_meeting(&storage, "Google Chrome", 2, "Weekly sync", &next, now));
        merge_duplicate_meetings(&storage);
        assert_eq!(storage.list_tasks().into_iter().filter(|t| t.status == "open").count(), 2, "last week's call stays for its check-in");
    }

    /// The other person wrote and signed the thread titled like the
    /// booking; the prep must look there.
    #[test]
    fn the_email_thread_behind_a_booking_is_found_by_its_title() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = crate::jobs::now_ms();
        let conv = storage.upsert_conversation("Google Chrome", "g|ctx", "Re: Chat with the Founder between Northfield Team and Nishant Chinchole - nishant@smartjelly.ai - Smart Jelly Mail", None, now);
        assert!(storage.insert_message_full(&conv, Some("Yannick Bergstrom"), "incoming", "Could we move our chat to Friday? Best, Yannick, founder of Northfield", now - 60_000, true, 1, false, None));
        let found = storage.thread_messages_titled("Chat with the Founder between Northfield Team and Nishant", 12);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1.as_deref(), Some("Yannick Bergstrom"));
        assert!(storage.thread_messages_titled("short", 12).is_empty(), "a fragment too short to be distinctive finds nothing");
        // As read off Gmail in a browser: a capture, not a conversation.
        storage.insert_event("Google Chrome", None, Some("Re: Chat with the Founder between Northfield Team and Nishant Chinchole - nishant@smartjelly.ai - Gmail"), "screen", "Yannick Bergstrom <yannick@example.com> Could we move our chat? Yannick, founder", "h1", 70, 0, 0, 0.5);
        let screens = storage.captures_titled("Chat with the Founder between Northfield Team and Nishant", 3);
        assert_eq!(screens.len(), 1);
        assert!(screens[0].1.contains("yannick@example.com"));
    }

    #[test]
    fn a_rules_change_judges_last_weeks_unkept_mail_once() {
        let storage = Storage::in_memory_for_tests();
        storage.conn_for_tests().execute_batch("PRAGMA foreign_keys = OFF").unwrap();
        let now = crate::jobs::now_ms();
        let inbox = storage.upsert_conversation("Google Chrome", "g|inbox", "Inbox (100) - nishant@smartjelly.ai - Smart Jelly Mail", None, now);
        let booking = "Accepted: Sinead Bhatt and Nishant Chinchole @ Fri Oct 16, 2026 3:30pm - 4pm (GMT+5:30)";
        let kept = "Your order has shipped";
        storage.insert_message_full(&inbox, Some("Sinead Bhatt"), "incoming", booking, now - 86_400_000, true, 7, false, None);
        storage.insert_message_full(&inbox, Some("Amazon"), "incoming", kept, now - 86_400_000, true, 7, false, None);
        storage.insert_message_full(&inbox, Some("Old News"), "incoming", "From last month", now - 20 * 86_400_000, true, 6, false, None);
        storage.insert_mail_item(7, "Google Chrome", "delivery", "Amazon", "Shipped", kept, now - 86_400_000, None, None, None, None, None);
        // A chat is not mail.
        let chat = storage.upsert_conversation("WhatsApp", "w|x", "Adil", None, now);
        storage.insert_message_full(&chat, Some("Adil"), "incoming", "see you at 4", now - 3_600_000, true, 8, false, None);

        reclassify_after_rule_change(&storage);
        assert_eq!(storage.queued_job_count(crate::jobs::KIND_CLASSIFY_MAIL), 1, "one batch: the inbox's unkept row from this week");
        let payload: String = storage
            .conn_for_tests()
            .query_row("SELECT payload FROM jobs WHERE kind = ?1", [crate::jobs::KIND_CLASSIFY_MAIL], |r| r.get(0))
            .unwrap();
        assert!(payload.contains("Sinead Bhatt") && !payload.contains("Amazon") && !payload.contains("Old News") && !payload.contains("Adil"));

        // Once per rules version.
        reclassify_after_rule_change(&storage);
        assert_eq!(storage.queued_job_count(crate::jobs::KIND_CLASSIFY_MAIL), 1);
    }

    #[test]
    fn noon_and_midnight_read_right() {
        use chrono::{Local, TimeZone};
        let noon = parse_invitation("Invitation: Lunch @ Mon 19 Oct 2026 12pm - 1pm (IST)").unwrap();
        assert_eq!(noon.start_ts, Local.with_ymd_and_hms(2026, 10, 19, 12, 0, 0).unwrap().timestamp_millis());
        let midnight = parse_invitation("Invitation: Night sync @ Mon 19 Oct 2026 12:15am - 1am (IST)").unwrap();
        assert_eq!(midnight.start_ts, Local.with_ymd_and_hms(2026, 10, 19, 0, 15, 0).unwrap().timestamp_millis());
    }
}

export type MicrophoneStatus =
  | "not_determined"
  | "restricted"
  | "denied"
  | "authorized"
  | "unknown";

export interface Instruction {
  id: string;
  kind: "emphasize" | "ignore";
  text: string;
  created_at: number;
}

// §III.3 -- every figure computed from `daily_stats`, never a live scan of
// raw events/sessions (see `Storage::get_dashboard_stats`'s doc comment).
export interface StatTile {
  key: string;
  label: string;
  value: number;
  delta_pct: number | null;
  // 12 most recent days, oldest first -- last entry === `value`.
  sparkline: number[];
}

export interface DayActivity {
  date: string; // YYYY-MM-DD, local time
  minutes_by_kind: Record<string, number>;
}

export interface KindShare {
  kind: string;
  pct: number;
}

export interface DashboardStats {
  // "Time co-working this month" -- deliberately not framed as "time
  // saved": we only measure time spent, not any independent baseline of
  // what it would've taken without Jelly.
  coworking_minutes_this_month: number;
  coworking_delta_pct: number | null;
  tiles: StatTile[];
  // Last 7 days, oldest first.
  weekly_activity: DayActivity[];
  // Last 30 days, ranked by share descending.
  helped_most: KindShare[];
}

// Always "assisted" today -- nothing in the capture pipeline can verify a
// task was actually completed, so "completed" is never claimed (see
// `Storage::open_session`'s doc comment). Kept as a string, not a
// TS union of just "assisted", since a real "completed" value may exist
// once a real completion signal is built.
export type SessionStatus = "completed" | "assisted";

export interface Session {
  id: string;
  title: string;
  kind: string;
  source_app: string;
  started_at: number;
  duration_minutes: number;
  status: SessionStatus;
}

/// One stretch of one activity, however many apps it took -- the unit
/// Session History shows. See `episodes.rs` for why this is not a session.
export interface Episode {
  id: string;
  started_at: number;
  ended_at: number;
  duration_minutes: number;
  title: string;
  activity: "work" | "comms" | "meeting" | "leisure" | "admin" | "other";
  subject: string | null;
  apps: string[];
  summary: string | null;
  meeting_id: string | null;
}

/// A project-shaped node derived from episodes. See `storage::workstreams`.
export interface Workstream {
  id: string;
  title: string;
  status: "active" | "dormant";
  summary: string | null;
  first_seen_at: number;
  last_seen_at: number;
  minutes: number;
}

/// Something associated with a workstream, and how strongly right now.
export interface LinkedNode {
  id: string;
  label: string;
  strength: number;
  reinforced: number;
  last_seen_at: number;
}

// What forgetting one thing would do, itemised -- see `Storage::forget`.
// The same walk produces the preview and the deletion, so this is the
// record of what goes, not an estimate of it.
export interface ForgetGroup {
  label: string;
  /// At most a dozen, for the eye; `total` is the true count.
  items: string[];
  total: number;
}
export interface ForgetManifest {
  kind: string;
  id: string;
  title: string;
  removes: ForgetGroup[];
  unlinks: ForgetGroup[];
  stays: ForgetGroup[];
  applied: boolean;
}

export interface WorkstreamDetail {
  stream: Workstream;
  people: LinkedNode[];
  meetings: LinkedNode[];
  tasks: LinkedNode[];
  episodes: number;
}

/// A confirmed fact that may have quietly stopped being true.
export interface StaleFact {
  person_id: string;
  display_name: string;
  fact_type: string;
  value: string;
  last_seen_at: number;
}

/// The cached one-pager Jelly reads before every question. See `profile.rs`.
export interface ProfileView {
  text: string;
  generated_at: number;
  /** Headings of the sections the reader wrote themselves ("HOW TO HELP"). */
  edited: string[];
}

/// Procedural memory: how the reader does things (`procedural.rs`).
export type ProcedureKind = "routine" | "workflow" | "style" | "preference" | "lesson";

export interface ProcedureEvidence {
  stance: "for" | "against";
  source_kind: "episode" | "message" | "task" | "turn" | "instruction" | "draft" | "video_work" | "video_judged";
  source_id: string;
  person_id: string | null;
  excerpt: string;
  seen_at: number;
}

export interface ProcedureView {
  id: string;
  kind: ProcedureKind;
  /// An app, "jelly" for how Jelly should help, or "" for everywhere.
  scope: string;
  person_id: string | null;
  person: string | null;
  title: string;
  body: string;
  steps: string[];
  trigger: string;
  confidence: "tentative" | "confirmed" | "user_confirmed";
  status: "active" | "retired" | "rejected";
  origin: "learned" | "user";
  support: number;
  against: number;
  days_seen: number;
  uses: number;
  last_used_at: number | null;
  first_seen_at: number;
  last_seen_at: number;
  updated_at: number;
  retired_reason: string | null;
  examples: ProcedureEvidence[];
}

/// The portrait: measured days and reasoned traits (`portrait.rs`).
export interface PortraitProject {
  name: string;
  minutes: number;
  pct: number;
  days: number;
  of_days: number;
  day_pct: number;
  usual_time: string;
  late_minutes: number;
  longest_minutes: number;
  includes: string[];
}

export interface PortraitRhythm {
  usual_start: string;
  usual_end: string;
  minutes_per_day: number;
  by_hour: number[];
  peak: string;
  weekday_days: number;
  weekend_days: number;
  weekday_minutes_per_day: number;
  weekend_minutes_per_day: number;
}

export interface PortraitSnapshot {
  at: number;
  measured: { active_days: number; span_days: number; minutes: number; rhythm: PortraitRhythm };
  projects: PortraitProject[];
}

export type TraitKind = "rhythm" | "habit" | "drawn_to" | "chore" | "focus" | "relationship" | "say_vs_do" | "interest";

export interface PortraitTrait {
  id: string;
  kind: TraitKind;
  statement: string;
  detail: string;
  strength: "strong" | "moderate" | "weak";
  confidence: "inferred" | "user_confirmed";
  status: "active" | "rejected" | "retired";
  person_id: string | null;
  evidence: string[];
  times_seen: number;
  first_seen_at: number;
  last_seen_at: number;
}

export interface PortraitView {
  snapshot: PortraitSnapshot | null;
  traits: PortraitTrait[];
}

/// A value a world entity used to hold, and why it stopped.
export interface WorldEntityVersion {
  summary: string;
  status: string | null;
  reason: "observed" | "user_correction";
  held_from: number;
  replaced_at: number;
}

export interface ChatSummary {
  id: string;
  title: string;
  started_at: number;
  updated_at: number;
}

export interface SessionTurn {
  speaker: "user" | "jelly";
  text: string;
  created_at: number;
  sources: AnswerSource[];
}

/// Calendar and Mentions were removed for v1: neither earned its place in
/// a shipping nav. The co-working stats page went with them -- it reported
/// on Jelly rather than helping with anything -- but the API keys and
/// reasoning controls that lived inside it moved into Settings, which is
/// now the single home for everything configurable, Permissions included.
export type NavView = "today" | "tasks" | "mail" | "dream" | "meetings" | "notepad" | "studio" | "review" | "world" | "mind" | "sessions" | "settings" | "logs" | "training";

// Tasks (open-loops) engine -- see `storage.rs`'s `tasks` table and
// `tasks.rs`'s extraction pipeline. `source_event_id`/`source_session_id`
// are deliberately not part of the serialized shape (internal FK
// plumbing, same call `Event` already makes for `content_hash`/`simhash`).
export type TaskStatus = "open" | "snoozed" | "done" | "dismissed";
// "low" drives the Tasks view's "possibly a task" badge -- extraction is
// biased toward silence, but a low-confidence hit is still shown, not
// dropped, with its `reasoning` visible in the why-panel.
export type TaskConfidence = "high" | "low";

/// What Jelly can offer towards closing a task. The plan (`drafts`) is
/// what the sticky card opens with; `knows` -- facts with their sources --
/// is kept for the Tasks pane and the saved note, not printed on the card.
export interface Suggestion {
  /// A step or point's short title; a message's whole text; a fact.
  text: string;
  /// One sentence under the title. Empty for messages and facts.
  body: string;
  /// The source, or what makes it worth taking. Never shown on the card.
  why: string;
}

/// What a message draft was measured against (`your_voice.rs`).
export interface VoiceMatch {
  /// Each draft's "sounds like you", 0-100, in the card's order; null
  /// when it could not be measured.
  scores: (number | null)[];
  /// How many of their own messages the score is measured on.
  measured_on: number;
  /// "your messages to Rowan Harne on WhatsApp".
  where: string;
  /// A few of those messages, as they sent them.
  examples: string[];
  /// Phrases kept out because they never write them.
  kept_out: string[];
  /// What their edits to earlier drafts taught.
  learned: string[];
}

/// Settings › Your writing.
export interface WritingDraft {
  id: string;
  at: number;
  app: string;
  /// The chat, or "" when not known.
  thread: string;
  /// "talk" | "ask" | "reply_card" | "email" | "piece".
  purpose: string;
  /// What Jelly wrote before it was put in their voice (Talk and Ask).
  first_try: string | null;
  first_score: number | null;
  text: string;
  score: number | null;
  sent_text: string | null;
  outcome: "waiting" | "sent_as_is" | "edited" | "not_sent" | string;
  /// What their edit taught, when they changed it.
  learned: string[];
  /// A piece (purpose "piece"): "article", "post", "note"..., its title,
  /// the note it lives in, and how their edit of it scores.
  kind?: string | null;
  title?: string | null;
  note_id?: string | null;
  sent_score?: number | null;
}
export interface WritingLesson {
  id: string;
  kind: "rule" | "avoid";
  text: string;
  /// "Rowan Harne", "WhatsApp", or "" for everywhere.
  scope: string;
  count: number;
}
export interface WritingView {
  on: boolean;
  /// (sent, sent as drafted) in the last 30 days, and the 30 before.
  this_month: [number, number];
  last_month: [number, number];
  /// Average "sounds like you" of what was typed or offered, last 30 days.
  average: number | null;
  measured_on: number;
  drafts: WritingDraft[];
  lessons: WritingLesson[];
  /// The phrases Jelly keeps out, starter ones included.
  avoid: WritingLesson[];
}

/// How `TaskHelp.drafts` reads: numbered, bulleted, or quoted blocks.
export type HelpListKind = "steps" | "points" | "messages";

export interface TaskHelp {
  task_id: string;
  action: string;
  /// What the list holds — "ways to start" is not "help me start".
  drafts_label: string;
  /// One short line: the point.
  headline: string;
  /// One line leading into the list. Usually empty.
  intro: string;
  list_kind: HelpListKind;
  knows: Suggestion[];
  drafts: Suggestion[];
  /// Messages only: what the drafts were measured against.
  voice?: VoiceMatch | null;
}

/// A document the reader has been working on that matches an open task.
/// Surfaced on the card so the work is visible; it never closes the task
/// -- see `Storage::artifact_work_for_open_tasks` for why.
// Work in progress on an open task -- see `Storage::track_progress` for
// the signal ladder. `state` is in_progress | looks_finished | done.
/// One loop's state: worked out, never stored.
export interface LoopState {
  task_id: string;
  /** "stopped": its agent's coding job ended unfinished; not an approval. */
  state: "open" | "working" | "needs_ok" | "stopped" | "only_you" | "done";
  owner: string | null;
  why: string | null;
  /** The connected app (Cursor, Claude) whose record the state shows. */
  app: string | null;
  /** The agent's work came to nothing (the settle step's word): why. */
  did_not_finish?: string | null;
  /** When a coding job says the state: its card's state, and the job. */
  work?: WorkState | null;
  job_id?: string | null;
}

/** A work card's state, as the phone's cards say it (work_card.rs). */
export type WorkState = "working" | "plan" | "ready" | "stopped" | "empty";

export interface TaskProgress {
  task_id: string;
  artifact: string;
  tool: string;
  app_name: string;
  page_url: string | null;
  first_seen: number;
  last_seen: number;
  active_ms: number;
  sittings: number;
  saved_at: number | null;
  state: string;
  signal_kind: string | null;
  signal_evidence: string | null;
  signal_at: number | null;
  // The judge's one-line reason for a proposal, when there was one.
  signal_reason: string | null;
  // For a commit that advanced the task without finishing it: what is left.
  left_text: string | null;
}

export interface ArtifactWork {
  task_id: string;
  artifact: string;
  tool: string;
  app_name: string;
  first_seen: number;
  last_seen: number;
  active_ms: number;
}

export interface Task {
  id: string;
  description: string;
  source_app_name: string;
  source_window_title: string | null;
  // Which chat service a browser-captured task actually came from
  // ("Slack", "Discord", "Telegram", "WhatsApp", ...), resolved from the
  // page's own URL -- `null` for a native app (no ambiguity) or a
  // browser tab whose URL wasn't captured. `source_app_name` for any of
  // these is just the browser itself ("Arc") and can't tell them apart --
  // see `Task::source_site`'s doc comment in storage.rs.
  source_site: string | null;
  source_snippet: string;
  // The specific real message the extractor cited and verified, when it
  // found one -- `null` for tasks extracted before this existed, or from
  // the legacy response shape that never had a citation field. The
  // why-panel prefers this over `source_snippet` (the entire captured
  // window) when present.
  source_line: string | null;
  // Only ever set by `tasks.rs`'s deterministic Rust-side date parser --
  // never the model's own arithmetic. `null` means "no deadline mentioned"
  // in the UI even when `deadline_label` has text, if the label couldn't
  // be confidently parsed.
  deadline_ts: number | null;
  deadline_label: string | null;
  status: TaskStatus;
  confidence: TaskConfidence;
  reasoning: string | null;
  created_at: number;
  snoozed_until: number | null;
  last_reminded_at: number | null;
  reminder_count: number;
  /** "auto" when Jelly closed it from later messages (v8.4); null otherwise. */
  completed_by: string | null;
  completion_evidence: string | null;
  // The model's own plain-English restatement of what it concluded --
  // "Adil has agreed to check your updates later" -- next to the raw
  // quoted `completion_evidence` ("Main sab read karunga"). `null` for the
  // deterministic withdrawal shortcut, a manual close, or a task closed
  // before this existed.
  completion_understanding: string | null;
  /** "task" = a commitment; "reply" = a message that needs an answer. */
  kind: "task" | "reply" | string;
  /** True when a `"task"` row also stands for an unanswered reply, because one
   *  message produced both and they were merged into one card. Replying in the
   *  thread closes it just as it would a plain reply item. */
  also_needs_reply: boolean;
  /// Software work, so it can be handed to a coding agent. `null` until
  /// Jelly has judged it.
  is_dev: boolean | null;
  contact: string | null;
  completed_at: number | null;
  // The id of the most recently *closed* reply/follow-up task for this
  // same contact+thread at the moment this one opened, when there is one
  // -- `null` for the first exchange with a contact, and for tasks from
  // before this existed. Lets the UI show this as a continuation of an
  // ongoing thread instead of an unrelated first-ever ask.
  continues_task_id: string | null;
}

// Whether Jelly may read commits to tell when coding work is done, and
// which folders it would read. `state` is unasked | on | off.
export interface GitWatch {
  state: "unasked" | "on" | "off";
  folders: string[];
  macos_prompt: boolean;
}

/// The meeting helper (`meeting_helper.rs`): one card at a time, and
/// where the helper stands.
export type HelperMode = "quiet" | "subtle" | "active";
export interface HelperCard {
  kind: "recall" | "verify" | "answer" | "pushback" | "prep" | string;
  title: string;
  body: string;
  say: string | null;
  sources: string[];
  confidence: number;
  at: number;
  /// Which card this is, so a streamed live answer updates in place.
  id?: string;
  /// Still being written.
  streaming?: boolean;
  /// What the card calls itself when the kind alone does not ("Recap").
  label?: string;
}
/// The preparation for a meeting to come (`storage::MeetingPrep`).
export interface PrepQuestion {
  question: string;
  answer: string | null;
}
export interface Prediction {
  point: string;
  why: string;
  source: string;
  say: string | null;
}
export interface MeetingPrep {
  task_id: string;
  code: string | null;
  participants: string[];
  agenda: string;
  questions: PrepQuestion[];
  predictions: Prediction[];
  thin: boolean;
  meeting_at: number | null;
  updated_at: number;
  /// One sentence on the last exchange with them, with when and where.
  last_time: string | null;
  /// Points the reader said will not come up.
  dropped: string[];
}

/// A meeting to come, from an open join-task or a commitment to a call.
/// One thing Jelly was asked to write down, out loud or typed.
///
/// Its own row rather than a task: a note is something to keep, not
/// something to do, and putting it in `tasks` would put it in Open Loops
/// where nothing would ever close it.
/// One call's helper cards, kept after the call (`helper_cards`).
export interface HelperHistoryMeeting {
  note_id: string;
  service: string;
  started_at: number;
  ended_at: number | null;
  participants: string[];
  cards: HelperHistoryCard[];
}

export interface HelperHistoryCard {
  kind: string;
  /// "Fact-check", "You asked", "Live answer"; empty for memory cards.
  label: string;
  title: string;
  body: string;
  say: string | null;
  sources: string[];
  confidence: number;
  at: number;
}

/// The file handed to a coding agent (`dev_export.rs`).
export interface DevExport {
  path: string;
  count: number;
  body: string;
}

export interface JellyNote {
  id: string;
  title: string;
  body: string;
  /// "spoken" or "typed" — which way the reader asked Jelly for it — or
  /// "written" when the reader wrote the note themselves.
  origin: string;
  session_id: string | null;
  created_at: number;
  /// When the reader last edited it; null if never.
  edited_at: number | null;
  /// A piece Jelly wrote for them: how much it sounds like them.
  voice?: VoiceMatch | null;
  /// A piece Jelly wrote: "script", "post", "email", ... as the writer named it.
  kind?: string | null;
  /// Who or where a piece is for ("Sinead", "X"), when the writer said.
  for_whom?: string | null;
}

/// One line of a note's "Change this note" chat.
export interface NoteTurn {
  speaker: string;
  text: string;
  at: number;
}

/// What one ask in that chat left: the note now, and the whole chat.
export interface NoteChanged {
  note: JellyNote;
  turns: NoteTurn[];
  changed: boolean;
}

/// One kind of thing the scrubber catches, and how often it has.
export interface RedactionKind {
  label: string;
  count: number;
  last_at: number;
  app_count: number;
}

/// One thing taken out. There is no field for the value, by design.
export interface RedactionEvent {
  label: string;
  app_name: string;
  created_at: number;
}

/// What Jelly protected: what was scrubbed, and what it refused to look
/// at. Never the values — a privacy log that keeps the secret is not one.
export interface ProtectedReport {
  kinds: RedactionKind[];
  recent: RedactionEvent[];
  blind_events: BlindEvent[];
  /// Captures taken in the same window, so the numbers have a denominator.
  events_in_window: number;
  since: number;
}

/** Something that happened away from the Mac, asked about in the menu-bar
 *  inbox (`checkin.rs`). */
export interface CheckIn {
  task_id: string;
  description: string;
  question: string;
  nudge: string;
  when: number | null;
  app: string;
  contact: string | null;
  state: string;
  /// A loop with no date that belonged to one moment ("call Arnav when you
  /// are downstairs"): ask whether it happened, not how it went. `when` is
  /// the moment's time.
  moment: boolean;
  /// The words the loop stands on.
  quote: string | null;
}

/** What the reader's line means, shown before anything is saved. */
export interface CheckInProposal {
  outcome: "happened" | "moved" | "off" | "unclear";
  moved_to: string | null;
  moved_ts: number | null;
  done: { task_id: string; description: string; quote: string }[];
  new: { text: string; whose: string; due: string | null; due_ts: number | null; quote: string }[];
  /// The next step worth drafting (`next_step.rs`): what Jelly is asked, the
  /// button's words, and its row for the reader's feedback.
  offer: string | null;
  offer_label?: string | null;
  offer_id?: string | null;
  /// What Jelly still needs to know before it saves anything, in its own
  /// words ("When is it now?"); null when nothing is missing.
  ask?: string | null;
}

/** An answer read and saved at once (`checkin_answer`). saved=false: the
 *  line was unclear and nothing changed. created: ids of loops it made.
 *  undo_until: ms until which `checkin_undo` takes it back. */
export interface CheckInAnswered extends CheckInProposal {
  saved: boolean;
  created: string[];
  undo_until: number | null;
}

export interface UpcomingMeeting {
  task_id: string;
  description: string;
  contact: string | null;
  when: number | null;
  code: string | null;
  last_time: string | null;
  app_name: string | null;
  /// The line that made this a meeting, without the link.
  proposal: string | null;
  prep: MeetingPrep | null;
}

export interface HelperState {
  on: boolean;
  quiet: boolean;
  mode: HelperMode | string;
  agenda: string;
  participants: string[];
  cards_shown: number;
  thinks: number;
}

/** Mail triage (v9) -- see `storage::MailItem`'s doc comment for the full lifecycle. */
export type MailItemState = "pending" | "seen" | "kept" | "remind_pending" | "promoted" | "dismissed" | "archived" | "resolved";
export type MailCategory = "security" | "billing" | "delivery" | "event" | "work";

export interface MailItem {
  id: string;
  /// A human wrote this, not a machine. Gates every surface that says the
  /// reader owes an answer — an OTP, a shipping update and a statement are
  /// all mail, and none of them is waiting on a reply.
  from_person: boolean;
  app_name: string;
  account_id: string | null;
  category: MailCategory | string;
  sender: string;
  summary: string;
  raw_excerpt: string;
  created_at: number;
  seen_at: number | null;
  state: MailItemState | string;
  remind_at: number | null;
  resolved_at: number | null;
  resolved_reason: string | null;
  promoted_task_id: string | null;
  // The event's own parsed timestamp, `category === "event"` rows only --
  // `null` when the phrase didn't parse (never auto-expires, same as
  // security) or the row isn't an event. See `Storage::MailItem`'s doc
  // comment in storage.rs.
  event_ts: number | null;
  // The web app this item really came from ("Gmail", "Outlook", ...) --
  // `null` for a native mail app or an unrecognized browser tab. See
  // `Storage::MailItem`'s doc comment in storage.rs.
  site: string | null;
}

/** One engine's token totals over a window (see usage.rs). */
export interface UsageBucket {
  input_tokens: number;
  output_tokens: number;
  calls: number;
}

export interface PurposeUsage {
  purpose: string;
  engine: string;
  input_tokens: number;
  output_tokens: number;
  calls: number;
}

/** The token ledger: real cloud spend, and what local models saved. */
export interface UsageSummary {
  today_cloud: UsageBucket;
  today_local: UsageBucket;
  month_cloud: UsageBucket;
  month_local: UsageBucket;
  cloud_cost_today_usd: number;
  cloud_cost_month_usd: number;
  saved_today_usd: number;
  saved_month_usd: number;
  by_purpose_month: PurposeUsage[];
}

/** What actually answered the last reasoning call -- not just what the toggle intends. */
export interface LastBackend {
  engine: "cloud" | "local" | string;
  model: string;
  purpose: string;
  at_epoch_ms: number;
}

/** One routed voice turn (Phase 1: the understanding layer). */
/// One capture (or attached file, `event_id` 0) an answer was based on.
export interface AnswerSource {
  event_id: number;
  app: string;
  title: string | null;
  ts: number;
  /** The Drive file or Gmail thread in the user's own Google account. */
  url?: string;
}

export interface ChatAttachment {
  name: string;
  text: string;
}

export interface RoutedAnswer {
  kind: "tasks" | "chat" | "prose" | "noise" | string;
  summary: TaskSummaryResponse | null;
  answer: string | null;
  sources: AnswerSource[];
}

// One entry in Layer 2's unified review queue -- everything the deterministic
// core's own self-checks flagged as worth a human's second look, from three
// distinct collectors: an undone auto-completion (`resolution.rs`'s
// `reopen_task`), a dismissal the model's own retrospective classifier
// thinks was actually a real task (`tasks::classify_dismissal_now`), or a
// resolution the adversarial local-model audit disputes
// (`resolution::audit_resolution_now`). See `Storage::log_review_signal`'s
// doc comment for the exact `kind` strings.
export interface ReviewSignal {
  id: string;
  kind: "undone_completion" | "dismissed_error" | "disputed_resolution" | string;
  task_id: string;
  description: string;
  evidence: string | null;
  source_app_name: string | null;
  source_window_title: string | null;
  reasoning: string | null;
  created_at: number;
  reviewed: boolean;
  // Which of two self-checks the human confirmed was actually wrong --
  // see `Storage::mark_review_signal_reviewed`'s doc comment. `null` until
  // reviewed (except `undone_completion`, born `true` -- Undo already is
  // the verdict). `true` = the flag was right, a real mistake; `false` =
  // the flag itself was wrong, the original action was fine.
  confirmed: boolean | null;
}

/** One belief in Jelly's world model (intelligence Layer 1). */
export interface WorldEntity {
  name: string;
  kind: "person" | "project" | "org" | "thing" | string;
  summary: string;
  status: string | null;
  updated_at: number;
  /** Relation on record for the linked person, when there is one and it
   * isn't tentative or contested. */
  relation: string | null;
  /** The reader wrote or edited it; Jelly never writes over it. */
  user_written: boolean;
  /** Where it was learned ("WhatsApp", "Another AI app", "You"). */
  source_app: string | null;
}

/** One line a fact was actually learned from — one per distinct
 * conversation, the same unit `observation_count` counts. */
export interface FactObservation {
  app_name: string | null;
  excerpt: string | null;
  seen_at: number;
}

/** One relation candidate Jelly has inferred or the user has confirmed --
 * a person can have several, ranked by confidence. */
export interface RelationCandidate {
  value: string;
  confidence: "tentative" | "confirmed" | "user_confirmed";
  observation_count: number;
  /** Empty for a relation you stated directly — that isn't an observation. */
  evidence: FactObservation[];
}

/** One known person, for the People verification view (persona-context
 * phase, stage P) -- what Jelly currently believes about them and every
 * app/raw-name alias resolution has linked to them so far. */
export interface PersonSummary {
  person_id: string;
  display_name: string;
  relations: RelationCandidate[];
  /** Role / employer / works_on etc., grouped by fact type. */
  other_facts: [string, RelationCandidate[]][];
  context_blurb: string | null;
  aliases: [string, string][];
  last_interaction_ts: number | null;
  /** Two or more corroborated relations disagree and nothing from you
   * settles it. While true, reasoning is told nothing about how this
   * person relates to you. */
  relation_conflict: boolean;
  /** Other people whose name plausibly collides with this one. Merge is
   * only ever offered when this is non-empty. */
  possible_duplicates: [string, string][];
  /// Distinct (chat, day) exchanges with them.
  conversation_count: number;
}

export interface TaskSummaryResponse {
  open_count: number;
  overdue_count: number;
  tasks: Task[];
}

// Real, synchronous feedback from a manual "Scan now" -- see
// `tasks::ExtractionScanResult`'s doc comment for why every field here
// matters: collapsing "Ollama unreachable" / "nothing to scan" / "scanned
// but found nothing" into a single silent no-op was the reason this
// feature was nearly impossible to debug live.
export interface ExtractionScanResult {
  /** Renamed from `ollama_available` 2026-09-12 — there is no local
   *  backend any more; this means a reasoning backend is configured. */
  backend_available: boolean;
  /** Ollama model that answered; null when Ollama runs but has no model pulled. */
  model: string | null;
  events_scanned: number;
  batches_processed: number;
  tasks_found: number;
  /** Batches whose model call failed; the scan stops at the first one. */
  errors: number;
}

export interface CaptureLogEvent {
  ts_ms: number;
  app_name: string;
  /** "ax-bg" = read from a window that was NOT frontmost (v8 background capture). */
  source: "ax" | "ax-bg" | "file" | "ocr" | "notification";
  node_count: number;
  fragment_count: number;
  char_count: number;
  redaction_count: number;
  latency_ms: number;
  preview: string[];
  // Complete post-scrub text this entry represents -- `preview` is capped
  // to 6 lines/140 chars for the collapsed row; this backs the Activity
  // Log's "show full entry" expand affordance.
  full_text: string;
  // Only known once persisted (§2.4 near-dup merge count) -- undefined for
  // a live `capture-log` event, populated when loaded from `list_events`.
  recapture_count?: number;
  // The specific contact/channel this tick resolved as open (WhatsApp's
  // "Messages in chat with X", a channel header, a composer placeholder)
  // -- not the OS window title, which for a native app is typically just
  // the app's own name. Live-only: undefined for a `list_events`-derived
  // row, since this signal only ever exists at capture time.
  thread_title?: string | null;
  // The web app this capture is really showing ("Gmail", "Google
  // Calendar", ...), resolved from the window title -- same
  // persisted-only shape as `recapture_count`: undefined for a live
  // `capture-log` event (its own Rust struct has no window title to
  // resolve from yet), populated when loaded from `list_events`.
  site?: string | null;
}

export interface WatchingEvent {
  app_name: string;
}

export type GuardState = "off" | "active" | "blinded" | "paused";

/// Notch surface mode setting -- "auto" grows out of the notch when the
/// screen has one and floats under the menu bar otherwise.
export type NotchMode = "auto" | "floating" | "off";

/// Resolved layout of the notch surface (see `notch.rs`).
export interface NotchLayout {
  mode: "notch" | "floating" | "off";
  has_notch: boolean;
  notch_width: number;
  notch_height: number;
  menu_bar_height: number;
  width: number;
  height: number;
  panel_width: number;
  wing_width: number;
  panel_top: number;
}

export interface GuardStateEvent {
  state: GuardState;
  reason: string | null;
}

export interface BlindEvent {
  trigger_type: string;
  detail: string;
  created_at: number;
}

// Voice overlay -- `speech.rs` emits these directly (Tauri events, not a
// command's return value, since transcription streams over time rather
// than resolving once).
export interface VoiceTranscriptEvent {
  text: string;
  is_final: boolean;
}

export interface VoiceErrorEvent {
  message: string;
}

export interface AskResponse {
  answer: string;
  sources: PersistedEvent[];
  // "reflex" (fast, on-device) | "deliberation" (bigger local model,
  // escalated to when Reflex couldn't answer) | "none" (no context found).
  model: string;
}

export interface PersistedEvent {
  id: number;
  ts_utc: number;
  app_name: string;
  bundle_id: string | null;
  window_title: string | null;
  source_type: "ax" | "file" | "ocr";
  content: string;
  char_count: number;
  redaction_count: number;
  salience_score: number | null;
  recapture_count: number;
  // The web app a browser capture is really showing ("Gmail", "Google
  // Calendar", ...), resolved from `window_title` -- `null` for a native
  // app or an unrecognized browser tab. See `Storage::Event`'s doc
  // comment in storage.rs.
  site: string | null;
}

/** One row of `get_pipeline_stats`: queue depth by job kind and status. */
export interface PipelineStat {
  kind: string;
  status: "queued" | "running" | "done" | "failed" | string;
  count: number;
  oldest_created_at: number | null;
}

/** v8.3 structured memory -- one thread per app + window/chat title. */
export interface Mention {
  id: number;
  sender: string | null;
  text: string;
  ts_utc: number;
  conversation_title: string;
  app_name: string;
  is_group: boolean;
  // The web app this mention really came from ("WhatsApp", "Gmail", ...),
  // same resolver `Task.source_site` already uses -- `null` for a native
  // app or an unrecognized browser tab.
  site: string | null;
}

export interface Conversation {
  id: string;
  app_name: string;
  thread_key: string;
  title: string;
  url: string | null;
  message_count: number;
  last_message_at: number;
  // When the real open-chat view (not just a sidebar "latest message"
  // preview row) was last captured -- null if never. See
  // `mark_conversation_opened` in storage.rs. Distinct from
  // `last_message_at`, which an unopened sidebar preview can still advance.
  last_opened_at: number | null;
}

export interface Message {
  id: number;
  conversation_id: string;
  sender: string | null;
  direction: "incoming" | "outgoing" | "unknown" | string;
  text: string;
  ts_utc: number;
  source_event_id: number | null;
  // The text of the message this one quotes, when it's a reply -- null for
  // an ordinary message. See `conversations::ParsedMessage::reply_to_text`.
  reply_to_text: string | null;
}

// The Training view's payload. Mirrors `storage::TrainingOverview`.
//
// `humanRows` and `distilledRows` are separate on purpose: human
// corrections are ground truth and may form an eval set, model-audited
// rows may only teach a smaller model. One combined total would hide the
// distinction the whole pipeline rests on.
export type TrainingCount = { kind: string; label_source: string; rows: number };
/// Accuracy on the held-out split. `right + wrong` is the scored
/// denominator; a rate is only meaningful when `right > 0` (see
/// `storage::TrainingAccuracy`).
export type TrainingAccuracy = {
  kind: string;
  right: number;
  wrong: number;
  eval_rows: number;
};
export type ReviewSignalCount = { kind: string; total: number; reviewed: number };
export type TrainingExampleRow = {
  id: number;
  kind: string;
  label_source: string;
  app_name: string | null;
  provenance: string | null;
  created_at: number;
  input_preview: string;
  model_output: string | null;
  label_preview: string;
};
export type TrainingOverview = {
  counts: TrainingCount[];
  accuracy: TrainingAccuracy[];
  review_signals: ReviewSignalCount[];
  recent: TrainingExampleRow[];
  human_rows: number;
  distilled_rows: number;
};


/// What each app contributes to the captured memory, and whether the
/// reader has excluded it. Mirrors `commands::CaptureSources`.
export type CaptureShare = {
  app_name: string;
  events: number;
  share_percent: number;
  excluded: boolean;
};

export type CaptureSources = {
  excluded: string[];
  /// When each excluded app was excluded (ms), for "Excluded by you on …".
  excluded_since: Record<string, number>;
  apps: CaptureShare[];
};

/// One request that left the Mac (Settings > Privacy, "What left your
/// Mac"). Mirrors `storage::EgressRow`; the body is fetched on its own.
export type EgressRow = {
  id: number;
  at: number;
  purpose: string;
  label: string;
  destination: string;
  kind: "text" | "audio";
  chars: number;
  seconds: number;
};

export type EgressSummary = { requests: number; chars: number; seconds: number };


/// The read-only MCP surface (Phase 5.1). Off by default -- it is a way
/// for data to leave a machine whose promise is that it doesn't.
export type McpStatus = {
  running: boolean;
  socket_path: string;
  policy: string;
  relay_path: string;
};

export type ExportPolicyName = "minimal" | "standard" | "full";

/// Something Jelly proposed doing for the user, waiting on their confirm
/// (`actions.rs`).
export type PendingAction = {
  id: string;
  session_id: string | null;
  kind: "slides" | "deck_update" | "doc" | "sheet" | "event" | "event_move" | "event_cancel" | "email" | "message" | "connector" | "agent_message" | "send_message" | "make_agent" | "stop_agent";
  title: string;
  preview: string;
  created_at: number;
  /// "limit": the plan's decks-and-documents allowance is used up.
  state: "proposed" | "running" | "done" | "cancelled" | "failed" | "limit";
  result: string | null;
  link: string | null;
  /// The thing itself, as it will be made (the side panel draws and edits it).
  payload: unknown;
  /// Jelly got it ready without being asked (`initiative.rs`): "Not needed"
  /// stands for Cancel.
  unasked?: boolean;
  /// The yes card's words (`actions.rs::card_for`).
  card?: YesCardWords;
  /// What was shown, sealed: the press sends it back (`approve_action`).
  seal?: string;
  /// Proposed in Talk: its card shows in the Talk panel.
  talk?: boolean;
};

/// The yes card under an answer (board "Ask Jelly yes card", option A).
export type YesCardWords = {
  app: string;
  /// A picture under public/brand/apps ("linear"); "jelly" is the app's own logo.
  icon: string | null;
  line: string;
  fields: { label: string; value: string }[];
  reach: string;
  sends: boolean;
  verb: string;
  doing: string;
  done: string;
  not_done: string;
  failed: string;
  open: string | null;
};

/// One next step Jelly offers after an answer or the brief (`offers.rs`).
/// A choice's `ask` is what Jelly is then asked; null is
/// "Not now".
export type OfferChoice = {
  label: string;
  ask: string | null;
  /// Phase 2 (2026-10-30): a yes starts one of their agents on this work.
  agent?: { text: string; kind: string } | null;
  /// Opens the draft Jelly already made.
  open_chat?: string;
  /// Puts that ready draft off until `later_until` ("Remind me Friday").
  ready_later?: string;
  later_until?: number;
};
/// `id` is the offer's row for the reader's feedback (empty for an offer
/// about a ready draft); `kind` is what a tap makes.
export type Offer = { id: string; kind: string; person: string | null; moment: string; why: string; question: string; choices: OfferChoice[] };

/// Something Jelly got ready unasked (`initiative.rs`).
export type ReadyQuote = { who: string; text: string };
export type ReadyItem = {
  id: string;
  kind: "followup" | "nudge" | "brief" | "clash" | "video";
  title: string;
  why: string;
  source: string;
  contact: string | null;
  chat_id: string | null;
  quotes: ReadyQuote[];
  state: string;
  later_until: number | null;
  created_at: number;
};

/// The home screen's suggestions and today's calendar (`home.rs`).
export type HomeSuggestion = { ask: string; why: string; source: string };
export type CalendarItem = { id: string; title: string; start_ms: number; end_ms: number; all_day: boolean; with: string[]; link: string | null };
export type HomeFeed = { suggestions: HomeSuggestion[]; calendar_today: CalendarItem[] };

/// The Google apps connector (`google_sync.rs`).
export type GoogleAppKey = "gmail" | "calendar" | "contacts" | "drive";
export type GoogleAppState = { granted: boolean; ok: string | null; error: string | null; at: number | null };
/// Jelly on iMessage, as the Worker reports it (`/v1/line/status`) plus
/// what this Mac knows (`line.rs`).
export interface LineStatus {
  /// False when the reader is not signed in: there is no line to link.
  signed_in: boolean;
  /// False until the Worker has its wrap key.
  configured: boolean;
  /// False while there is no Linq key: no phone can reach Jelly yet.
  carrier: boolean;
  /// Jelly's number, E.164 ("" when unknown).
  number: string;
  state: "none" | "pending" | "linked";
  /// "JELLY-XXXX" while pending.
  code: string | null;
  phone_masked: string | null;
  linked_at: string | null;
  messages: number;
  /// The Worker's view: this Mac's socket is open at the line.
  mac_online: boolean;
  /// The cloud copy: when it was last written and which tables are there.
  synced_at: string | null;
  synced: string[];
  /// The sites the reader signed in to once.
  logins: { site: string; signed_in_at: string; last_used_at: string | null }[];
  /// The task running now, as the line reports it.
  task: LineTask | null;
  /// The agent's own address.
  agent_email: string | null;
  /// The card Jelly may pay with: brand, last four, caps in minor units.
  cards: LineCard[];
  /// This Mac: the "while my Mac is off" switch, the last sync's counts, when.
  cloud_on: boolean;
  counts: { profile: boolean; people: number; loops: number; meetings: number; notes: number; procedures: number };
  last_sync_ms: number | null;
  socket_open: boolean;
}

/// The cloud copy (cloud_copy.rs): the switch, whether the plan allows it,
/// when it last went up and how much of each part.
export interface CloudCopyStatus {
  on: boolean;
  allowed: boolean;
  last_sync_ms: number | null;
  counts: {
    profile: boolean; people: number; loops: number; meetings: number; notes: number; procedures: number;
    phone_tasks: number; workstreams: number; skills: number;
  };
}

/// One record in the cloud, opened on this Mac: a part's text or one skill.
export interface CloudRecord {
  key: string;
  title: string;
  when: string;
  group: string;
  from: string;
  text: string;
  synced_at: string;
}

/// One section of "What's in the cloud".
export interface CloudSection {
  key: "about" | "people" | "tasks" | "context" | "skills";
  title: string;
  records: CloudRecord[];
}

export interface LineCard {
  id: string;
  brand: string;
  last4: string;
  cap_purchase: number;
  cap_month: number;
  currency: string;
  added_at: string;
}

/// A task the line ran, with its receipt opened on this Mac.
export interface LineTaskRow {
  id: string;
  state: string;
  title: string;
  site: string | null;
  step: number;
  steps: { at: string; what: string }[];
  started_at: string;
  ended_at: string | null;
  outcome: string | null;
  pages: number;
  receipt: { amount_minor: number; currency: string; at: string; merchant: string; summary: string; order_id: string | null } | null;
}

/// An agent with its own computer.
export interface Agent {
  id: string;
  name: string;
  /// The default agent, "Jelly": listed first, drawn with the
  /// logo, renamed but never removed. Set by `api.agentsList`.
  is_default?: boolean;
  mark: string;
  may_google: boolean;
  may_inbox: boolean;
  may_card: boolean;
  may_memory: boolean;
  agent_email: string | null;
  state: "idle" | "working" | "waiting" | "paused";
  last_line: string | null;
  last_at: string | null;
  created_at: string;
  updated_at: string;
  brief: string;
}

export interface AgentTurn {
  id: string;
  role: "user" | "agent";
  text: string;
  chips?: { label: string; value: string }[];
  card?: AgentCard | null;
  /// A picture of the page at a step, fetched with agentShot.
  image?: { task_id: string; step: number } | null;
  /// A progress line from the browser, folded into a step list.
  step?: boolean;
  /// A list job's mark on a step line.
  mark?: "ok" | "warn" | "now";
  /// The agent's first line while it thinks: not its answer (2026-10-15).
  ack?: boolean;
  at: string;
}

/// What an agent's turn can show besides its words.
export type AgentCard =
  | { kind: "computer"; title: string; sub: string; status: "working" | "waiting" | "done" | "failed" }
  /// `answered` with `answered_by: "page"`: the page showed what the agent
  /// waited for, so the card folds without the person's answer.
  | { kind: "question"; title: string; sub?: string; answered?: string; answered_by?: "page" }
  /// A service's connector offered in the chat.
  | { kind: "connector"; name: string; url: string; host: string }
  | { kind: "secure_form"; form_id: string; title: string; label: string; field: "phone" | "code" | "password" | "email" | "text"; site: string; state: "open" | "submitted" }
  | { kind: "identity"; name: string; brief: string }
  | { kind: "result"; title: string; site: string; facts: { label: string; value: string }[]; order_id?: string }
  | { kind: "report"; title: string; text: string }
  | { kind: "routine"; id: string; label: string; every: string; next: string | null; state: "set" | "removed" }
  /// Something happened to the agent's work, posted on its own.
  | { kind: "event"; title: string; who: string; where: string; when: string; quote?: string; why?: string; question?: string; notify: boolean }
  /// A coding job on this Mac (coding.rs), rewritten in place.
  | CodingCardData
  | ImageCardData;

/// An image an agent kept in its Library.
export interface ImageCardData {
  kind: "image";
  item_id: string;
  name: string;
  mime: string;
  bytes: number;
  /// web | stock | page | ai | ai_polished | layout | download
  source: string;
  purpose: string;
  credit: string | null;
  licence: string | null;
  page: string | null;
  source_url: string | null;
  prompt: string | null;
  /// "24 of 100 AI images this month", for an AI image.
  meter: string | null;
}

/// Where a file an agent kept came from and what it was for.
export interface LibraryAbout {
  source: string;
  purpose?: string;
  source_url?: string | null;
  page?: string | null;
  credit?: string | null;
  licence?: string | null;
  prompt?: string | null;
}

export type CodingState = "waiting" | "planned" | "starting" | "working" | "review" | "pushing" | "pushed" | "failed" | "stopped" | "discarded";

export interface CodingCardData {
  kind: "coding";
  job_id: string;
  tool: "claude" | "codex";
  folder: string;
  branch: string | null;
  state: CodingState;
  steps: { at: string; text: string }[];
  step_count: number;
  summary: string | null;
  files: number;
  plus: number;
  minus: number;
  seconds: number | null;
  url: string | null;
  error: string | null;
  /// The saved version the job started from, and the files the person's
  /// copy had changed and not committed (the job cannot see them).
  base?: { sha: string; subject: string; uncommitted: number } | null;
  /// The pictures the job made, by their names in the agent's Library.
  pictures?: string[];
  /// Jelly's own check of the finished change (coding.rs review).
  check?: { verdict: "ready" | "fix"; notes: string[]; fix: string | null } | null;
  /// The card's words for the person (coding.rs `Present`), once written.
  present?: CodingPresent | null;
  /// The plan agreed before it starts (job_trust.rs):
  /// `waiting` while it waits for their OK.
  plan?: CodingPlan | null;
}

export interface CodingPlan {
  asked: string;
  change: string;
  untouched: string;
  done_means: string[];
  projects: string[];
  missing: string[];
  waiting: boolean;
}

/// A finished job's card in the person's words: when the work is about a
/// picture it shows the picture, not talk about code. Pictures first when
/// `visual`, the tool's notes under Details.
export interface CodingPresent {
  visual: boolean;
  title: string;
  summary: string;
  made_with: string;
  pictures: string[];
  asked: boolean;
  /// Proof, not code (the trust plan): the checks it ran, each "done means"
  /// met or not, and screenshots of what it changed (Library names).
  checks?: { name: string; passed: boolean }[];
  done?: { text: string; met: boolean; how: string }[];
  shots?: string[];
  /// Things Jelly found and had fixed before showing it.
  fixed?: number;
}

/// The Code tab's view of the agent's latest coding job.
export interface CodingJobView extends CodingCardData {
  task: string;
  log: string[];
  all_steps: { at: string; text: string }[];
  file_list: { path: string; plus: number; minus: number }[];
  diff: string | null;
  started_at: string;
  updated_at: string;
}

/// Connect apps › Coding: the tools on this Mac and the folders agents may use.
export interface CodingStatus {
  tools: {
    id: string;
    name: string;
    found: boolean;
    version: string | null;
    /// Signed in to the tool's own account (`claude auth status`,
    /// `codex login status`); null when it couldn't be told.
    signed_in?: boolean | null;
    /// Whose plan it runs on, in words ("Claude", "ChatGPT").
    plan?: string | null;
    /// The official install and sign-in commands, shown to copy.
    install?: string | null;
    sign_in?: string | null;
  }[];
  folders: { name: string; path: string }[];
  /// Cloud coding services: what each needs, how it works, and
  /// whether it is connected, with the repositories it may use.
  cloud?: { id: string; name: string; needs: string; how: string; connected: boolean; account?: string | null; plan?: string | null; repos?: string[]; setup?: string | null }[];
}

/// Where connecting a cloud coding service stands (cloud_coding.rs).
export interface CloudConnect {
  state: "code" | "waiting" | "connected" | "paste" | "terminal" | "env" | "install" | "expired" | "denied";
  user_code?: string | null;
  verification_uri?: string | null;
  account?: string | null;
  command?: string | null;
  text?: string | null;
}

/// Coding in one step (coding_place.rs): GitHub, the tool Jelly
/// codes with, and the repositories it may work on, each with where its
/// jobs run now.
export interface CodingRepoRow {
  name: string;
  pushed_at: string | null;
  ticked: boolean;
  folder: string | null;
  where: "cloud" | "mac" | "";
  newest_here: boolean;
  unreachable: boolean;
}

export interface CodingView {
  github: string | null;
  github_connected: boolean;
  coder: string;
  coder_name: string;
  coder_line: string;
  choices: { id: string; name: string; ready: boolean; needs: string | null }[];
  repos: CodingRepoRow[];
  other_folders: { name: string; path: string }[];
}

/// Where a coding job ran, and the one line its card says why.
export interface CodingJobPlace {
  where: "cloud" | "mac";
  why: string;
}

/// A coding job waiting for GitHub to be connected, in its agent's chat.
export interface CodingPending {
  agent_id: string;
  job_id: string;
  tool: string;
  folder: string;
  task: string;
}

/// What the person chose in Connect a coding tool (coding_setup.rs).
export interface CodingSetupState {
  done: boolean;
  where: "mac" | "cloud" | "";
  tool: string | null;
  cloud: string | null;
  repos: string[];
}

export type AgentChip = { label: string; value: string };

/// What an agent follows and when it speaks up (`agent_watch.rs`).
export interface AgentFollows {
  people: { name: string; site: string; profile?: string | null; did: string; at: string }[];
  settings: { reply: boolean; meeting: boolean; routine: boolean; clips?: boolean };
  /// New clips are brought to this agent: its Watching list
  /// shows the "New clips arrive" row.
  clips_here?: boolean;
}

/// A job an agent runs by itself on a schedule (Details › Routines).
export interface AgentRoutine {
  id: string;
  label: string;
  goal: string;
  every: string;
  enabled: boolean;
  next_run_at: string;
  last_run_at: string | null;
  /// What each run may do, when it was set with one.
  may: "read" | "draft" | "act" | null;
  /// Runs only while this Mac is on and connected.
  mac_only: boolean;
}

/// A routine's runs as the server kept them: finished runs, skipped runs
/// and waits for the Mac.
export interface AgentRoutineRuns {
  runs: { routine_id: string; at: string; state: "done" | "failed" | "stopped"; text: string; told: boolean | null }[];
  skipped: { routine_id: string; at: string; why: "mac_asleep" | "credits" | "busy" | "plan" | string }[];
  waiting_for_mac: { routine_id: string; since: string }[];
}

export interface AgentLibraryItem {
  id: string;
  kind: "file" | "link" | "text";
  name: string;
  mime: string | null;
  bytes: number | null;
  text: string | null;
  url: string | null;
  at: string;
  about?: LibraryAbout | null;
}

/// An agent's live view and the browser it belongs to.
export interface LiveView {
  url: string;
  session: string | null;
  /// "mac": the agent's Chrome on this Mac, streamed from here; "cloud":
  /// `url` is the company's live view.
  where: "mac" | "cloud";
}

/// A site the agents' shared browser on this Mac may be signed in to (Connect apps).
/// A service's own tools, added by its remote MCP server URL
/// (connectors.rs).
export interface ConnectorTool {
  name: string;
  title: string;
  about: string;
  read_only: boolean;
}

export interface Connector {
  id: string;
  name: string;
  url: string;
  connected: boolean;
  tools: ConnectorTool[];
  /// The person's choice per tool: "allow" | "ask" | "never".
  perms: Record<string, string>;
  /// Brought in from another AI app and not turned on yet.
  off?: boolean;
  /// The app it was brought from, else empty.
  from?: string;
  /// A tool that runs on this computer instead of at an address.
  command?: string;
  /// The agents that may use it; null: every agent, as before the choice existed.
  agents?: string[] | null;
  /// Its entry on the Connected apps catalogue, else empty.
  hosted?: string;
}

export interface ConnectedSite {
  id: string;
  name: string;
  host: string;
  url: string;
  connected: boolean;
}

export interface AgentStatus {
  agent: Agent;
  task: LineTask | null;
  logins: { site: string; signed_in_at: string; last_used_at: string | null }[];
  tasks: LineTaskRow[];
}

/// A task the line is doing, as it reports it.
export interface LineTask {
  id: string;
  goal: string;
  site: string;
  state: "running" | "waiting_yes" | "waiting_otp" | "waiting_signin" | "waiting_choice" | "waiting_control" | "done" | "failed" | "stopped";
  step: number;
  steps: { at: string; what: string; mark?: "ok" | "warn" | "now" }[];
  started_at: number;
  outcome: string | null;
  awaiting: "yes" | "otp" | "choice" | "signin" | "control" | null;
  subtasks?: { site: string; goal: string; state: "todo" | "running" | "done" | "failed" | "skipped"; outcome: string | null; needs: string | null }[] | null;
  current?: number;
  agent_id?: string | null;
  /// The job's working notes (2026-10-14): the plan, the results in hand,
  /// and what the last self-review judged.
  job_started_at?: number;
  plan?: string | null;
  results?: string[];
  /// A list job's checklist and the word for a finished item.
  items?: { name: string; state: "todo" | "doing" | "done" | "blocked"; note: string | null; fields: Record<string, string>; tries: number }[];
  done_word?: string | null;
  review?: { at: string; step: number; have: string; left: string; working: boolean; better: string | null } | null;
}

/// One bubble of the iMessage thread, mirrored to this Mac.
export interface LineThreadMessage {
  id: string;
  dir: "in" | "out";
  text: string;
  at: string;
}

export type GoogleStatus = {
  available: boolean;
  connected: boolean;
  email: string;
  apps: Record<GoogleAppKey, GoogleAppState>;
  counts: { gmail: number; calendar: number; contacts: number; drive: number };
  last_sync: number | null;
  syncing: boolean;
  trouble: string | null;
  /// No client is built in: the person adds their own Google desktop client.
  own_client: boolean;
  own_client_id: string;
};

/// An AI app that can be connected to the memory (`mcp_clients.rs`).
/// `connected`: Smart Jelly is in that app's settings. `state`: whether the
/// app has actually started it since -- "added" until it has.
export type McpClient = { id: string; name: string; installed: boolean; connected: boolean; state: "off" | "added" | "connected"; seen_at: number | null; can_reopen: boolean; after: string };
export type McpClients = { clients: McpClient[]; snippet: string };

/// A row on Settings › Agents, AI & apps.
export interface AgentApp {
  id: string;
  name: string;
  /// "account": any other agent that connected through the cloud link.
  group: "agents" | "ai" | "ide" | "apps" | "account";
  state: "ready" | "added" | "found" | "missing" | "cloud";
  status: string;
  action: "manage" | "connect" | "setup";
  installed: boolean;
  can_reopen: boolean;
  here: string;
  /// A cloud agent's link to paste and its maker's steps (Jelly's cloud link).
  link: string | null;
  steps: string[];
}

export interface AgentAppPerms { tasks: boolean; memory: boolean; handback: boolean }

/// The Manage dialog: its switches and the work it started or handed back.
export interface AgentAppDetail {
  perms: AgentAppPerms;
  shows_as: string;
  recent: { task_id: string; title: string; contact: string | null; state: "review" | "working" | "done" | "closed"; handed_back: boolean; at: number }[];
}

/// Who does a task: one of their agents or a connected app; none is Jelly.
export interface TaskAssignee { kind: "agent" | "app"; id: string; name: string; at: number }


/// The memory as a graph -- see `storage::memory_graph`.
export type GraphNode = {
  id: string;
  label: string;
  kind: string;
  detail: string;
  person_id: string | null;
};

export type GraphLink = {
  source: string;
  target: string;
  label: string;
  kind: string;
  strong: boolean;
  /// Associative strength 0..1 right now; 1 for settled facts.
  strength: number;
};

export type GraphData = { nodes: GraphNode[]; links: GraphLink[]; unconnected: number };


/// Live state of the meeting listener. Nothing is stored at this stage --
/// the level exists so the reader can see audio arriving without any of
/// it being kept.
export type MeetingAudioState = {
  /// The standing permission, not whether a call is live right now.
  enabled: boolean;
  /// The standing yes: calls start notes without the notch question.
  auto: boolean;
  running: boolean;
  system_level: number;
  system_frames: number;
  /// Whether System Audio Recording is granted, as last observed; null
  /// until a call or a probe has tried the tap.
  system_audio_granted: boolean | null;
};

/// One meeting Jelly took notes in (`storage::MeetingNote`).
/// A run of summary text, emphasised or not (`summary_md::Span`).
export type SummarySpan =
  | { kind: "text"; text: string }
  | { kind: "strong"; text: string };

/// One bullet. `depth` is a nesting level, not a tree -- two levels is all
/// the summariser produces and a flat list renders correctly far more
/// easily than a recursive one.
export type SummaryBullet = { spans: SummarySpan[]; depth: number; /** One of the reader's own typed lines, kept word for word. */ mine: boolean };

/// A laid-out piece of a summary (`summary_md::Block`). Parsed in Rust,
/// where it is tested against real summaries.
export type SummaryBlock =
  | { kind: "heading"; text: string }
  | { kind: "paragraph"; spans: SummarySpan[] }
  | { kind: "bullets"; items: SummaryBullet[] };

export type MeetingNote = {
  id: string;
  service: string;
  title: string | null;
  /// What to call this meeting in the list, derived from the summary.
  display_title: string;
  started_at: number;
  ended_at: number | null;
  transcript: string;
  summary: string | null;
  summary_blocks: SummaryBlock[];
  /// The call's own code, e.g. "kpv-tdnf-qwz".
  meeting_code: string | null;
  /// Who was in the call, read off the meeting window.
  participants: string[];
  /// The transcript as speaker-labelled lines, parsed in Rust.
  transcript_lines: TranscriptLine[];
  /// On a call with one other person, their name: their lines are
  /// labelled with it instead of "Others".
  others_name?: string;
  dropped: number;
  /// What the reader typed on the meeting page.
  my_notes: string;
  my_notes_at: number | null;
  /// When Jelly last wrote the notes.
  summarised_at: number | null;
};

export type Speaker = "me" | "others";
// `speaker_index` is set on the other side's lines when the stream told
// the participants apart: 1-based, so "Speaker 2" reads as a person.
export type TranscriptLine = { speaker: Speaker; text: string; speaker_index?: number };

export function speakerLabel(l: TranscriptLine, othersName?: string): string {
  if (l.speaker === "me") return "You";
  // One other person on the call: their first name, not "Others".
  const first = othersName?.trim().split(/\s+/)[0];
  if (first) return first;
  return l.speaker_index ? `Speaker ${l.speaker_index}` : "Others";
}
export type TranscriptUpdate = {
  lines: TranscriptLine[];
  partial_me: string;
  partial_others: string;
};


/// The reader's own provider keys (bring-your-own-key, 2026-10-02).
/// How this copy runs (own_ai.rs). "own_ai" asks for no sign-in and shows
/// nothing about plans; `can_think` says whether an AI is added yet.
/// Signed in is "cloud", and `thinks_with` is set while their own AI
/// thinks instead of our servers.
export type AccountMode = {
  mode: "cloud" | "own_ai" | "none";
  signed_in_as: string | null;
  can_think: boolean;
  thinks_with: "key" | "claude" | "chatgpt" | "gemini" | "grok" | null;
  /// A build that starts with no account, on the person's own AI.
  open_build: boolean;
  /// No account, decided once for every screen (own_ai.rs `no_account`):
  /// the mode is on, or an open build has nobody signed in.
  no_account: boolean;
};

/// What switching came to: ok only when the new choice really answered.
export type OwnAiSwitched = { ok: boolean; note: string | null };
export type OwnAiChoice = { value: string; label: string; note: string | null };
/// An AI plan Jelly can think with (own_engine.rs), through that company's
/// own app already on this computer. Only the ones this build can serve.
export type AiAccountId = "claude" | "chatgpt" | "gemini" | "grok";
/// One limit of a plan, as the app itself reported it. A figure it did
/// not report is null. Times are in ms.
export type AiUsageWindow = {
  kind: "five_hour" | "week" | "other";
  label: string;
  used_percent: number | null;
  left_percent: number | null;
  resets_at: number | null;
};
export type AiUsage = { windows: AiUsageWindow[]; checked_at: number };
/// The steps for the person to get an account ready themselves.
export type AiAccountHow = { title: string; steps: string[]; command: string | null };
/// `who` is the account's email or name as the app's own status says it;
/// `how` is there while the app is missing or signed out.
export type AiAccount = {
  id: AiAccountId;
  name: string;
  tool: "missing" | "found";
  signed_in: boolean;
  in_use: boolean;
  who: string | null;
  plan: string | null;
  how: AiAccountHow | null;
  usage: AiUsage | null;
};
/// The model and effort picked for one account; "" is unset.
export type AiAccountOptions = {
  id: AiAccountId;
  model: string;
  effort: string;
  models: OwnAiChoice[];
  efforts: OwnAiChoice[];
};
/// What thinks now, for the top bar. Also the payload of the
/// "ai-thinking-changed" event.
export type AiThinking = {
  kind: "account" | "key" | "cloud" | "none";
  id: AiAccountId | "key" | null;
  name: string | null;
  model_label: string | null;
  usage: AiUsage | null;
  limited_until: number | null;
};
/// A to-do the person's own AI app is doing now (local_runner.rs).
export type LocalRun = { task_id: string; app: string; since: number };

/// Mirrors `commands::OwnKeys`; never the keys themselves.
export type OwnKeyStatus = { masked: string; verified_at: number | null };
export type OwnKeys = {
  available: boolean;
  openai: OwnKeyStatus | null;
  deepgram: OwnKeyStatus | null;
  model: string;
  refused: string | null;
  prefer_relay: boolean;
  voice_available: boolean;
  voice_off_reason: string | null;
  /// The key pictures are made with, with no account.
  image: (OwnKeyStatus & { service: string }) | null;
  /// "Use my key for background work", and whether a key can do it.
  background_on_key: boolean;
  background_key_ready: boolean;
  /// The voice AI key. Never named by its service (owner, 2026-12-12);
  /// `takes_turns` when Talk on it is speak, pause, answer.
  voice: (OwnKeyStatus & { takes_turns: boolean }) | null;
};

/// A known app found on this Mac, for the onboarding apps step.
export type KnownApp = { name: string; excluded: boolean; browser: boolean };

/// One app or website on "what Smart Jelly reads" (`reading_choice`).
export interface ReadingItem {
  /// An app's name, or a website's host.
  id: string;
  label: string;
  on: boolean;
  /// Read in the last month.
  used: boolean;
  /// A chat, mail or meeting app or site: when read, Jelly also looks
  /// there for commitments (one list, 2026-10-12).
  scanned: boolean;
}

export interface ReadingChoice {
  /// The reader has chosen; until then the old rules stand.
  chosen: boolean;
  /// Websites not on the list are read unless switched off (default on).
  read_new_sites?: boolean;
  /// "Read everything I use": every app, not only the listed ones.
  read_all_apps?: boolean;
  apps: ReadingItem[];
  sites: ReadingItem[];
}

/// Studio (`social.rs`, `skills.rs`): posts read off X as the reader
/// scrolls, the collections they file them into, and the skills compiled
/// from them.
export interface XSummary {
  posts: number;
  bookmarked: number;
  liked: number;
  mine: number;
  authors: number;
  by_surface: [string, number][];
  my_handle: string | null;
  collecting: string | null;
  last_read_at: number | null;
  /// Posts read, by platform: [["x", 151], ["linkedin", 46]].
  by_platform: [string, number][];
  /// The reader's LinkedIn profile ("in/slug"), once read off their feed.
  linkedin_handle: string | null;
}

/// Where Studio reads and writes: X or LinkedIn.
export type SocialPlatform = "x" | "linkedin";

export interface XPost {
  id: string;
  platform: SocialPlatform;
  /// A LinkedIn author's headline ("Founder at …"); X has none.
  headline: string | null;
  url: string;
  handle: string;
  author: string;
  verified: boolean;
  text: string;
  truncated: boolean;
  replying_to: string | null;
  posted_at: number | null;
  posted_precision: "minute" | "hour" | "day";
  replies: number | null;
  reposts: number | null;
  likes: number | null;
  bookmarks: number | null;
  views: number | null;
  media: string[];
  card: string | null;
  quoted_handle: string | null;
  quoted_text: string | null;
  bookmarked: boolean;
  liked: boolean;
  is_mine: boolean;
  first_seen_at: number;
  last_seen_at: number;
}

export interface XCollection {
  id: string;
  name: string;
  created_at: number;
  posts: number;
  active: boolean;
}

/// One skill in Memory › Skills and an agent's Skills tab (skills_view.rs).
export interface SkillCard {
  id: string;
  /// null for a Studio writing skill.
  agent_id: string | null;
  agent_name: string;
  agent_mark: string;
  /// "agent", or a writing skill's kind.
  kind: string;
  title: string;
  /// "Use it for".
  when: string;
  sites: string[];
  version: number;
  runs: number;
  updated_ms: number;
  text: string;
  /// Other agents that used it, newest first; mark is "" when unknown.
  used_by: { agent_id: string; name: string; mark: string }[];
  /// The other agent's skill it was adapted from.
  derived_from: { agent_id: string; agent_name: string; skill_id: string; title: string; version: number } | null;
  /// "agent", "writing" (Studio's and how you write), or one of the
  /// person's other ways from How you work ("videos", "jelly", ...).
  group: string;
  /// "Your writing", "Your video style".
  group_label: string;
  /// How many lines a way of the person's holds; 0 otherwise.
  lines: number;
  /// The apps a skill brought in from another AI app was found in
  /// ("Codex and Cursor"); empty otherwise (2026-11-26).
  from: string;
}

export interface SkillsAll {
  skills: SkillCard[];
  agents: { id: string; name: string; mark: string; count: number }[];
  agent_skills: number;
  agents_with_skills: number;
  writing: number;
  /// The person's ways other than writing, one each.
  yours: number;
  total: number;
  partial: boolean;
}

export interface SkillRow {
  id: string;
  kind: "taste" | "pattern" | "style" | "voice";
  name: string;
  folder: string;
  /// `platform` is "x" or "linkedin"; empty for a pattern (its collection
  /// may hold both) and for skills compiled before LinkedIn (X).
  source: { kind: string; key: string; label: string; platform?: string };
  version: number;
  posts: number;
  compiled_at: number;
  updated_at: number;
  compiling: boolean;
}

export interface SkillDetail {
  skill: SkillRow | null;
  skill_md: string;
  examples_md: string;
  // stats.json: { stats: {...}, evidence: [{section, bullet, posts: [ids]}], ... }
  stats: {
    posts?: number;
    stats?: {
      posts: number;
      authors: number;
      media_none_pct: number;
      media_image_pct: number;
      media_video_pct: number;
      median_video_seconds: number | null;
      engagement: { posts: number; median_pct: number; p75_pct: number } | null;
      top_quarter: { top: number; rest: number; contrasts: { feature: string; top: string; rest: string }[] } | null;
      timing: { posts: number; by_hour: number[]; by_weekday: number[]; peak: string } | null;
      notes: string[];
    };
    evidence?: { section: string; bullet: string; posts: string[] }[];
  } | null;
  versions: number[];
  posts: XPost[];
}

/// Studio drafting (`drafts.rs`).
export interface DraftTopic { label: string; from: string; context: string }
export interface DraftCheck { label: string; ok: boolean; note: string }
export interface StudioDraft {
  id: string;
  angle: string;
  parts: string[];
  first_reply: string;
  media: string;
  uses: string;
  checks: DraftCheck[];
  chars: number;
  status: "draft" | "posted" | "discarded";
  final_text: string | null;
  platform?: SocialPlatform;
}
export interface DraftSet {
  topic: string;
  platform?: SocialPlatform;
  drafts: StudioDraft[];
  post_time: { headline: string; why: string; source: string; warn: string | null } | null;
  checked_against: number;
  dropped: string[];
}

/// One sitting's drafts, as Notepad lists them.
export interface DraftGroup {
  topic: string;
  platform: SocialPlatform;
  created_at: number;
  /// "studio", "chat", "voice", or "words" (the reader's own, with help).
  origin: "studio" | "chat" | "voice" | "words";
  skills: string[];
  posted_at: number | null;
  drafts: StudioDraft[];
}

/// "Write with me": finish a sentence, openings, or tighten.
export interface DraftSuggestion {
  text: string;
  why: string;
}
export interface DraftAssist {
  ask: "finish" | "openings" | "tighten";
  suggestions: DraftSuggestion[];
  dropped: string[];
}

/// One of the reader's own posts and how it did against their usual.
export interface MyXPost {
  id: string;
  url: string;
  text: string;
  posted_at: number | null;
  views: number | null;
  likes: number | null;
  replies: number | null;
  reposts: number | null;
  bookmarks: number | null;
  views_at_hour: number | null;
  replies_at_hour: number | null;
  rate: number | null;
  vs_usual: number | null;
  draft_topic: string | null;
  /// What vs_usual compares: "views" (the rate) or, for LinkedIn posts
  /// with no impressions read, "engagement" (reactions + comments + reposts).
  measured_by: "" | "views" | "engagement";
}

/** What a quick note added to Open Loops (`quick_note.rs`). */
export interface NoteLoops {
  added: Task[];
  /** Titles skipped because the same thing is already open. */
  already_open: string[];
}

/// Dream (dream.rs).
export interface DreamSettings {
  enabled: boolean;
  kinds: { code: boolean; docs: boolean; replies: boolean; research: boolean; video: boolean; forms: boolean };
  when: "overnight" | "idle" | "any" | "manual";
  max: number;
  keep_awake: boolean;
}

export interface DreamMade {
  task_id: string;
  title: string;
  kind: "code" | "docs" | "reply" | "research" | "video" | "forms";
  state: "started" | "drafted" | "needs_plan" | "waiting_tasks";
  agent_id: string | null;
  agent_name: string | null;
  what: string;
  at: number;
}

export interface DreamLeft {
  task_id: string;
  title: string;
  reason: "chat" | "agent" | "doing" | "done" | "depends" | "needs_say" | "ready" | "skip" | "needs_setup" | "no_agent_needed";
  why: string;
  chat_id: string | null;
}

export type DreamPass = DreamReportView["report"];

export interface DreamReportView {
  report: {
    started_at: number;
    ended_at: number;
    made: DreamMade[];
    left: DreamLeft[];
    plan_note: { kind: "no_agents" | "limit"; used: number | null; allowed: number | null } | null;
    seen: boolean;
    /// The open loops the pass read.
    looked: number;
    /// What the pass did, step by step.
    log: { at: number; text: string }[];
    /// It ended partway; a pass with no end was cut short by the app closing.
    stopped: boolean;
  };
  running: boolean;
  /// Where a running pass is; "failed" stays until the next pass.
  progress: { stage: "reading" | "deciding" | "handing" | "failed"; loops: number; total: number; done: number; current: string | null } | null;
  /// Agent id -> [state, latest line].
  agents: Record<string, [string, string | null]>;
  settings: DreamSettings;
}

/// What Jelly already made for one open loop (`dream_work_for`).
export interface DreamLoopWork {
  kind: string;
  state: string;
  agent_id: string | null;
  agent_name: string | null;
  what: string;
  at: number;
  agent_state: string | null;
  last_line: string | null;
}

export interface DreamLoopVerdict {
  can: boolean;
  kind: string | null;
  what: string | null;
  why: string | null;
  handled: boolean;
}

/// What Jelly keeps an eye on (watches.rs): picked by Jelly
/// from the person's habits, checked each morning before the brief.
export type WatchReading = { at: number; numbers: [string, string][]; text: string };
/// One item of "Your words" (`vocab.rs`).
export type VocabRow = {
  id: string;
  kind: "word" | "sound" | "shortcut" | "keep";
  text: string;
  heard: string;
  source: "corrected" | "typed" | "calls" | "memory" | "you" | string;
  count: number;
  apps: string;
  state: "on" | "off" | "suggested";
  created_at: number;
  last_at: number;
};

export type WordsView = {
  learning: boolean;
  rows: VocabRow[];
};

export type Watch = {
  id: string;
  label: string;
  /// "instagram" | "x" | "stripe" | "product" | "site".
  source: string;
  url: string;
  read: string;
  why: string;
  enabled: boolean;
  created_at: number;
  picked_at: number;
  routine_id: string | null;
  no_routine: string | null;
  last: WatchReading | null;
  /// Why the last run brought no numbers, in the agent's words.
  trouble: string | null;
  /// Jelly's pick, not kept yet: Keep / Not this.
  suggested: boolean;
  /// Added by the person.
  yours: boolean;
};
/// One check on Home's card: the reading or the reason.
export type WatchCardRow = { watch: Watch; reading: string | null; when: string | null; trouble: string | null; signin: boolean; next: string | null };
/// One row of the brief's Overnight block.
export type OvernightRow = { source: string; label: string; value: string; change: string; up: boolean; from: string; url: string };

/// What an import added, as the import screen shows it (import.rs).
export interface ImportDone {
  lead: string;
  rows: { label: string; desc: string; count: number }[];
  note: string;
}

/// One to-do found in what a person brought (brought.rs).
export interface FoundTodo {
  task_id: string;
  text: string;
  /// Where it was found, for "From …".
  from: string;
  /// Someone owes it to the person.
  theirs: boolean;
  /// The person said they would do it.
  promised: boolean;
}

/// What a run of the finder made (brought.rs).
export interface FoundTodos {
  found: FoundTodo[];
  read: number;
  skipped: number;
}

/// One thing added in "Find your first to-dos".
export type BroughtSource = { kind: "meetings_csv" | "dictation_zip"; path: string } | { kind: "text"; text: string } | { kind: "notion" | "notes" };

/// What "Find my to-dos" made: each import's finish text, and the apps
/// that could not be read, each with the sentence for its row.
export type FirstTodosFound = FoundTodos & { imports: ImportDone[]; troubles: { kind: "notion" | "notes"; said: string }[] };

/// One loop's code change in its job's folder on this Mac (coding_loop_change).
export interface LoopChange {
  job_id: string;
  agent_id: string;
  folder: string;
  branch: string;
  files: { path: string; plus: number; minus: number }[];
  diff: string;
  /** Where the job stands; Approve and push only when it is "ready". */
  state?: WorkState | null;
  /** What it did, its checks and each "done means". */
  present?: CodingPresent | null;
  check?: CodingCardData["check"];
  /** One line of facts on where it stands. */
  why?: string | null;
}

/// Settings › Connected apps: From your AI apps.
/// Read from this computer by bring_in.rs.
export interface BroughtDone {
  skills: number;
  tools: number;
  from: string[];
  at_ms: number;
  /// Whether the person's agents have the skills yet.
  shared: boolean;
}

export interface BringInView {
  /// "this Mac" or "this PC".
  here: string;
  skills: number;
  skills_from: string[];
  tools: number;
  tools_from: string[];
  done: BroughtDone | null;
}

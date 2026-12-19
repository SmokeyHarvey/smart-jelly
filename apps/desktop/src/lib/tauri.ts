import { invoke } from "@tauri-apps/api/core";
import { emit } from "@tauri-apps/api/event";
import type { BroughtIn } from "./clips";
import type { WatchCardRow,
  CodingJobView,
  CodingCardData,
  CodingPresent,
  DreamLoopVerdict,
  DreamLoopWork,
  DreamReportView, DreamPass, Watch, VocabRow, WordsView, WritingView,
  DreamSettings,
  CodingStatus, CodingSetupState, CloudConnect, CodingView, CodingJobPlace, CodingPending,
  LineStatus,
  LineThreadMessage,
  LineTask,
  LineTaskRow,
  CloudCopyStatus,
  CloudSection,
  Agent,
  AgentApp,
  AgentAppDetail,
  AgentAppPerms,
  TaskAssignee,
  AgentTurn,
  AgentStatus,
  LiveView,
  AgentLibraryItem,
  StudioDraft,
  MyXPost,
  DraftSet,
  DraftTopic,
  SkillDetail,
  SkillRow,
  SkillCard,
  SkillsAll,
  XCollection,
  XPost,
  XSummary,
  SocialPlatform,
  DraftGroup,
  DraftAssist,
  DraftCheck,
  PortraitView,
  ProcedureView,
  ArtifactWork,
  ChatSummary,
  DevExport,
  GitWatch,
  HelperHistoryMeeting,
  JellyNote,
  NoteChanged,
  NoteTurn,
  ProtectedReport,
  Episode,
  ForgetManifest,
  TaskProgress,
  ProfileView,
  StaleFact,
  WorldEntityVersion,
  Workstream,
  WorkstreamDetail,
  TaskHelp,
  HelperMode,
  HelperState,
  MeetingPrep,
  UpcomingMeeting,
  PipelineStat,
  Conversation,
  Message,
  AskResponse,
  BlindEvent,
  DashboardStats,
  ExtractionScanResult,
  GuardState,
  NotchLayout,
  NotchMode,
  Instruction,
  MicrophoneStatus,
  PersistedEvent,
  Session,
  SessionTurn,
  Task,
  TaskSummaryResponse,
  MailItem,
  MailItemState,
  Mention,
  UsageSummary,
  LastBackend,
  RoutedAnswer,
  ReadingChoice,
  AnswerSource,
  ChatAttachment,
  WorldEntity,
  PersonSummary,
  ReviewSignal,
  TrainingOverview,
  CaptureSources,
  EgressRow,
  EgressSummary,
  OwnKeys,
  AccountMode,
  OwnAiSwitched,
  AiAccount,
  AiAccountId,
  AiAccountOptions,
  AiThinking,
  LocalRun,
  KnownApp,
  GraphData,
  MeetingAudioState,
  MeetingNote,
  TranscriptUpdate,
  McpStatus,
  McpClients,
  GoogleStatus,
  HomeFeed,
  CalendarItem,
  PendingAction,
  NoteLoops,
 ConnectedSite, Connector, AgentRoutine, AgentRoutineRuns, ReadyItem, Offer, CheckIn, CheckInProposal, CheckInAnswered, AgentFollows, LoopState, LoopChange, WorkState } from "../types";

// Thin, typed wrappers around the Rust command surface in
// apps/desktop/src-tauri/src/commands.rs. Keeping every `invoke` call in one
// place means the string command names only need to match Rust in this file.

/// One metered resource as a reader sees it. `allowed_minutes` is null
/// when the plan does not bound it -- not 0, which a bar would draw as
/// empty on the one plan that has no limit.
export interface MeterStatus {
  allowed_minutes: number | null;
  used_minutes: number;
  remaining_minutes: number | null;
}

/// A meter counted rather than timed. Same three fields so one component
/// draws any of them, named for what it is rather than converted into a
/// unit it does not have.
export interface CountStatus {
  allowed: number | null;
  used: number;
  remaining: number | null;
}

/// An update downloaded and installed in the background, waiting for a
/// restart (updater.rs). `ready` is null when there is none.
export interface UpdateState {
  ready: string | null;
  notes: string | null;
  /// The version running now.
  current?: string;
  /// idle | checking | available | downloading | ready | current | failed
  phase?: string;
  /// The version being downloaded, while downloading.
  downloading?: string | null;
  checked_at?: number | null;
  /// False only in an open build with no update feed of its own: nothing
  /// can update it, so "Check for updates" is hidden.
  enabled?: boolean;
  /// A newer version found but not downloaded: "Update automatically" is off.
  available?: string | null;
  /// "Update automatically".
  auto?: boolean;
}

export interface CalendlyStatus {
  available: boolean;
  /// Connect by pasting a Personal Access Token (no account).
  token: boolean;
  connected: boolean;
  email: string;
  syncing: boolean;
  last_sync: number | null;
  trouble: string | null;
  upcoming: { name: string; start_ts: number; event_name: string; said: string | null }[];
}

import type { ImportDone, BringInView, BroughtSource, FoundTodos, FirstTodosFound } from "../types";

/// What Today's first chat needs (first_chat.rs).
export interface FirstChatState {
  name: string;
  found: boolean;
  imported: boolean;
  apps: string[];
  agents: string[];
  hidden: boolean;
  said: string[] | null;
}

export interface SupermemoryStatus {
  connected: boolean;
  email: string;
  /// "write" or "read", as chosen on Supermemory's own page.
  permission: string;
  all_memories: boolean;
  syncing: boolean;
  last_sync: number | null;
  trouble: string | null;
  documents: number;
  copy_on: boolean;
  copy_items: number;
  copy_last: number | null;
}

export interface EditsStatus {
  connected: boolean;
  running: boolean;
  server: boolean;
  auto_open: boolean;
  clips_dir: string;
  exports_dir: string;
  screen: string | null;
  tools: number | null;
  trouble: string | null;
}

/// "Your editing style" on the Edits card (edits_style.rs).
export interface EditsStyle {
  state: "none" | "studying" | "learned";
  desc: string;
  no_videos: boolean;
  said: string | null;
}

export interface PlanStatus {
  plan: string;
  /// Absent while prices are hidden (admin panel).
  price_usd?: number;
  in_free_period: boolean;
  free_until: string;
  voice: MeterStatus;
  meetings: MeterStatus;
  reasoning: CountStatus;
  /// Decks and documents Jelly made in Google this month. Missing from a
  /// proxy older than the limit (2026-10-10).
  documents?: CountStatus;
  /// Per-feature meters (2026-10-14): Ask Jelly answers, agent tasks.
  /// Missing from a proxy older than them.
  answers?: CountStatus;
  agents?: CountStatus;
  /// Images agents make with AI (2026-10-30: one tier, the better model).
  images?: { ai: CountStatus };
  /// Agents come with Plus and Pro only (2026-10-16). Missing from an older
  /// proxy, which means included.
  agents_included?: boolean;
  /// Routines: how many are set, how many the plan allows, and how often one
  /// may run at most. Missing from a proxy older than the limit.
  routines?: { active: number; allowed: number; min_hours: number };
  /// Talking with Jelly and the live meeting assistant (2026-10-17: Plus
  /// and Pro, trials, and older Basic accounts). Missing means included.
  voice_included?: boolean;
  live_assist_included?: boolean;
  /// What is left of the one-off welcome grant, spent before the monthly
  /// allowance. Not a trial: it does not expire, it runs out.
  welcome: { voice_minutes: number; meeting_minutes: number };
  /// The account's own plan, which `plan` returns to when an invite's free
  /// Premium ends. Missing from a proxy older than invite-only.
  base_plan?: string;
  /// Free Premium from an invite, while it lasts.
  premium?: PremiumStatus | null;
  /// Whether this account is in, while invite-only is on.
  access?: AccessStatus | null;
  /// Card payments: whether the plan comes from Stripe and how it stands.
  /// Missing from a proxy older than billing (2026-10-11).
  billing?: BillingStatus | null;
  /// The credit plan. Missing from a relay
  /// older than it; the plan page then shows the plan without numbers.
  credits?: CreditStatus | null;
}

/// What credits pay for, as the relay names them.
export type CreditBucket = "finish" | "find" | "track" | "close";

/// One month of credits: allowed (the month plus any top-up), used, left,
/// by what used them, the top-up, and when the month renews.
export interface CreditStatus {
  name: string;
  /// The plan's monthly price; null while prices are hidden.
  price_usd: number | null;
  /// False when the relay could not read them just now.
  known: boolean;
  monthly: number;
  allowed: number;
  used: number;
  left: number;
  by_bucket: Record<CreditBucket, number>;
  topup: { credits: number; price_usd: number; available: boolean; bought: number; left: number };
  period_start: string;
  renews_at: string;
  out: boolean;
  meeting_notes: "unlimited";
  /// The three plans: price (null while prices are
  /// hidden) and credits a month; `plan` is an internal key, never shown.
  /// Missing from a relay older than them.
  plans?: { plan: string; price_usd: number | null; credits: number; current: boolean }[];
  /// Free credits instead of the free week. `plan` is an internal key, never
  /// shown; Free has a one-off grant that does not renew. Missing from a
  /// relay older than it.
  plan?: "free" | "plus" | "pro" | "max";
  free_credits?: number;
  free_credits_left?: number;
  renews?: boolean;
}

export interface BillingStatus {
  source: "stripe" | "manual" | null;
  status: string | null;
  cycle: "monthly" | "annual" | null;
  cancel_at: string | null;
  renews_at: string | null;
  /// True once a Stripe customer exists, so "Manage billing" has somewhere to go.
  manage: boolean;
  /// The card behind the subscription: brand and last four, nothing more.
  payment?: { brand: string; last4: string } | null;
  /// The free week (2026-11-10): still open to this account; and while one
  /// runs, the day of the first payment. Missing from an older proxy.
  trial_available?: boolean;
  trial_end?: string | null;
}

export interface PremiumStatus { plan: string; until: string; days_left: number }

export interface AccessStatus {
  invite_only: boolean;
  granted: boolean;
  /// What a code gives, for the invite page to say.
  premium_days: number;
  invites_per_member: number;
}

export interface Redeemed { already: boolean; premium: PremiumStatus | null; invites: number }

/// A refused code: the proxy's words, and its code ("invite_used", ...).
export interface InviteError { message: string; code: string | null }

export interface SourceSuggestion { name: string; host: string | null; captures: number; last_seen: number }
export interface SourceSuggestions { apps: SourceSuggestion[]; sites: SourceSuggestion[] }

export type PlanPrices =
  | { visible: false }
  /// `annual` is the month's price when paid yearly. A relay older than
  /// the three plans (2026-11-25) sends no "max".
  | { visible: true; plans: Partial<Record<"plus" | "pro" | "max", { monthly: number; annual: number }>> };

export interface MyInvite { code: string; used: boolean; used_at: string | null; invalidated: boolean }

/// Onboarding's "About you" answers; every field may be left empty.
export interface AboutYou {
  name: string;
  work: string;
  /// "meetings" | "messages" | "focus" | "mix" | ""
  days: string;
  /// "brief" | "warm" | "detailed" | ""
  style: string;
  /// any of "people" | "meetings" | "promises" | "recall"
  help: string[];
  more: string;
}

export interface BriefingSchedule {
  enabled: boolean;
  hour: number;
}

/// The agents as last listed, shared by the sidebar, the header and the
/// chat: read at once, refreshed by whoever lists next.
const agentsListeners = new Set<(agents: Agent[]) => void>();
let agentsNow: Agent[] = [];
export const agentsStore = {
  get: (): Agent[] => agentsNow,
  one: (id: string): Agent | null => agentsNow.find((a) => a.id === id) ?? null,
  set: (agents: Agent[]) => {
    agentsNow = agents;
    for (const fn of agentsListeners) fn(agents);
  },
  subscribe: (fn: (agents: Agent[]) => void): (() => void) => {
    agentsListeners.add(fn);
    return () => { agentsListeners.delete(fn); };
  },
};

/// A screen opens with what it showed last time, at once, and fills in
/// when the fresh answer lands. The
/// fresh read is always made; if it is back within `FRESH_WAIT` it is
/// what the screen gets. Otherwise the screen gets the last answer now,
/// and when the fresh one arrives and differs, `changed` is announced:
/// the event that screen already listens to, so it reads again.
const FRESH_WAIT = 120;
const LAST = new Map<string, { json: string; value: unknown }>();
function fresh<T>(cmd: string, args: Record<string, unknown> | undefined, changed: string): Promise<T> {
  const key = `${cmd} ${JSON.stringify(args ?? null)}`;
  const reading = invoke<T>(cmd, args).then((value) => {
    const json = JSON.stringify(value);
    const before = LAST.get(key);
    LAST.set(key, { json, value });
    return { value, differs: !before || before.json !== json };
  });
  const last = LAST.get(key);
  if (!last) return reading.then((r) => r.value);
  let servedLast = false;
  const timer = new Promise<T>((resolve) => setTimeout(() => { servedLast = true; resolve(last.value as T); }, FRESH_WAIT));
  void reading.then((r) => {
    if (servedLast && r.differs) void emit(changed).catch(() => {});
  }).catch(() => {});
  return Promise.race([reading.then((r) => r.value), timer]);
}

/// Loop states as last read, kept across windows and launches, so the
/// Today board, Open Loops and the menu-bar inbox draw their columns at
/// once, not after a wait. The key is the one Open Loops used.
const LOOP_STATES_KEY = "jelly.openLoops.states";
let loopStatesNow: LoopState[] | null = null;
export function lastLoopStates(): LoopState[] {
  if (loopStatesNow) return loopStatesNow;
  try {
    loopStatesNow = JSON.parse(localStorage.getItem(LOOP_STATES_KEY) ?? "[]") as LoopState[];
  } catch {
    loopStatesNow = [];
  }
  return loopStatesNow;
}
function keepLoopStates(rows: LoopState[]): LoopState[] {
  loopStatesNow = rows;
  try {
    localStorage.setItem(LOOP_STATES_KEY, JSON.stringify(rows));
  } catch {
    /* kept for this window only */
  }
  return rows;
}

/// A phone paired from Settings (phone.rs).
export interface PhoneDevice { id: string; name: string; paired_at: number; last_seen: number }
/// A phone that paired and waits for the person's OK on this Mac, with the
/// four digits it shows (phone_e2e.rs). Empty until the confirm screen ships.
export interface PhoneWaiting { id: string; name: string; paired_at: number; tries_left: number }
/// What four typed numbers came to: they match, or a plain note why not.
export interface PhoneCode { matches: boolean; note: string | null; ended: boolean }
export interface PhonePairing { link: string; qr_svg: string; expires_in: number }

/// Settings › Your devices: the computers on the account.
export interface ComputerRow { dev: string; name: string; platform: string; first: number; last: number; online: boolean }
export interface DevicesView {
  this_dev: string;
  this_name: string;
  platform: "mac" | "windows";
  computers: ComputerRow[];
  /// False when Smart Jelly couldn't be reached: only this computer shows.
  reached: boolean;
  /// This computer holds a key that isn't the account's: it needs adding.
  needs_adding: boolean;
  /// It chose "Start without your old data".
  skipped: boolean;
}
/// A new computer asking to join, as the signed-in one sees it.
export interface PairRequest { id: string; dev: string; name: string; pub: string; commit: string; at: number; until: number; state: string }
export interface PairStart { id: string; code: string; until: number }
export type PairState = "waiting" | "approved" | "denied" | "closed" | "expired";

/// Settings › Usage: credits only, by day, kind and agent.
export interface CreditUsage {
  days: number;
  from: string;
  to: string;
  total: number;
  runs: number;
  by_day: { day: string; credits: number }[];
  by_kind: Record<CreditBucket, number>;
  /// id is an agent's, "jelly", "dream" or "other" (older agent work no agent could be found for).
  by_agent: { id: string; name: string; mark: string | null; runs: number; credits: number }[];
  partial: boolean;
}

/// Settings › Logins: never a password.
export interface SavedLogin { id: string; site: string; username: string; created_at: number }
export interface PasswordManager { id: "onepassword" | "bitwarden"; name: string; state: "missing" | "ready" | "connected"; line: string }

/// Whether the open build's data is on this computer to carry on with.
export interface CarryOnCheck {
  found: boolean;
  /// This account has nothing of its own here yet.
  allowed: boolean;
  mac: boolean;
}

export const api = {
  checkAccessibility: () => invoke<boolean>("check_accessibility"),
  /// A line in the notch, from the window (a meter near its limit).
  showNotice: (title: string, text: string) => invoke<void>("show_notice", { title, text }),
  /// `true` when the window itself was resized; `false` means onboarding
  /// should draw as a card inside it (full screen, maximised).
  setOnboardingWindow: (active: boolean) => invoke<boolean>("set_onboarding_window", { active }),
  logFromPage: (line: string) => invoke<void>("log_from_page", { line }),
  getFeatures: () => invoke<Record<string, boolean>>("get_features"),
  /// Jelly on iMessage (Settings › Connected apps): the link with a phone.
  lineStatus: () => invoke<LineStatus>("line_status"),
  /// Smart Jelly on your phone (phone.rs): a pairing QR, the phones, remove one.
  phonePair: () => invoke<PhonePairing>("phone_pair"),
  phoneDevices: () => invoke<PhoneDevice[]>("phone_devices"),
  phoneRevoke: (id: string) => invoke<void>("phone_revoke", { id }),
  phoneWaiting: () => invoke<PhoneWaiting[]>("phone_waiting"),
  phoneCheckCode: (id: string, code: string) => invoke<PhoneCode>("phone_check_code", { id, code }),
  phoneConfirm: (id: string, yes: boolean, code: string) => invoke<PhoneCode>("phone_confirm", { id, yes, code }),
  phonePairCancel: () => invoke<void>("phone_pair_cancel"),
  phoneRevokeAll: () => invoke<void>("phone_revoke_all"),
  /// Your devices and adding this computer (account_sync.rs).
  devicesList: () => invoke<DevicesView>("devices_list"),
  pairBegin: () => invoke<PairStart>("pair_begin"),
  pairCheck: (id: string) => invoke<PairState>("pair_check", { id }),
  pairSkip: () => invoke<void>("pair_skip"),
  pairRequests: () => invoke<PairRequest[]>("pair_requests"),
  pairGive: (request: PairRequest, typed: string) => invoke<{ state: PairState; left: number | null }>("pair_give", { request, typed }),
  pairRefuse: (id: string) => invoke<void>("pair_refuse", { id }),
  syncProgress: () => invoke<{ done: number; total: number }>("sync_progress"),
  lineSocketOpen: () => invoke<boolean>("line_socket_open"),
  lineLink: () => invoke<LineStatus>("line_link"),
  lineUnlink: () => invoke<LineStatus>("line_unlink"),
  lineSetCloud: (on: boolean) => invoke<LineStatus>("line_set_cloud", { on }),
  lineSyncNow: () => invoke<LineStatus>("line_sync_now"),
  /// The cloud copy (Settings › Privacy & permissions, cloud_copy.rs).
  cloudCopyStatus: () => invoke<CloudCopyStatus>("cloud_copy_status"),
  cloudCopyContents: () => invoke<CloudSection[]>("cloud_copy_contents"),
  cloudCopySet: (on: boolean) => invoke<CloudCopyStatus>("cloud_copy_set", { on }),
  cloudCopySyncNow: () => invoke<CloudCopyStatus>("cloud_copy_sync_now"),
  cloudCopyDelete: () => invoke<CloudCopyStatus>("cloud_copy_delete"),
  lineThread: () => invoke<LineThreadMessage[]>("line_thread"),
  lineSignOut: (site: string) => invoke<LineStatus>("line_sign_out", { site }),
  lineStopTask: () => invoke<LineStatus>("line_stop_task"),
  lineAddCard: (card: { name: string; number: string; expiry: string; cvv: string; address: string; capPurchase: number; capMonth: number }) =>
    invoke<LineStatus>("line_add_card", card),
  lineRemoveCard: (id: string) => invoke<LineStatus>("line_remove_card", { id }),
  lineWatch: () => invoke<void>("line_watch"),
  lineTasks: () => invoke<LineTaskRow[]>("line_tasks"),
  lineCurrentTask: () => invoke<LineTask | null>("line_current_task"),
  /// Agents with computers. The list is kept in memory
  /// (agentsStore) so the header and the chat show the agent you clicked
  /// at once instead of asking the server for the list on every switch
  /// (live 2026-10-14: a few seconds per switch, and the old agent's name
  /// in the header meanwhile).
  agentsList: () =>
    invoke<Agent[]>("agents_list").then(async (list) => {
      // Which one is the default agent, "Jelly", as the server marked it.
      const chief = await invoke<string | null>("agent_default_id").catch(() => null);
      const as = list.map((a) => (a.id === chief ? { ...a, is_default: true } : a));
      agentsStore.set(as);
      return as;
    }),
  /// The chat as this Mac last saw it, at once; `agentTurns` then refreshes it from the server.
  agentTurnsCached: (id: string) => invoke<AgentTurn[]>("agent_turns_cached", { id }),
  /// Which agent's chat is open (null: none), so its own lines raise no notice.
  agentViewing: (id: string | null) => invoke<void>("agent_viewing", { id }),
  agentFollows: (id: string) => invoke<AgentFollows>("agent_follows", { id }),
  agentSetFollows: (id: string, s: { reply?: boolean; meeting?: boolean; routine?: boolean; clips?: boolean }) => invoke<AgentFollows>("agent_set_follows", { id, reply: s.reply ?? null, meeting: s.meeting ?? null, routine: s.routine ?? null, clips: s.clips ?? null }),
  agentUnread: (ids: string[]) => invoke<Record<string, string>>("agent_unread", { ids }),
  agentCreate: (a: { name: string; mark: string; brief: string; mayGoogle: boolean; mayInbox: boolean; mayCard: boolean; mayMemory: boolean }) => invoke<Agent>("agent_create", a),
  agentUpdate: (id: string, patch: { name?: string; mark?: string; brief?: string; mayGoogle?: boolean; mayInbox?: boolean; mayCard?: boolean; mayMemory?: boolean }) =>
    invoke<Agent>("agent_update", { id, ...patch }),
  agentForget: (id: string) => invoke<void>("agent_forget", { id }),
  /// Coding jobs (coding.rs).
  codingStatus: () => invoke<CodingStatus>("coding_status"),
  codingAddFolder: () => invoke<CodingStatus>("coding_add_folder"),
  /// Connect a coding tool, step by step.
  codingSetupGet: () => invoke<CodingSetupState>("coding_setup_get"),
  /// Coding in one step: saved at once, then GitHub's list read again.
  codingView: () => invoke<CodingView>("coding_view"),
  codingViewRefresh: () => invoke<CodingView>("coding_view_refresh"),
  codingTick: (repo: string, on: boolean) => invoke<CodingView>("coding_tick", { repo, on }),
  codingCoderSet: (coder: string) => invoke<CodingView>("coding_coder_set", { coder }),
  codingReachRetry: (repo: string) => invoke<CodingView>("coding_reach_retry", { repo }),
  /// Where a job ran and why.
  codingJobPlace: (jobId: string) => invoke<CodingJobPlace | null>("coding_job_place", { jobId }),
  /// A job waiting for GitHub in an agent's chat.
  codingPending: (agentId: string) => invoke<CodingPending | null>("coding_pending", { agentId }),
  codingPendingContinue: (jobId: string) => invoke<boolean>("coding_pending_continue", { jobId }),
  codingPendingNotNow: (jobId: string) => invoke<boolean>("coding_pending_not_now", { jobId }),
  /// A coding job's plan agreed, with a one line change or without (job_trust.rs).
  codingPlanAnswer: (jobId: string, change?: string) => invoke<boolean>("coding_plan_answer", { jobId, change: change?.trim() ? change.trim() : null }),
  codingPlanDecline: (jobId: string) => invoke<boolean>("coding_plan_decline", { jobId }),
  codingCloudConnectStart: (service: string) => invoke<CloudConnect>("coding_cloud_connect_start", { service }),
  codingCloudConnectPoll: (service: string) => invoke<CloudConnect>("coding_cloud_connect_poll", { service }),
  codingCloudSaveKey: (service: string, key: string) => invoke<CloudConnect>("coding_cloud_save_key", { service, key }),
  codingCloudSetEnv: (envId: string) => invoke<NonNullable<CodingStatus["cloud"]>>("coding_cloud_set_env", { envId }),
  codingCloudDisconnect: (service: string) => invoke<NonNullable<CodingStatus["cloud"]>>("coding_cloud_disconnect", { service }),
  codingCloudRepos: (service: string) => invoke<string[]>("coding_cloud_repos", { service }),
  codingRemoveFolder: (path: string) => invoke<CodingStatus>("coding_remove_folder", { path }),
  agentCode: (id: string) => invoke<{ job: CodingJobView | null }>("agent_code", { id }),
  agentCodeAction: (id: string, jobId: string, action: "push" | "discard" | "stop") => invoke<void>("agent_code_action", { id, jobId, action }),
  /// Before Push: commits of the starting branch not on GitHub yet.
  codingPushCheck: (jobId: string) => invoke<{ base: string; unpublished: number }>("coding_push_check", { jobId }),
  codingPublishBase: (jobId: string) => invoke<void>("coding_publish_base", { jobId }),
  /// The open loop a job is for, when Dream handed it over.
  codingJobLoop: (jobId: string) => invoke<{ task_id: string; title: string } | null>("coding_job_loop", { jobId }),
  /// A finished job's card in the person's words; read by the model in the background when it never was.
  codingPresent: (agentId: string, jobId: string, card: CodingCardData) => invoke<CodingPresent>("coding_present", { agentId, jobId, card }),
  /// One loop's change as it sits in its job's folder (any job, not only the newest).
  codingLoopChange: (taskId: string) => invoke<LoopChange | null>("coding_loop_change", { taskId }),
  codingJobAct: (jobId: string, action: "push" | "discard") => invoke<string | null>("coding_job_act", { jobId, action }),
  /// A job's state as its work card says it; null when it is not on this computer.
  codingJobState: (jobId: string) => invoke<WorkState | null>("coding_job_state", { jobId }),
  /// A work card's act on this computer (the phone's `work_act`): the line to show.
  workCardAct: (a: { jobId?: string; taskId?: string; agentId?: string; act: "carry_on" | "tell"; text?: string }) => invoke<string>("work_card_act", a),
  codingOpenUrl: (url: string) => invoke<void>("coding_open_url", { url }),
  /// Dream (dream.rs).
  dreamSettings: () => invoke<DreamSettings>("dream_settings_get"),
  dreamSetSettings: (settings: DreamSettings) => invoke<DreamSettings>("dream_settings_set", { settings }),
  dreamReport: () => invoke<DreamReportView>("dream_report"),
  /// What Jelly keeps an eye on (watches.rs).
  listWatches: () => invoke<Watch[]>("list_watches"),
  yourWords: () => invoke<WordsView>("your_words"),
  yourWriting: () => invoke<WritingView>("your_writing"),
  setWritingOn: (on: boolean) => invoke<WritingView>("set_writing_on", { on }),
  removeWritingLesson: (id: string) => invoke<WritingView>("remove_writing_lesson", { id }),
  addWritingAvoid: (text: string) => invoke<WritingView>("add_writing_avoid", { text }),
  addYourWord: (kind: VocabRow["kind"], text: string, heard?: string) => invoke<WordsView>("add_your_word", { kind, text, heard: heard ?? null }),
  setYourWord: (id: string, state: "on" | "off") => invoke<WordsView>("set_your_word", { id, state }),
  setWordsLearning: (on: boolean) => invoke<WordsView>("set_words_learning", { on }),
  watchCard: () => invoke<WatchCardRow[]>("watch_card"),
  // "Sign in once" on the card: the Morning report agent asks for the sign-in.
  watchSignIn: (id: string) => invoke<void>("watch_signin", { id }),
  watchCardDismiss: () => invoke<void>("watch_card_dismiss"),
  setWatchEnabled: (id: string, on: boolean) => invoke<Watch[]>("set_watch_enabled", { id, on }),
  addWatch: (url: string, read: string) => invoke<Watch[]>("add_watch", { url, read }),
  declineWatch: (id: string) => invoke<Watch[]>("decline_watch", { id }),
  dreamHistory: () => invoke<DreamPass[]>("dream_history"),
  dreamStart: (text: string, kind: "code" | "docs" | "reply" | "research") => invoke<string>("dream_start", { text, kind }),
  dreamMarkSeen: () => invoke<void>("dream_mark_seen"),
  dreamDismiss: (taskId: string) => invoke<void>("dream_dismiss", { taskId }),
  dreamRunNow: () => invoke<boolean>("dream_run_now"),
  dreamLoopVerdict: (taskId: string) => invoke<DreamLoopVerdict>("dream_loop_verdict", { taskId }),
  /// What Jelly already made for this loop, or null.
  dreamWorkFor: (taskId: string) => invoke<DreamLoopWork | null>("dream_work_for", { taskId }),
  /// The last step this task's agent stopped before, or is doing now, or null.
  taskFinalStep: (taskId: string) => invoke<import("./finalStep").FinalStepStage | null>("task_final_step", { taskId }),
  dreamMakeAgentFor: (taskId: string) => invoke<string>("dream_make_agent_for", { taskId }),
  agentSend: (id: string, text: string) => invoke<AgentTurn[]>("agent_send", { id, text }),
  agentTurns: (id: string) => invoke<AgentTurn[]>("agent_turns", { id }),
  agentHello: (id: string) => invoke<AgentTurn[]>("agent_hello", { id }),
  agentFormSubmit: (id: string, formId: string, value: string) => invoke<void>("agent_form_submit", { id, formId, value }),
  agentShot: (id: string, task: string, step: number) => invoke<string | null>("agent_shot", { id, task, step }),
  agentStatus: (id: string) => invoke<AgentStatus>("agent_status", { id }),
  agentStopJob: (id: string) => invoke<void>("agent_stop_job", { id }),
  agentRefreshTask: (id: string) => invoke<void>("agent_refresh_task", { id }),
  agentPause: (id: string) => invoke<void>("agent_pause", { id }),
  agentResume: (id: string) => invoke<void>("agent_resume", { id }),
  agentTakeControl: (id: string) => invoke<LiveView>("agent_take_control", { id }),
  agentHandBack: (id: string, said: string | null) => invoke<void>("agent_hand_back", { id, said }),
  agentWatchUrl: (id: string) => invoke<LiveView | null>("agent_watch_url", { id }),
  agentRoutines: (id: string) => invoke<AgentRoutine[]>("agent_routines", { id }),
  agentRoutineSet: (id: string, routineId: string, enabled: boolean) => invoke<void>("agent_routine_set", { id, routineId, enabled }),
  agentRoutineDelete: (id: string, routineId: string) => invoke<void>("agent_routine_delete", { id, routineId }),
  agentRoutineRuns: (id: string) => invoke<AgentRoutineRuns>("agent_routine_runs", { id }),
  agentRoutineRun: (id: string, routineId: string) => invoke<void>("agent_routine_run", { id, routineId }),
  agentConnectedSites: () => invoke<ConnectedSite[]>("agent_connected_sites"),
  // Connectors: a service's own tools, by its address.
  connectorsList: () => invoke<Connector[]>("connectors_list"),
  connectorAdd: (name: string, url: string, clientId: string, clientSecret: string, token = "", env = "") => invoke<Connector[]>("connector_add", { name, url, clientId, clientSecret, token, env }),
  /// With no account: which catalogue apps take a token of the person's own, and where to make it.
  connectorRoutes: () => invoke<{ open: boolean; tokens: Record<string, string> }>("connector_routes"),
  connectorAddHostedToken: (id: string, token: string) => invoke<Connector[]>("connector_add_hosted_token", { id, token }),
  connectorConnect: (id: string) => invoke<Connector[]>("connector_connect", { id }),
  connectorConnectOffered: (name: string, url: string, agent?: string) => invoke<Connector>("connector_connect_offered", { name, url, agent: agent ?? null }),
  // Connected apps catalogue: an app by its id, and the agents that may use one.
  connectorAddHosted: (id: string, clientId = "", clientSecret = "") => invoke<Connector[]>("connector_add_hosted", { id, clientId, clientSecret }),
  connectorSetAgents: (id: string, agents: string[]) => invoke<Connector[]>("connector_set_agents", { id, agents }),
  connectorRemove: (id: string) => invoke<Connector[]>("connector_remove", { id }),
  connectorSetPerm: (id: string, tool: string, group: string, value: string) => invoke<Connector[]>("connector_set_perm", { id, tool, group, value }),
  agentConnectSite: (url: string) => invoke<void>("agent_connect_site", { url }),
  /// A site's login out of the agents' browser, the sign-in
  /// profile and every agent's cloud copy; Google's accounts, in order.
  agentDisconnectSite: (id: string) => invoke<string>("agent_disconnect_site", { id }),
  agentGoogleAccounts: () => invoke<string[]>("agent_google_accounts"),
  agentScreenStart: (id: string) => invoke<boolean>("agent_screen_start", { id }),
  agentScreenStop: (id: string) => invoke<void>("agent_screen_stop", { id }),
  agentScreenInput: (id: string, event: { method: string; params: Record<string, unknown> }) => invoke<void>("agent_screen_input", { id, event }),
  agentLibrary: (id: string) => invoke<AgentLibraryItem[]>("agent_library", { id }),
  agentLibraryAddText: (id: string, kind: "link" | "text", name: string, value: string) => invoke<AgentLibraryItem>("agent_library_add_text", { id, kind, name, value }),
  agentLibraryAddFile: (id: string, name: string, bytesB64: string) => invoke<AgentLibraryItem>("agent_library_add_file", { id, name, bytesB64 }),
  // A picture dropped on the chat goes into the Library from its path.
  agentLibraryAddPath: (id: string, path: string) => invoke<AgentLibraryItem>("agent_library_add_path", { id, path }),
  agentLibraryRemove: (id: string, item: string) => invoke<void>("agent_library_remove", { id, item }),
  agentLibraryFile: (id: string, item: string) => invoke<string>("agent_library_file", { id, item }),
  agentLibrarySave: (id: string, item: string, name: string) => invoke<string>("agent_library_save", { id, item, name }),
  // No account: a file of the agent's on this computer, opened or shown in Finder.
  agentLibraryOpen: (id: string, item: string, reveal: boolean) => invoke<string>("agent_library_open", { id, item, revealIt: reveal }),
  agentSignOut: (id: string, site: string) => invoke<void>("agent_sign_out", { id, site }),
  agentCurrentTask: (id: string) => invoke<LineTask | null>("agent_current_task", { id }),
  listPersonaPresets: () => invoke<[string, string, string][]>("list_persona_presets"),
  refreshFeatures: () => invoke<Record<string, boolean>>("refresh_features"),
  saveAboutYou: (about: AboutYou) => invoke<string[]>("save_about_you", { about }),
  setSignupSource: (source: string, detail?: string) =>
    invoke<void>("set_signup_source", { source, detail: detail ?? null }),
  /// A click on a paid plan's button, for the admin's "Ready to pay" list.
  recordPlanInterest: (plan: string, cycle: string, source: "billing" | "onboarding", currentPlan: string | null) =>
    invoke<void>("record_plan_interest", { plan, cycle, source, currentPlan }),
  getLaunchAtLogin: () => invoke<boolean>("get_launch_at_login"),
  setLaunchAtLogin: (enabled: boolean) => invoke<boolean>("set_launch_at_login", { enabled }),
  getBriefingSchedule: () => invoke<BriefingSchedule>("get_briefing_schedule"),
  setBriefingSchedule: (enabled: boolean, hour: number) =>
    invoke<BriefingSchedule>("set_briefing_schedule", { enabled, hour }),
  requestAccessibility: () => invoke<boolean>("request_accessibility"),
  /// Settings › Permissions: clears a stale entry, asks, opens the pane.
  allowAccessibility: () => invoke<boolean>("allow_accessibility"),
  checkScreenRecording: () => invoke<boolean>("check_screen_recording"),
  allowScreenRecording: () => invoke<boolean>("allow_screen_recording"),
  checkAppleNotesAccess: () => invoke<MicrophoneStatus>("check_apple_notes_access"),
  requestAppleNotesAccess: () => invoke<MicrophoneStatus>("request_apple_notes_access"),


  checkMicrophone: () => invoke<MicrophoneStatus>("check_microphone"),
  requestMicrophone: () => invoke<boolean>("request_microphone"),
  openPrivacySettings: (pane: string) => invoke<boolean>("open_privacy_settings", { pane }),

  checkSpeechRecognition: () => invoke<MicrophoneStatus>("check_speech_recognition"),
  requestSpeechRecognition: () => invoke<boolean>("request_speech_recognition"),

  getFirstRunComplete: () => invoke<boolean>("get_first_run_complete"),
  setFirstRunComplete: () => invoke<void>("set_first_run_complete"),
  /// An unfinished first run's step, kept with the app's data ("" = none).
  getOnboardingStep: () => invoke<string>("get_onboarding_step"),
  setOnboardingStep: (step: string) => invoke<void>("set_onboarding_step", { step }),
  resetFirstRun: () => invoke<void>("reset_first_run"),
  getIntelligenceTrack: () => invoke<"cloud" | "local" | "own_ai">("get_intelligence_track"),
  setIntelligenceTrack: (track: "cloud" | "local" | "own_ai") => invoke<"cloud" | "local" | "own_ai">("set_intelligence_track", { track }),
  getLocalIntelligenceInterest: () => invoke<boolean>("get_local_intelligence_interest"),
  setLocalIntelligenceInterest: (on: boolean) => invoke<boolean>("set_local_intelligence_interest", { on }),

  getObservationState: () => invoke<boolean>("get_observation_state"),
  setObservationState: (on: boolean) =>
    invoke<void>("set_observation_state", { on }),

  listInstructions: (kind: "emphasize" | "ignore") =>
    invoke<Instruction[]>("list_instructions", { kind }),
  addInstruction: (kind: "emphasize" | "ignore", text: string) =>
    invoke<Instruction>("add_instruction", { kind, text }),
  removeInstruction: (id: string) =>
    invoke<void>("remove_instruction", { id }),

  getDashboardStats: () => invoke<DashboardStats>("get_dashboard_stats"),
  getModelUsage: () => invoke<UsageSummary>("get_model_usage"),
  getLastReasoningBackend: () => invoke<LastBackend | null>("get_last_reasoning_backend"),
  // Background jobs that exhausted their retries. Non-zero means captures
  // silently went unprocessed -- see `failed_job_count` in commands.rs.
  // null when reasoning is working; a plain-language reason when it is not.
  reasoningTrouble: () => invoke<string | null>("reasoning_trouble"),
  failedJobCount: () => invoke<number>("failed_job_count"),
  retryFailedJobs: () => invoke<number>("retry_failed_jobs"),
  // Hosted backend sign-in. Opens the system browser and resolves once
  // the reader comes back from Google -- so it can sit pending for as long
  // as they take, and the caller must show a waiting state.
  // null in production, "staging" in a staging build.
  buildEnvironment: () => invoke<string | null>("build_environment"),
  signInWithGoogle: () => invoke<{ email: string; name: string }>("sign_in_with_google"),
  googleStatus: () => invoke<GoogleStatus>("google_status"),
  setGoogleClient: (id: string, secret: string) => invoke<GoogleStatus>("set_google_client", { id, secret }),
  // Calendly (calendly.rs, 2026-10-17): one Connect button, bookings read every 15 minutes.
  calendlyStatus: () => invoke<CalendlyStatus>("calendly_status"),
  connectCalendly: () => invoke<string>("connect_calendly"),
  connectCalendlyToken: (token: string) => invoke<string>("connect_calendly_token", { token }),
  syncCalendlyNow: () => invoke<number>("sync_calendly_now"),
  disconnectCalendly: () => invoke<void>("disconnect_calendly"),
  // Import memory (import.rs, 2026-11-17): pasted text, or a file the person picked.
  importMemoryText: (text: string) => invoke<ImportDone>("import_memory_text", { text }),
  importMemoryFile: (kind: "meetings_csv" | "dictation_zip" | "agent_memory" | "file", path: string) => invoke<ImportDone>("import_memory_file", { kind, path }),
  importChooseFile: (ext: string) => invoke<string | null>("import_choose_file", { ext }),
  // To-dos from what a person brings (brought.rs): "Find your first to-dos".
  findTodosInText: (text: string, label: string, whenMs?: number, kind?: "meeting" | "notes") =>
    invoke<FoundTodos>("find_todos_in_text", { text, label, whenMs: whenMs ?? null, kind: kind ?? null }),
  findFirstTodos: (sources: BroughtSource[]) => invoke<FirstTodosFound>("find_first_todos", { sources }),
  // "Allow" on the Apple Notes row (notes_read.rs): rejects with the sentence for the row.
  allowReadingNotes: () => invoke<void>("allow_reading_notes"),
  firstTodosOnScreen: (on: boolean) => invoke<void>("first_todos_on_screen", { on }),
  firstTodosStop: () => invoke<void>("first_todos_stop"),
  firstTodoDraft: () => invoke<TaskHelp | null>("first_todo_draft"),
  // Today's first chat (first_chat.rs, 2026-11-26).
  firstChatState: () => invoke<FirstChatState>("first_chat_state"),
  firstChatHide: () => invoke<void>("first_chat_hide"),
  firstChatSaid: (keys: string[]) => invoke<void>("first_chat_said", { keys }),
  // Supermemory (supermemory.rs, 2026-11-07): their own account, connected like Calendly.
  supermemoryStatus: () => invoke<SupermemoryStatus>("supermemory_status"),
  connectSupermemory: () => invoke<string>("connect_supermemory"),
  syncSupermemoryNow: () => invoke<number>("sync_supermemory_now"),
  setSupermemoryCopy: (on: boolean) => invoke<void>("set_supermemory_copy", { on }),
  disconnectSupermemory: () => invoke<void>("disconnect_supermemory"),
  // Edits (edits.rs, 2026-11-09): agents edit videos in Instagram's Edits on this Mac.
  editsStatus: () => invoke<EditsStatus>("edits_status"),
  connectEdits: (token: string) => invoke<{ screen: string }>("connect_edits", { token }),
  disconnectEdits: () => invoke<void>("disconnect_edits"),
  setEditsAutoOpen: (on: boolean) => invoke<void>("set_edits_auto_open", { on }),
  revealEditsClips: () => invoke<void>("reveal_edits_clips"),
  // "Your editing style": the video agent studies the videos they made in Edits.
  editsStyle: () => invoke<EditsStyle>("edits_style"),
  editsStudyStart: () => invoke<EditsStyle>("edits_study_start"),
  editsStudyStop: () => invoke<EditsStyle>("edits_study_stop"),
  // Clips dropped or picked, brought into Jelly's Clips folder, so people need not know where clips go.
  editsBringIn: (paths: string[], agent: string | null) => invoke<BroughtIn>("edits_bring_in", { paths, agent }),
  // "Choose clips on this Mac": the Mac's own file window; what is picked comes back as paths.
  editsChooseClips: () => invoke<string[]>("edits_choose_clips"),
  openEdits: () => invoke<void>("open_edits"),
  homeFeed: () => invoke<HomeFeed>("home_feed"),
  /// The calendar for the next two days (the inbox's Meetings).
  diaryAhead: () => invoke<CalendarItem[]>("diary_ahead"),
  pendingActions: (sessionId: string) => invoke<PendingAction[]>("pending_actions", { sessionId }),
  confirmAction: (id: string, choice?: string) => invoke<PendingAction>("confirm_action", { id, choice: choice ?? null }),
  /// The yes card's main button: exactly what it showed, once.
  approveAction: (id: string, seal: string) => invoke<PendingAction>("approve_action", { id, seal }),
  cancelAction: (id: string) => invoke<PendingAction | null>("cancel_action", { id }),
  editAction: (id: string, edit: object) => invoke<PendingAction>("edit_action", { id, edit }),
  answerOffer: (chatId: string, make: boolean) => invoke<[number, Offer] | null>("answer_offer", { chatId, make }),
  offerDone: (chatId: string, turn: number, state: "taken" | "dismissed") => invoke<void>("offer_done", { chatId, turn, state }),
  askInMain: (question: string) => invoke<void>("ask_in_main", { question }),
  offerDecided: (id: string, state: "taken" | "dismissed") => invoke<boolean>("offer_decided", { id, state }),
  readyLaterUntil: (id: string, until: number) => invoke<boolean>("ready_later_until", { id, until }),
  meetingNotesOffer: (meetingId: string) => invoke<Offer | null>("meeting_notes_offer", { meetingId }),
  meetingPrepOffer: (taskId: string) => invoke<Offer | null>("meeting_prep_offer", { taskId }),
  readyList: () => invoke<ReadyItem[]>("ready_list"),
  readyForChat: (chatId: string) => invoke<ReadyItem | null>("ready_for_chat", { chatId }),
  readyLater: (id: string) => invoke<boolean>("ready_later", { id }),
  readyDismiss: (id: string) => invoke<boolean>("ready_dismiss", { id }),
  connectGoogle: () => invoke<string>("connect_google"),
  syncGoogleNow: () => invoke<string[]>("sync_google_now"),
  disconnectGoogle: (forget: boolean) => invoke<void>("disconnect_google", { forget }),
  signedInAs: () => invoke<string | null>("signed_in_as"),
  // How this copy runs: an account, the person's own AI, or neither yet.
  accountMode: () => invoke<AccountMode>("account_mode"),
  // "Get Smart Jelly updates?", once, in the open build (email_updates.rs).
  emailUpdatesDue: () => invoke<boolean>("email_updates_due"),
  emailUpdatesDismiss: () => invoke<void>("email_updates_dismiss"),
  // Rejects with "bad_email" or "not_sent".
  emailUpdatesSubscribe: (email: string) => invoke<void>("email_updates_subscribe", { email }),
  // "Carry on where you left off" after sign-in (carry_on.rs, board 343).
  carryOnCheck: () => invoke<CarryOnCheck>("carry_on_check"),
  // Restarts the app when it worked; rejects with words to show.
  carryOnStart: () => invoke<void>("carry_on_start"),
  // `pick_ai`: no AI is set up yet, so the button is "Pick your AI" (board 344).
  carryOnSummary: () => invoke<{ text: string; pick_ai: boolean } | null>("carry_on_summary"),
  carryOnSeen: () => invoke<void>("carry_on_seen"),
  // The open build's first launch with the hosted app's data here
  // (carry_from_pro.rs, board 344). Start restarts the app when it worked
  // and rejects with words to show; Fresh restarts into a new start.
  proCarryCheck: () => invoke<{ mac: boolean } | null>("pro_carry_check"),
  proCarryStart: () => invoke<void>("pro_carry_start"),
  proCarryFresh: () => invoke<void>("pro_carry_fresh"),
  // "Bring over from Smart Jelly" in the open build's Settings (bring_over.rs,
  // owner 2026-12-11): a copy. Null when Smart Jelly's data is not here.
  // Start restarts the app when the copy is staged, and rejects with words
  // to show.
  bringOverCheck: () => invoke<{ mac: boolean; last: string | null } | null>("bring_over_check"),
  bringOverStart: () => invoke<void>("bring_over_start"),
  // A build whose data moved to the other: it only says so.
  movedAway: () => invoke<boolean>("moved_away"),
  movedOpenPro: () => invoke<void>("moved_open_pro"),
  movedQuit: () => invoke<void>("moved_quit"),
  // "Bring it back here": the hosted app restarts into itself; the open
  // build answers when its move may start. Rejects with words to show.
  movedBringBack: () => invoke<void>("moved_bring_back"),
  // "Try Smart Jelly", open build only (try_pro.rs). Nothing is sent.
  tryProDue: () => invoke<boolean>("try_pro_due"),
  tryProShown: () => invoke<void>("try_pro_shown"),
  // "Use the AI you already have instead". The app may restart into the
  // mode's own data folder, and then this never answers.
  turnOnOwnAi: () => invoke<AccountMode>("use_own_ai"),
  // Back from Connect your AI: the choice is undone, so sign-in works.
  leaveOwnAi: () => invoke<AccountMode>("leave_own_ai"),
  // Signed in: "Smart Jelly's servers" think again, not their own AI.
  useOurServers: () => invoke<AccountMode>("use_our_servers"),
  // The AI plans on this computer, each as its own app reports it.
  // `fresh` asks each app again ("Check again").
  aiAccounts: (fresh = false) => invoke<AiAccount[]>("ai_accounts", { fresh }),
  // Uses an account or the key, only after it answered one tiny question.
  // When it does not answer, nothing changes. Turning the no-account mode
  // on for the first time may restart the app, and then this never answers.
  aiAccountUse: (id: AiAccountId | "key") => invoke<OwnAiSwitched>("ai_account_use", { id }),
  // What thinks now, for the top bar; "ai-thinking-changed" carries the same.
  aiThinking: () => invoke<AiThinking>("ai_thinking"),
  aiAccountOptions: (id: AiAccountId) => invoke<AiAccountOptions>("ai_account_options", { id }),
  setAiAccountOptions: (id: AiAccountId, model: string, effort: string) => invoke<AiAccountOptions>("set_ai_account_options", { id, model, effort }),
  // One to-do done by the person's own AI app, with no account
  // (local_runner.rs). Its result comes back for their approval.
  localRunStart: (taskId: string) => invoke<LocalRun>("local_run_start", { taskId }),
  localRunStop: (taskId: string) => invoke<void>("local_run_stop", { taskId }),
  localRunStatus: () => invoke<LocalRun[]>("local_run_status"),
  // This reader's own month: plan, and what is left of the two metered
  // resources. null whenever it cannot be answered -- signed out, offline,
  // or a proxy without the route yet. A plan line that cannot be drawn is
  // simply not drawn.
  planStatus: () => invoke<PlanStatus | null>("plan_status"),
  redeemInvite: (code: string) => invoke<Redeemed>("redeem_invite", { code }),
  myInvites: () => invoke<MyInvite[]>("my_invites"),
  /// The paid plans' prices, or `{visible: false}` while the admin hides them.
  planPrices: () => invoke<PlanPrices | null>("plan_prices"),
  /// A Stripe link to open in the browser: checkout for a paid plan, or
  /// the portal to manage one. Rejects with the proxy's own words.
  billingLink: (kind: "checkout" | "portal" | "topup", plan?: "plus" | "pro" | "max", cycle?: "monthly" | "annual", trial?: boolean) =>
    invoke<string>("billing_link", { kind, plan: plan ?? null, cycle: cycle ?? null, trial: trial ?? false }),
  /// Changes the plan or cycle on the subscription in force (charged pro
  /// rata today), or keeps one that was cancelled. No browser.
  billingChange: (kind: "change" | "resume", plan?: "plus" | "pro" | "max", cycle?: "monthly" | "annual") =>
    invoke<void>("billing_change", { kind, plan: plan ?? null, cycle: cycle ?? null }),
  // The onboarding meeting (components/Tour.tsx): the notch, a helper
  // card, the menu-bar inbox, and the one real loop and note it makes.
  tourNotch: (kind: "offer" | "notes" | "say" | "unpin" | "notice" | "end", text?: string, body?: string) =>
    invoke<void>("tour_notch", { kind, text: text ?? null, body: body ?? null }),
  tourCard: (id: string, title: string, body: string, say?: string) => invoke<void>("tour_card", { id, title, body, say: say ?? null }),
  tourHideCard: () => invoke<void>("tour_hide_card"),
  tourInbox: (show: boolean) => invoke<void>("tour_inbox", { show }),
  tourLoopCreate: (description: string, quote: string) => invoke<string>("tour_loop_create", { description, quote }),
  tourLoopClose: (id: string, evidence: string) => invoke<boolean>("tour_loop_close", { id, evidence }),
  tourNoteCreate: (viewer: string, transcript: string, summary: string) => invoke<string>("tour_note_create", { viewer, transcript, summary }),
  tourCleanup: (taskId: string | null, noteId: string | null, remove: boolean) => invoke<void>("tour_cleanup", { taskId, noteId, remove }),
  signOut: () => invoke<void>("sign_out"),
  updateStatus: () => invoke<UpdateState>("update_status"),
  restartToUpdate: () => invoke<void>("restart_to_update"),
  /// Check for an update now; `ifStale` skips it when one ran minutes ago.
  checkForUpdates: (ifStale = false) => invoke<UpdateState>("check_for_updates", { ifStale }),
  /// "Update now": download the update a check found while automatic updates are off.
  installUpdate: () => invoke<UpdateState>("install_update"),
  setUpdateAuto: (on: boolean) => invoke<UpdateState>("set_update_auto", { on }),
  getJellyVoice: () => invoke<string>("get_jelly_voice"),
  setJellyVoice: (voice: string) => invoke<string>("set_jelly_voice", { voice }),
  // `[id, label]` per voice Jelly can speak with.
  listJellyVoices: () => invoke<[string, string][]>("list_jelly_voices"),
  getJellyLocalVoice: () => invoke<string>("get_jelly_local_voice"),
  setJellyLocalVoice: (voice: string) => invoke<string>("set_jelly_local_voice", { voice }),
  getJellyPersona: () => invoke<string>("get_jelly_persona"),
  setJellyPersona: (persona: string) => invoke<string>("set_jelly_persona", { persona }),
  previewJellyVoice: (voice?: string) => invoke<void>("preview_jelly_voice", { voice: voice ?? null }),
  listSystemVoices: () => invoke<[string, string, string][]>("list_system_voices"),
  // A live conversation with the voice agent: start, stop, and whether one
  // is running (however it was started).
  agentStart: () => invoke<void>("agent_start"),
  agentStop: () => invoke<void>("agent_stop"),
  agentActive: () => invoke<boolean>("agent_active"),
  // Builds the brief and has Jelly say it (a live conversation when signed
  // in, the overlay otherwise). Resolves once it has been handed over.
  playBriefing: () => invoke<void>("play_briefing"),
  hideSticky: () => invoke<void>("hide_sticky"),
  getCrossAppResolutionEnabled: () => invoke<boolean>("get_cross_app_resolution_enabled"),
  setCrossAppResolutionEnabled: (enabled: boolean) => invoke<boolean>("set_cross_app_resolution_enabled", { enabled }),
  getPeopleContextEnabled: () => invoke<boolean>("get_people_context_enabled"),
  setPeopleContextEnabled: (enabled: boolean) => invoke<boolean>("set_people_context_enabled", { enabled }),
  getWorldEntities: () => fresh<WorldEntity[]>("get_world_entities", undefined, "memory-forgot"),
  forgetWorldEntity: (name: string, kind: string) => invoke<void>("forget_world_entity", { name, kind }),
  getPeopleForReview: () => fresh<PersonSummary[]>("get_people_for_review", undefined, "memory-forgot"),
  confirmPersonRelation: (personId: string, relation: string) => invoke<void>("confirm_person_relation", { personId, relation }),
  confirmPersonFact: (personId: string, factType: string, value: string) =>
    invoke<void>("confirm_person_fact", { personId, factType, value }),
  rejectPersonFact: (personId: string, factType: string, value: string) =>
    invoke<void>("reject_person_fact", { personId, factType, value }),
  mergePeople: (keepId: string, absorbId: string) => invoke<boolean>("merge_people", { keepId, absorbId }),
  splitPersonAlias: (personId: string, appName: string, rawName: string) =>
    invoke<string | null>("split_person_alias", { personId, appName, rawName }),
  forgetPerson: (personId: string) => invoke<void>("forget_person", { personId }),
  // Forgetting, reviewed first: `forgetPreview` lists exactly what would
  // go; `forgetApply` does it and returns the manifest it verified.
  forgetPreview: (kind: string, id: string) => invoke<ForgetManifest>("forget_preview", { kind, id }),
  forgetApply: (kind: string, id: string) => invoke<ForgetManifest>("forget_apply", { kind, id }),
  relearnRecentConversations: () => invoke<number>("relearn_recent_conversations", {}),
  // Main-window chats (`kind = 'chat'` sessions), answered by the same
  // router as the voice panel.
  startChat: () => invoke<string>("start_chat"),
  listChats: () => fresh<ChatSummary[]>("list_chats", undefined, "chats-changed"),
  sendChat: (chatId: string, question: string, given?: { withScreen?: boolean; attachments?: ChatAttachment[] }) =>
    invoke<RoutedAnswer>("send_chat", { chatId, question, withScreen: given?.withScreen ?? null, attachments: given?.attachments ?? null }),
  /// Stop on the answer being written in this chat.
  stopChat: (chatId: string) => invoke<void>("stop_chat", { chatId }),
  /// Good (true), bad (false) or neither (null) on an answer.
  rateAnswer: (chatId: string, question: string, answer: string, good: boolean | null) =>
    invoke<void>("rate_answer", { chatId, question, answer, good }),
  /// What "On my screen" would read right now, or null.
  screenNow: () => invoke<AnswerSource | null>("screen_now"),
  deleteChat: (chatId: string) => invoke<boolean>("delete_chat", { chatId }),
  renameChat: (chatId: string, title: string) => invoke<void>("rename_chat", { chatId, title }),
  askRouted: (question: string, sessionId: string) =>
    invoke<RoutedAnswer>("ask_routed", { question, sessionId }),
  listSessions: () => invoke<Session[]>("list_sessions"),
  listEpisodes: () => invoke<Episode[]>("list_episodes"),
  episodesPending: () => invoke<number>("episodes_pending"),
  listWorkstreams: () => fresh<Workstream[]>("list_workstreams", undefined, "memory-forgot"),
  workstreamDetail: (id: string) => invoke<WorkstreamDetail | null>("workstream_detail", { id }),
  staleFacts: () => invoke<StaleFact[]>("stale_facts"),
  getProfile: () => fresh<ProfileView | null>("get_profile", undefined, "memory-forgot"),
  refreshProfile: () => invoke<ProfileView | null>("refresh_profile"),
  listProcedures: () => fresh<ProcedureView[]>("list_procedures", undefined, "memory-forgot"),
  confirmProcedure: (id: string) => invoke<void>("confirm_procedure", { id }),
  rejectProcedure: (id: string) => invoke<void>("reject_procedure", { id }),
  editProcedure: (id: string, title: string, body: string, steps: string[]) =>
    invoke<void>("edit_procedure", { id, title, body, steps }),
  teachProcedure: (kind: string, scope: string, title: string, body: string, steps: string[]) =>
    invoke<string>("teach_procedure", { kind, scope, title, body, steps }),
  learnProceduresNow: () => invoke<void>("learn_procedures_now"),
  getPortrait: () => fresh<PortraitView>("get_portrait", undefined, "memory-forgot"),
  confirmTrait: (id: string) => invoke<void>("confirm_trait", { id }),
  rejectTrait: (id: string) => invoke<void>("reject_trait", { id }),
  refreshPortraitNow: () => invoke<void>("refresh_portrait_now"),
  xSummary: (platform?: SocialPlatform) => invoke<XSummary>("x_summary", { platform: platform ?? null }),
  xPosts: (which: string, limit?: number, platform?: SocialPlatform) => invoke<XPost[]>("x_posts", { which, limit: limit ?? null, platform: platform ?? null }),
  startCollection: (name: string) => invoke<XCollection>("start_collection", { name }),
  stopCollection: () => invoke<void>("stop_collection"),
  listCollections: () => invoke<XCollection[]>("list_collections"),
  collectionPosts: (id: string, limit?: number) => invoke<XPost[]>("collection_posts", { id, limit: limit ?? null }),
  deleteCollection: (id: string) => invoke<void>("delete_collection", { id }),
  forgetXPosts: () => invoke<number>("forget_x_posts"),
  listSkills: () => invoke<SkillRow[]>("list_skills"),
  compileSkill: (kind: string, source?: string) => invoke<void>("compile_skill", { kind, source: source ?? null }),
  skillDetail: (id: string) => invoke<SkillDetail>("skill_detail", { id }),
  saveSkillSection: (id: string, title: string, body: string) => invoke<void>("save_skill_section", { id, title, body }),
  openSkillFolder: (id: string) => invoke<void>("open_skill_folder", { id }),
  // Memory › Skills and an agent's Skills tab.
  skillsAll: () => invoke<SkillsAll>("skills_all"),
  // From your AI apps and Move an agent here.
  bringInView: () => invoke<BringInView>("bring_in_view"),
  bringInNow: (skills: boolean, tools: boolean) => invoke<BringInView>("bring_in_now", { skills, tools }),
  skillsOfAgent: (agentId: string) => invoke<SkillCard[]>("skills_of_agent", { agentId }),
  skillText: (agentId: string | null, skillId: string) => invoke<string>("skill_text", { agentId, skillId }),
  skillsExportAll: () => invoke<string>("skills_export_all"),
  skillExport: (agentId: string | null, skillId: string) => invoke<string>("skill_export", { agentId, skillId }),
  deleteSkill: (id: string) => invoke<void>("delete_skill", { id }),
  xPostingGuide: (platform?: SocialPlatform) => invoke<string>("x_posting_guide", { platform: platform ?? null }),
  draftTopics: () => invoke<DraftTopic[]>("draft_topics"),
  writeDrafts: (topic: string, context: string | null, skills: string[], thread: boolean, platform: SocialPlatform) =>
    invoke<DraftSet>("write_drafts", { topic, context, skills, thread, platform }),
  markDraftPosted: (id: string, finalText: string) => invoke<void>("mark_draft_posted", { id, finalText }),
  myXPosts: (platform?: SocialPlatform) => invoke<MyXPost[]>("my_x_posts", { platform: platform ?? null }),
  draftGroups: (platform: SocialPlatform) => invoke<DraftGroup[]>("draft_groups", { platform }),
  editDraft: (id: string, text: string) => invoke<StudioDraft>("edit_draft", { id, text }),
  deleteDraft: (id: string) => invoke<void>("delete_draft", { id }),
  draftChecks: (text: string, platform: SocialPlatform) => invoke<DraftCheck[]>("draft_checks", { text, platform }),
  assistDraft: (text: string, ask: "finish" | "openings" | "tighten", platform: SocialPlatform) =>
    invoke<DraftAssist>("assist_draft", { text, ask, platform }),
  saveWords: (text: string, platform: SocialPlatform) => invoke<string>("save_words", { text, platform }),
  recentDrafts: () => invoke<{ topic: string; created_at: number; draft: StudioDraft }[]>("recent_drafts"),
  worldEntityHistory: (name: string, kind: string) =>
    invoke<WorldEntityVersion[]>("world_entity_history", { name, kind }),
  correctWorldEntity: (name: string, kind: string, summary: string, status?: string) =>
    invoke<boolean>("correct_world_entity", { name, kind, summary, status: status ?? null }),
  getEpisodeTurns: (episodeId: string) => invoke<SessionTurn[]>("get_episode_turns", { episodeId }),
  // Memory, editable (memory_edit.rs): every edit is the reader's word, kept through rewrites.
  editProfileSection: (title: string, body: string) => invoke<ProfileView | null>("edit_profile_section", { title, body }),
  addMemoryPerson: (name: string, relation: string, note: string) => invoke<string>("add_memory_person", { name, relation, note }),
  editMemoryPerson: (personId: string, name: string, relation: string, note: string) =>
    invoke<void>("edit_memory_person", { personId, name, relation, note }),
  addMemoryEntity: (name: string, kind: string, summary: string) => invoke<void>("add_memory_entity", { name, kind, summary }),
  editMemoryEntity: (name: string, kind: string, newName: string, summary: string, status?: string | null) =>
    invoke<void>("edit_memory_entity", { name, kind, newName, summary, status: status ?? null }),
  addMemoryWorkstream: (title: string, summary: string) => invoke<string>("add_memory_workstream", { title, summary }),
  editMemoryWorkstream: (id: string, title: string, summary: string) => invoke<void>("edit_memory_workstream", { id, title, summary }),
  editMemoryEpisode: (id: string, title: string, summary: string) => invoke<void>("edit_memory_episode", { id, title, summary }),
  editTrait: (id: string, statement: string, detail: string) => invoke<void>("edit_trait", { id, statement, detail }),
  memoryWrittenMarks: () => invoke<{ entities: string[]; workstreams: string[]; episodes: string[] }>("memory_written_marks"),
  exportMemory: () => invoke<{ path: string; folder: string } | null>("export_memory"),
  getRecordLeisure: () => invoke<boolean>("get_record_leisure"),
  setRecordLeisure: (on: boolean) => invoke<void>("set_record_leisure", { on }),
  dayNarrative: (dayStart: number) => invoke<string>("day_narrative", { dayStart }),
  // Backs Session History's expand-in-place transcript -- real You/Jelly
  // exchanges recorded while that session was open, empty for most
  // sessions (most captured activity is passive observation).
  getSessionTurns: (sessionId: string) =>
    invoke<SessionTurn[]>("get_session_turns", { sessionId }),

  getGuardState: () => invoke<GuardState>("get_guard_state"),
  pauseObservation: () => invoke<void>("pause_observation"),
  readThisNow: () => invoke<void>("read_this_now"),
  readThisAlways: () => invoke<void>("read_this_always"),
  resumeObservation: () => invoke<void>("resume_observation"),
  getNotchMode: () => invoke<NotchMode>("get_notch_mode"),
  setNotchMode: (mode: NotchMode) => invoke<NotchMode>("set_notch_mode", { mode }),
  getNotchLayout: () => invoke<NotchLayout>("get_notch_layout"),
  getUserName: () => invoke<string>("get_user_name"),
  openMainView: (view: string) => invoke<void>("open_main_view", { view }),
  openAgentInMain: (agentId: string) => invoke<void>("open_agent_in_main", { agentId }),
  openLoopInMain: (taskId: string) => invoke<void>("open_loop_in_main", { taskId }),
  openChatInMain: (chatId: string) => invoke<void>("open_chat_in_main", { chatId }),
  // Meeting briefs (meeting_brief.rs, 2026-10-16): on the prep page, a
  // number on Meetings until opened, and the notch opening the prep.
  meetingBriefFor: (taskId: string) => invoke<MeetingBrief | null>("meeting_brief_for", { taskId }),
  meetingBriefsUnseen: () => invoke<number>("meeting_briefs_unseen"),
  markMeetingBriefSeen: (taskId: string) => invoke<void>("mark_meeting_brief_seen", { taskId }),
  openMeetingPrepInMain: (taskId: string) => invoke<void>("open_meeting_prep_in_main", { taskId }),
  // Asking how it went (checkin.rs).
  listCheckins: () => invoke<CheckIn[]>("list_checkins"),
  checkinHappened: (taskId: string) => invoke<void>("checkin_happened", { taskId }),
  checkinUnderstand: (taskId: string, line: string) => invoke<CheckInProposal>("checkin_understand", { taskId, line }),
  checkinApply: (taskId: string, line: string, proposal: CheckInProposal) => invoke<void>("checkin_apply", { taskId, line, proposal }),
  /// Reads the line and saves it at once; undoable for a day.
  checkinAnswer: (taskId: string, line: string) => invoke<CheckInAnswered>("checkin_answer", { taskId, line }),
  checkinUndo: (taskId: string) => invoke<void>("checkin_undo", { taskId }),
  /// Open Loops' "Did these happen?": every check-in waiting on an answer.
  listCheckinsOpen: () => invoke<CheckIn[]>("list_checkins_open"),
  checkinLater: (taskId: string) => invoke<void>("checkin_later", { taskId }),
  listSweep: () => invoke<CheckIn[]>("list_sweep"),
  openInbox: (sweep?: boolean) => invoke<void>("open_inbox", { sweep: sweep ?? false }),
  // Meeting notes as Markdown files (notes_export.rs, 2026-10-22).
  copyMeetingNoteMarkdown: (id: string) => invoke<void>("copy_meeting_note_markdown", { id }),
  exportMeetingNote: (id: string) => invoke<string>("export_meeting_note", { id }),
  exportAllMeetingNotes: () => invoke<{ count: number; written: number; skipped: number; folder: string }>("export_all_meeting_notes"),
  /// The menu bar inbox's own way in and out, for when Jelly has no Dock icon.
  showMainWindow: () => invoke<void>("show_main_window"),
  quitApp: () => invoke<void>("quit_app"),
  setNotchHitRect: (x: number, y: number, width: number, height: number) => invoke<void>("set_notch_hit_rect", { x, y, width, height }),
  setUserName: (name: string) => invoke<string>("set_user_name", { name }),
  blindNow: () => invoke<void>("blind_now"),
  listBlindEvents: () => invoke<BlindEvent[]>("list_blind_events"),
  listEvents: () => invoke<PersistedEvent[]>("list_events"),
  // Real hybrid retrieval (architecture doc §2.4): keyword LIKE + semantic
  // vector search over NLContextualEmbedding vectors, re-ranked by
  // recency/frequency/similarity -- not just string matching.
  searchEvents: (query: string) => invoke<PersistedEvent[]>("hybrid_search", { query }),
  // The actual intelligence layer -- the Reflex model reading real
  // retrieved context and answering, not just returning matching rows.
  askJelly: (question: string) => invoke<AskResponse>("ask_jelly", { question }),
  // Voice overlay's version -- same pipeline, but attributed to the
  // overlay's own session explicitly rather than guessed at (see
  // `commands::ask_jelly_in_session`'s doc comment for why).
  askJellyInSession: (question: string, sessionId: string) =>
    invoke<AskResponse>("ask_jelly_in_session", { question, sessionId }),

  // Voice overlay -- on-device only, gated by `PrivacyGuard` exactly like
  // screen observation (see `speech.rs`/`commands::start_voice_listening`).
  checkVoiceAvailable: () => invoke<boolean>("check_voice_available"),
  /// Opens the voice overlay, exactly as the ⌥A hotkey does -- the
  /// same command, so the microphone is armed by the same event.
  openVoiceOverlay: () => invoke<void>("open_voice_overlay"),

  /// Speaks an answer aloud. Returns at once; completion arrives as the
  /// `"jelly-finished-speaking"` event, which is when the microphone may
  /// safely be re-armed.
  speakAnswer: (text: string) => invoke<void>("speak_answer", { text }),
  // For something read TO the reader: synthesised in one piece, so the
  // cloud voice does not pause at every chunk boundary.
  speakContinuous: (text: string) => invoke<void>("speak_continuous", { text }),
  stopSpeaking: () => invoke<void>("stop_speaking"),

  getWakeWordEnabled: () => invoke<boolean>("get_wake_word_enabled"),
  setWakeWordEnabled: (enabled: boolean) => invoke<boolean>("set_wake_word_enabled", { enabled }),

  startVoiceListening: () => invoke<string>("start_voice_listening"),
  // Re-arms the mic for the next question in an already-open voice
  // session -- what makes the overlay a real conversation instead of one
  // question per hotkey press.
  listenAgain: () => invoke<void>("listen_again"),
  stopVoiceListening: (sessionId: string) =>
    invoke<void>("stop_voice_listening", { sessionId }),
  hideOverlay: () => invoke<void>("hide_overlay"),
  presentOverlay: () => invoke<void>("present_overlay"),
  // Resizes the overlay window's height to match its real rendered
  // content (clamped server-side) -- see `Overlay.tsx`'s resize-to-content
  // effect and `resize_overlay`'s doc comment for the bug this fixes (a
  // fixed-size window leaving dead space below short conversations).
  resizeOverlay: (height: number) => invoke<void>("resize_overlay", { height }),
  // Best-effort grammar/homophone cleanup of a raw transcript before it's
  // treated as a real question -- see `commands::clean_voice_transcript`.
  // Always resolves (never rejects) with usable text: the raw input itself
  // if cleanup wasn't possible.
  cleanVoiceTranscript: (text: string) => invoke<string>("clean_voice_transcript", { text }),

  // WS2 rollout toggle -- read once at capture-engine Start time, off by
  // default (see `capture.rs`'s `WaitSource` doc comment). Toggling this
  // while observation is already running has no effect until the next
  // Start.
  getEventDrivenCaptureEnabled: () => invoke<boolean>("get_event_driven_capture_enabled"),
  setEventDrivenCaptureEnabled: (on: boolean) =>
    invoke<void>("set_event_driven_capture_enabled", { on }),

  // §5.1 retention -- manual purge is always available; auto-purge is a
  // separate off-by-default toggle (see `capture.rs`'s `maybe_auto_purge`).
  getRetentionDays: () => invoke<number>("get_retention_days"),
  setRetentionDays: (days: number) => invoke<void>("set_retention_days", { days }),
  getAutoPurgeEnabled: () => invoke<boolean>("get_auto_purge_enabled"),
  getMemoryGraph: () => fresh<GraphData>("get_memory_graph", undefined, "memory-forgot"),
  getMeetingAudio: () => invoke<MeetingAudioState>("get_meeting_audio"),
  probeSystemAudio: () => invoke<boolean>("probe_system_audio"),
  setMeetingAudio: (listening: boolean) => invoke<void>("set_meeting_audio", { listening }),
  setMeetingNotesAuto: (on: boolean) => invoke<void>("set_meeting_notes_auto", { on }),
  // Answering the offer. Nothing is heard until `acceptMeetingNotes` runs.
  acceptMeetingNotes: (service: string, helper = false, key?: string) =>
    invoke<void>("accept_meeting_notes", { service, helper, key: key ?? null }),
  frontendReady: (what: string) => invoke<void>("frontend_ready", { what }),
  upcomingMeetings: () => invoke<UpcomingMeeting[]>("upcoming_meetings"),
  preMeetingNotes: (taskId: string) => invoke<void>("pre_meeting_notes", { taskId }),
  answerPrepQuestion: (taskId: string, index: number, answer: string) =>
    invoke<MeetingPrep>("answer_prep_question", { taskId, index, answer }),
  setPrepParticipants: (taskId: string, names: string[]) =>
    invoke<MeetingPrep>("set_prep_participants", { taskId, names }),
  skipPrepQuestion: (taskId: string, index: number) => invoke<MeetingPrep>("skip_prep_question", { taskId, index }),
  dropPrediction: (taskId: string, index: number) => invoke<MeetingPrep>("drop_prediction", { taskId, index }),
  addPrediction: (taskId: string, point: string) => invoke<MeetingPrep>("add_prediction", { taskId, point }),
  rebuildMeetingPrep: (taskId: string) => invoke<MeetingPrep>("rebuild_meeting_prep", { taskId }),
  // The meeting helper: the card window, its dial, the agenda correction.
  hideCard: () => invoke<void>("hide_card_cmd"),
  helperState: () => invoke<HelperState>("helper_state"),
  setMeetingHelperMode: (mode: HelperMode) => invoke<HelperMode>("set_meeting_helper_mode", { mode }),
  helperSetAgenda: (text: string) => invoke<void>("helper_set_agenda", { text }),
  helperToggleQuiet: () => invoke<boolean>("helper_toggle_quiet"),
  helperDismissForCall: () => invoke<void>("helper_dismiss_for_call"),
  declineMeetingNotes: (key: string) => invoke<void>("decline_meeting_notes", { key }),
  stopMeetingNotes: () => invoke<void>("stop_meeting_notes"),
  listMeetingNotes: () => fresh<MeetingNote[]>("list_meeting_notes", undefined, "meeting-notes-changed"),
  // Notes Jelly was asked to write down, newest first. Capped server-side
  // at 30 — this feeds a 360px popover, not an archive.
  listJellyNotes: () => invoke<JellyNote[]>("list_jelly_notes"),
  helperHistory: () => invoke<HelperHistoryMeeting[]>("helper_history"),
  getGitWatch: () => invoke<GitWatch>("get_git_watch"),
  getUsagePing: () => invoke<boolean>("get_usage_ping"),
  setUsagePing: (on: boolean) => invoke<boolean>("set_usage_ping", { on }),
  usagePingPreview: () => invoke<Record<string, unknown>>("usage_ping_preview"),
  recordScreenView: (screen: string) => invoke<void>("record_screen_view", { screen }),
  meetingAssistAction: (action: "say" | "followups" | "factcheck" | "explain" | "recap") =>
    invoke<boolean>("meeting_assist_action", { action }),
  meetingAssistAsk: (question: string) => invoke<boolean>("meeting_assist_ask", { question }),
  helperShowNext: () => invoke<void>("helper_show_next"),
  resizeCard: (height: number) => invoke<void>("resize_card", { height }),
  modelAnswersStatus: () => invoke<{ enabled: boolean; count: number }>("model_answers_status"),
  clearModelAnswers: () => invoke<number>("clear_model_answers"),
  exportTrainingData: () => invoke<{ folder: string; files: string[]; examples: number }>("export_training_data"),
  exportReplayPrompts: () => invoke<{ folder: string; extraction: number; resolution: number; tasks_labelled: number }>("export_replay_prompts"),
  getMeetingAssistSettings: () => invoke<{ auto: boolean; suggest: boolean; private: boolean; opacity: number }>("get_meeting_assist_settings"),
  setMeetingAssistSettings: (s: { auto?: boolean; suggest?: boolean; private?: boolean; opacity?: number }) =>
    invoke<{ auto: boolean; suggest: boolean; private: boolean; opacity: number }>("set_meeting_assist_settings", s),
  setGitWatch: (on: boolean) => invoke<GitWatch>("set_git_watch", { on }),
  /// How ⌘⌥ asks: a tap starts Ask Jelly and the next tap stops it, or only a hold asks.
  getAskKeyMode: () => invoke<"tap_or_hold" | "hold">("get_ask_key_mode"),
  setAskKeyMode: (mode: "tap_or_hold" | "hold") => invoke<"tap_or_hold" | "hold">("set_ask_key_mode", { mode }),
  /// The features tour: Jelly says this step's line, when a Talk conversation is open.
  tourSay: (text: string) => invoke<boolean>("tour_say", { text }),
  tourClosed: () => invoke<void>("tour_closed"),
  getTapChord: () => invoke<boolean>("get_tap_chord"),
  setTapChord: (enabled: boolean) => invoke<boolean>("set_tap_chord", { enabled }),
  /// Switches for the Look kinds (2026-11-24); graphics is on Ask Jelly.
  openLoopsEnabled: () => invoke<boolean>("open_loops_enabled"),
  setOpenLoopsEnabled: (on: boolean) => invoke<boolean>("set_open_loops_enabled", { on }),
  lookSwitches: () => invoke<{ three_d: boolean; drawn: boolean }>("look_switches"),
  setLookSwitch: (kind: "3d" | "drawn" | "graphics", on: boolean) => invoke<{ three_d: boolean; drawn: boolean }>("set_look_switch", { kind, on }),
  /// Pre-meeting notes, a switch in Settings › Meetings.
  preMeetingNotesEnabled: () => invoke<boolean>("pre_meeting_notes_enabled"),
  setPreMeetingNotesEnabled: (on: boolean) => invoke<boolean>("set_pre_meeting_notes_enabled", { on }),
  getOverlayHotkey: () => invoke<string>("get_overlay_hotkey"),
  setOverlayHotkey: (chord: string) => invoke<string>("set_overlay_hotkey", { chord }),
  writeJellyNote: (title: string, body: string) => invoke<JellyNote | null>("write_jelly_note", { title, body }),
  sendTaskToAgent: (id: string) => invoke<DevExport>("send_task_to_agent", { id }),
  // What Jelly took out before anything left the machine — kinds only,
  // never values. Feeds the Activity Log's Protected tab.
  protectedReport: (days?: number) => invoke<ProtectedReport>("protected_report", { days: days ?? null }),
  // How far ahead of a deadline a reminder arrives, in minutes. 0 = at
  // the deadline itself.
  getReminderLeadMinutes: () => invoke<number>("get_reminder_lead_minutes"),
  setReminderLeadMinutes: (minutes: number) => invoke<void>("set_reminder_lead_minutes", { minutes }),
  deleteJellyNote: (id: string) => invoke<void>("delete_jelly_note", { id }),
  updateJellyNote: (id: string, title: string, body: string) =>
    invoke<JellyNote | null>("update_jelly_note", { id, title, body }),
  /// "Change this note": Jelly changes the note as asked, the old text kept.
  changeNote: (noteId: string, ask: string) => invoke<NoteChanged>("change_note", { noteId, ask }),
  noteTurns: (noteId: string) => invoke<NoteTurn[]>("note_turns", { noteId }),
  /// Types the note into the app behind Smart Jelly; what happened, in their words.
  typeNoteIntoApp: (noteId: string) => invoke<string>("type_note_into_app", { noteId }),
  getLiveTranscript: () => invoke<TranscriptUpdate>("get_live_transcript"),
  // Costs a model call, so it only runs when the reader asks for it.
  summariseMeeting: (id: string) => invoke<string>("summarise_meeting", { id }),
  saveMeetingMyNotes: (id: string, text: string) => invoke<boolean>("save_meeting_my_notes", { id, text }),
  // In-app self-test: the only place transcription can actually be
  // checked, since a bare test binary cannot hold the speech permission.
  // One recording, several languages. Which one handles code-switched
  // speech is not something that can be reasoned out.
  getCloudTranscription: () => invoke<boolean>("get_cloud_transcription"),
  setCloudTranscription: (enabled: boolean) => invoke<boolean>("set_cloud_transcription", { enabled }),
  // Gives the morning briefing now. Same path as the real one, without
  // the once-a-day guards, and it does not consume today's briefing.
  testMorningBriefing: () => invoke<void>("test_morning_briefing"),
  getCaptureSources: () => invoke<CaptureSources>("get_capture_sources"),
  // What left the Mac: every request, with its exact text (egress.rs).
  listEgress: () => invoke<EgressRow[]>("list_egress"),
  egressBody: (id: number) => invoke<string | null>("egress_body", { id }),
  egressToday: () => invoke<EgressSummary>("egress_today"),
  // Bring your own keys (Keychain; commands.rs).
  ownKeysStatus: () => invoke<OwnKeys>("own_keys_status"),
  setOwnOpenAiKey: (key: string) => invoke<OwnKeys>("set_own_openai_key", { key }),
  clearOwnOpenAiKey: () => invoke<OwnKeys>("clear_own_openai_key"),
  setOwnDeepgramKey: (key: string) => invoke<OwnKeys>("set_own_deepgram_key", { key }),
  clearOwnDeepgramKey: () => invoke<OwnKeys>("clear_own_deepgram_key"),
  // With no account: one voice key from the voice service they chose.
  setVoiceKey: (key: string) => invoke<OwnKeys>("set_voice_key", { key }),
  clearVoiceKey: () => invoke<OwnKeys>("clear_voice_key"),
  setOwnModel: (model: string) => invoke<OwnKeys>("set_own_model", { model }),
  setPreferRelay: (on: boolean) => invoke<OwnKeys>("set_prefer_relay", { on }),
  // With no account: the image key and background work on their key.
  setImageKey: (key: string) => invoke<OwnKeys>("set_image_key", { key }),
  clearImageKey: () => invoke<OwnKeys>("clear_image_key"),
  setBackgroundOnKey: (on: boolean) => invoke<OwnKeys>("set_background_on_key", { on }),
  // The onboarding apps step.
  knownApps: () => invoke<KnownApp[]>("known_apps"),
  /// What Smart Jelly reads: the apps and websites the reader chose.
  readingChoice: () => invoke<ReadingChoice>("reading_choice"),
  setReadingChoice: (apps: string[], sites: string[]) => invoke<void>("set_reading_choice", { apps, sites }),
  setReadNewSites: (on: boolean) => invoke<void>("set_read_new_sites", { on }),
  setReadAllApps: (on: boolean) => invoke<void>("set_read_all_apps", { on }),
  getObserveOnlyListed: () => invoke<boolean>("get_observe_only_listed"),
  setObserveOnlyListed: (on: boolean) => invoke<void>("set_observe_only_listed", { on }),
  getMcpStatus: () => invoke<McpStatus>("get_mcp_status"),
  mcpClients: () => invoke<McpClients>("mcp_clients"),
  connectMcpClient: (id: string) => invoke<void>("connect_mcp_client", { id }),
  disconnectMcpClient: (id: string) => invoke<void>("disconnect_mcp_client", { id }),
  reopenMcpClient: (id: string) => invoke<void>("reopen_mcp_client", { id }),
  agentAppsList: () => invoke<AgentApp[]>("agent_apps_list"),
  agentAppConnect: (id: string) => invoke<void>("agent_app_connect", { id }),
  agentAppDisconnect: (id: string) => invoke<void>("agent_app_disconnect", { id }),
  agentAppReopen: (id: string) => invoke<void>("agent_app_reopen", { id }),
  agentAppDetail: (id: string) => invoke<AgentAppDetail>("agent_app_detail", { id }),
  agentAppSetPerm: (id: string, which: keyof AgentAppPerms, on: boolean) => invoke<AgentAppPerms>("agent_app_set_perm", { id, which, on }),
  taskAssignee: (taskId: string) => invoke<TaskAssignee | null>("task_assignee", { taskId }),
  taskAssign: (taskId: string, kind: "jelly" | "agent" | "app", id: string) => invoke<TaskAssignee | null>("task_assign", { taskId, kind, id }),
  // Settings › Usage and Logins, 2026-11-26.
  creditUsage: (days: number, tz: number) => invoke<CreditUsage>("credit_usage", { days, tz }),
  creditUsageCsv: (days: number, tz: number) => invoke<string>("credit_usage_csv", { days, tz }),
  /// The last answer for a period, kept from the previous open, or null.
  creditUsageLast: (days: number) => invoke<CreditUsage | null>("credit_usage_last", { days }),
  loginsList: () => invoke<SavedLogin[]>("logins_list"),
  loginAdd: (site: string, username: string, password: string) => invoke<SavedLogin>("login_add", { site, username, password }),
  loginRemove: (id: string) => invoke<void>("login_remove", { id }),
  passwordManagers: () => invoke<PasswordManager[]>("password_managers"),
  passwordManagerConnect: (id: string) => invoke<PasswordManager>("password_manager_connect", { id }),
  passwordManagerDisconnect: (id: string) => invoke<PasswordManager>("password_manager_disconnect", { id }),
  setMcpEnabled: (enabled: boolean) => invoke<void>("set_mcp_enabled", { enabled }),
  getExportPolicy: () => invoke<string>("get_export_policy"),
  setExportPolicy: (policy: string) => invoke<void>("set_export_policy", { policy }),
  previewExport: () => invoke<unknown>("preview_export"),
  exportToAppleNotes: () => invoke<string>("export_to_apple_notes"),
  setAppExcluded: (appName: string, excluded: boolean) =>
    invoke<void>("set_app_excluded", { appName, excluded }),
  setAutoPurgeEnabled: (on: boolean) => invoke<void>("set_auto_purge_enabled", { on }),
  // Returns the count of events actually deleted.
  purgeEventsNow: () => invoke<number>("purge_events_now"),

  // Tasks (open-loops) engine -- see `commands.rs`'s task CRUD surface.
  // Every mutating call here also triggers a backend `"tasks-changed"`
  // event (see `types.ts`) that the Sidebar badge/an open Tasks view
  // listen for, so none of these wrappers need to manually refetch.
  listTasks: () => fresh<Task[]>("list_tasks", undefined, "tasks-changed"),
  // Documents the reader is working on that look like open tasks being
  // answered. Reported on the card, never auto-resolved.
  artifactWork: () => invoke<ArtifactWork[]>("artifact_work"),
  // Work in progress per open task, and the card's "Not yet" on a
  // looks-finished proposal.
  taskProgress: () => invoke<TaskProgress[]>("task_progress"),
  /// Each loop's one state, worked out from today's records.
  /// Stale then fresh: the last answer at once when the new one is slow,
  /// and "tasks-changed" when it lands different.
  loopStates: () => fresh<LoopState[]>("loop_states", undefined, "tasks-changed").then(keepLoopStates),
  /// The Ask Jelly chat kept with a loop ("Chat about this").
  loopChat: (taskId: string, create: boolean) => invoke<string | null>("loop_chat", { taskId, create }),
  progressNotYet: (taskId: string) => invoke<void>("progress_not_yet", { taskId }),
  /// "Not this" on the work Jelly tied to a loop: the link goes and stays gone.
  progressNotThis: (taskId: string) => invoke<boolean>("progress_not_this", { taskId }),
  // One flagship-model call, on click. Replaces pointing the general Q&A
  // pipeline at the task's title, which could only ever hand it back.
  helpWithTask: (taskId: string) => invoke<TaskHelp>("help_with_task", { taskId }),
  /// A quick note into Open Loops: "as_written" adds it as one to-do;
  /// "find" has the model list the to-dos in it, each with its reason.
  noteToLoops: (text: string, mode: "as_written" | "find") =>
    invoke<NoteLoops>("note_to_loops", { text, mode }),
  // The panel already on screen is sent back, not regenerated: a second
  // call would cost again and could return something else.
  saveTaskHelpToNotes: (taskId: string, help: TaskHelp) =>
    invoke<void>("save_task_help_to_notes", { taskId, help }),
  getTask: (id: string) => invoke<Task | null>("get_task", { id }),
  markTaskDone: (id: string) => invoke<void>("mark_task_done", { id }),
  // The permanent "not a task" correction -- distinct from the voice
  // overlay's ✕-close-popup action, which is local-only UI state with no
  // backend call at all (see `Overlay.tsx`).
  dismissTask: (id: string) => invoke<void>("dismiss_task", { id }),
  /// "Still on": keep a loop that had gone quiet.
  keepTask: (id: string) => invoke<void>("keep_task", { id }),
  taskKeptTimes: () => invoke<Record<string, number>>("task_kept_times"),
  snoozeTask: (id: string, untilTs: number) => invoke<void>("snooze_task", { id, untilTs }),

  // Mail triage (v9) -- see `commands.rs`'s mail CRUD surface. Every
  // mutating call here also triggers a backend `"mail-items-changed"`
  // event, the same pattern as the tasks wrappers just above.
  hidePopover: () => invoke<void>("hide_popover"),
  showPopover: () => invoke<void>("show_popover"),
  listMailItems: (states: MailItemState[]) => fresh<MailItem[]>("list_mail_items", { states }, "mail-items-changed"),
  markMailItemsSeen: (ids: string[]) => invoke<void>("mark_mail_items_seen", { ids }),
  keepMailItem: (id: string) => invoke<void>("keep_mail_item", { id }),
  dismissMailItem: (id: string) => invoke<void>("dismiss_mail_item", { id }),
  remindMailItemLater: (id: string, remindAt: number) => invoke<void>("remind_mail_item_later", { id, remindAt }),
  promoteMailItem: (id: string) => invoke<Task | null>("promote_mail_item", { id }),
  // Site-level scoping for browser-based comms apps (WhatsApp Web, Gmail,
  // etc.) -- a browser tab only counts toward extraction if its title
  // contains one of these, never the whole browser (see
  // `Storage::get_events_since_for_apps`'s doc comment for why: opting a
  // whole browser into the app allow-list would scan every page visited).
  /// The built-in browser sites, `[name, on]`, in Settings order.
  /// Apps and sites actually used lately, by the name Jelly matches on.
  sourceSuggestions: () => invoke<SourceSuggestions>("source_suggestions"),

  // Bypasses the ~30-60 minute catch-all scan cadence -- for a user who
  // doesn't want to wait, e.g. while actively testing whether a just-sent
  // message gets picked up. Real synchronous feedback (not fire-and-
  // forget): tells the caller apart whether Ollama wasn't reachable, no
  // matching activity was found, or activity was found but no task was in
  // it -- collapsing those into silence was the exact blind spot that made
  // this feature nearly impossible to debug live.
  runTaskExtractionNow: () => invoke<ExtractionScanResult>("run_task_extraction_now"),
  // Real, recently-captured browser tab titles -- lets a user see whether
  // a site keyword (e.g. "WhatsApp") actually shows up in what got
  // captured, rather than guessing blind at a silent no-op (some browsers'
  // deliberately minimal UI may not expose a normal page title at all).
  // Seeds the existing `ask_jelly` pipeline with a task's own description
  // -- deliberately no new prompting/retrieval logic (see
  // `commands::ask_jelly_about_task`'s doc comment). `sessionId` lets the
  // voice overlay attribute the exchange to its own session, same
  // optional-session pattern `askJelly`/`askJellyInSession` already split
  // into two variants for -- kept as one call here with an optional param
  // instead, since the seeding logic itself is identical either way.
  askJellyAboutTask: (taskId: string, sessionId?: string) =>
    invoke<AskResponse>("ask_jelly_about_task", { taskId, sessionId: sessionId ?? null }),
  // Fast pre-check tried by the voice overlay before the normal
  // `askJellyInSession` call -- `null` means "not a task question," and
  // the caller should fall through to the normal ask flow unchanged.
  tryTaskSummary: (question: string) => invoke<TaskSummaryResponse | null>("try_task_summary", { question }),
  // v8: background-window capture of allow-listed comms apps (the "task
  // appeared though I never opened WhatsApp" mechanism). On by default.
  getBackgroundCaptureEnabled: () => invoke<boolean>("get_background_capture_enabled"),
  setBackgroundCaptureEnabled: (on: boolean) => invoke<void>("set_background_capture_enabled", { on }),
  // v8: durable pipeline queue depth by kind/status.
  getPipelineStats: () => invoke<PipelineStat[]>("get_pipeline_stats"),
  // v8.4: undo an auto-completion (or any close).
  reopenTask: (id: string) => invoke<void>("reopen_task", { id }),
  // v8.3 structured memory.
  listConversations: (limit?: number) => invoke<Conversation[]>("list_conversations", { limit: limit ?? null }),
  listMentions: (limit?: number) => invoke<Mention[]>("list_mentions", { limit: limit ?? null }),
  getConversationMessages: (conversationId: string) =>
    invoke<Message[]>("get_conversation_messages", { conversationId }),
  // v8 8.2: Notification Center banners -> incoming messages (read from
  // Notification Center through Accessibility).
  getNotificationCaptureEnabled: () => invoke<boolean>("get_notification_capture_enabled"),
  setNotificationCaptureEnabled: (on: boolean) => invoke<void>("set_notification_capture_enabled", { on }),
  // Layer 2's unified review queue -- see `ReviewSignal`'s doc comment in
  // types.ts for the three collectors that feed it.
  listReviewSignals: (includeReviewed: boolean) =>
    fresh<ReviewSignal[]>("list_review_signals", { includeReviewed }, "review-changed"),
  trainingOverview: () => invoke<TrainingOverview>("training_overview"),
  backfillTrainingLibrary: () => invoke<number>("backfill_training_library"),
  markReviewSignalReviewed: (id: string, confirmed: boolean | null = null) =>
    invoke<void>("mark_review_signal_reviewed", { id, confirmed }),
};

/// A meeting's brief, written unasked before it (meeting_brief.rs).
export interface MeetingBrief {
  task_id: string;
  message: string;
  chat_id: string | null;
  created_at: number;
  seen_at: number | null;
}

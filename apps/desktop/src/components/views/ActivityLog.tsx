import { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type {
  CaptureLogEvent,
  Conversation,
  GuardState,
  Message,
  PersistedEvent,
  ProtectedReport,
  WatchingEvent,
} from "../../types";

/// What each pattern is, said the way a person would say it. A reader
/// should not have to know that "sk-ant-" is an Anthropic key to know
/// something was protected.
/// The checksum-validated identifiers. Real, but not a credential -- a
/// card number is not a password, and grouping them together would flatter
/// the "secrets removed" figure.
const PII_LABELS = new Set(["card_number", "aadhaar_number", "ssn", "account_reference"]);

/// Why the privacy guard looked away, in the reader's words.
const BLIND_LABEL: Record<string, string> = {
  file_pattern: "A file whose name says it holds secrets",
  app: "An app on the never-read list",
  window_title: "A window whose title said it was private",
  manual: "You paused it yourself",
};

const REDACTION_LABEL: Record<string, string> = {
  one_time_code: "One-time passcode",
  account_reference: "Account or customer reference",
  card_number: "Card number",
  aadhaar_number: "Aadhaar number",
  ssn: "Social security number",
  jwt: "Session token",
  auth_bearer_header: "Authorisation header",
  credential_assignment: "Password or key in text",
  private_key_block: "Private key",
  high_entropy: "Something that looked like a secret",
  aws_key: "AWS key",
  github_token: "GitHub token",
  github_fine_grained_pat: "GitHub token",
  stripe_key: "Stripe key",
  stripe_restricted_key: "Stripe key",
  anthropic_key: "Anthropic key",
  openai_key: "OpenAI key",
  openai_project_key: "OpenAI key",
  google_key: "Google key",
  google_oauth_secret: "Google OAuth client secret",
  google_oauth_token: "Google access token",
  google_refresh_token: "Google refresh token",
  hex_secret: "A long key in hex",
  gitlab_pat: "GitLab token",
  npm_token: "npm token",
  slack_token: "Slack token",
  sendgrid_key: "SendGrid key",
  notion_key: "Notion key",
  supabase_key: "Supabase key",
  digitalocean_token: "DigitalOcean token",
  huggingface_token: "Hugging Face token",
  posthog_key: "PostHog key",
  dockerhub_pat: "Docker Hub token",
};

const MAX_ENTRIES = 200;
const CONVERSATIONS_POLL_MS = 15_000;

function formatTime(tsMs: number): string {
  const d = new Date(tsMs);
  return d.toLocaleTimeString([], { hour12: false }) + `.${String(d.getMilliseconds()).padStart(3, "0")}`;
}

// A chat thread's messages are correctly sorted chronologically underneath
// (real bug, live 2026-09-06: the *display* dropped the date entirely, so a
// thread spanning midnight -- "20:21" and "20:22" from yesterday, "19:22"
// from today -- looked scrambled: 19:22 rendered as if it came before 20:22,
// when the actual order (yesterday entirely precedes today) was right all
// along). Dating every message removes the ambiguity outright, rather than
// only flagging the boundary a reader could still misread.
function formatMessageTime(tsMs: number): string {
  const d = new Date(tsMs);
  const datePart = d.toLocaleDateString([], { month: "short", day: "numeric" });
  const timePart = d.toLocaleTimeString([], { hour12: false }) + `.${String(d.getMilliseconds()).padStart(3, "0")}`;
  return `${datePart}, ${timePart}`;
}

function relativeTime(tsMs: number): string {
  const seconds = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
  if (seconds < 60) return "just now";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 7) return `${days}d ago`;
  return new Date(tsMs).toLocaleDateString();
}

// Persisted rows only carry full `content` (no `preview`/`latency_ms` --
// those are live-emit-only fields) -- derive the same shape the live path
// already renders so one list can show both without a special case per row.
function fromPersisted(e: PersistedEvent): CaptureLogEvent {
  const lines = e.content.split("\n").map((l) => l.trim()).filter(Boolean);
  return {
    ts_ms: e.ts_utc,
    app_name: e.app_name,
    source: e.source_type,
    node_count: 0,
    fragment_count: lines.length,
    char_count: e.char_count,
    redaction_count: e.redaction_count,
    latency_ms: 0,
    preview: lines.slice(0, 6).map((l) => l.slice(0, 140)),
    full_text: e.content,
    recapture_count: e.recapture_count,
    site: e.site,
  };
}

interface Props {
  observing: boolean;
  guardState: GuardState;
  guardReason: string | null;
}

export function ActivityLog({ observing, guardState, guardReason }: Props) {
  const [watching, setWatching] = useState<string | null>(null);
  const [entries, setEntries] = useState<CaptureLogEvent[]>([]);
  const [expanded, setExpanded] = useState<Set<string>>(new Set());

  // Structured per-thread view: `list_conversations`/`get_conversation_messages`
  // already keep every contact's history separate at the storage layer (v8.3
  // -- see `conversations.rs::structure_event_now`'s per-thread splitting).
  // The raw feed is the exact opposite by design (one row per capture tick,
  // everything a window exposed in one blob) -- useful for debugging what
  // was actually read off screen, but not for "what did Sinead say," so
  // it's a separate mode rather than always shown, and raw is the default.
  const [viewMode, setViewMode] = useState<"raw" | "chats" | "protected">("raw");
  const [conversations, setConversations] = useState<Conversation[]>([]);
  const [messagesByConv, setMessagesByConv] = useState<Record<string, Message[]>>({});
  const [expandedConvs, setExpandedConvs] = useState<Set<string>>(new Set());
  // Read inside the conversations poll below, whose interval closure is
  // created once and would otherwise only ever see the `expandedConvs`
  // that existed at mount.
  const expandedConvsRef = useRef(expandedConvs);
  useEffect(() => {
    expandedConvsRef.current = expandedConvs;
  }, [expandedConvs]);
  // One tab per app, not a flat mixed list -- each app's chats are only
  // ever meaningful next to each other, never next to another app's.
  const [activeAppTab, setActiveAppTab] = useState<string | null>(null);
  // Which thread is open right now, per app -- sourced *only* from the
  // live `capture-log` stream's `thread_title` (see that field's doc
  // comment in `capture.rs`). Never derived from `window_title`: for a
  // native app the OS window title is just the app's own name, not the
  // contact -- live 2026-09-01, that mistake badged a generic fallback
  // thread "open" instead of the real one.
  const [openThreadByApp, setOpenThreadByApp] = useState<Record<string, string>>({});

  const toggleExpanded = (key: string) => {
    setExpanded((prev) => {
      const next = new Set(prev);
      if (next.has(key)) {
        next.delete(key);
      } else {
        next.add(key);
      }
      return next;
    });
  };

  const loadConvMessages = (id: string) => {
    void api.getConversationMessages(id).then((msgs) => {
      setMessagesByConv((prev) => ({ ...prev, [id]: msgs }));
    });
  };

  const toggleConv = (id: string) => {
    setExpandedConvs((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
        if (!messagesByConv[id]) loadConvMessages(id);
      }
      return next;
    });
  };

  useEffect(() => {
    const unlistenLog = listen<CaptureLogEvent>("capture-log", (event) => {
      setEntries((prev) => [event.payload, ...prev].slice(0, MAX_ENTRIES));
      // The one place `thread_title` ever arrives -- see the field's doc
      // comment in `capture.rs`. A tick with no resolved thread (most
      // non-comms apps, or a low-coverage read) leaves the last known
      // value alone rather than clearing it.
      const title = event.payload.thread_title;
      if (title) {
        setOpenThreadByApp((prev) =>
          prev[event.payload.app_name] === title ? prev : { ...prev, [event.payload.app_name]: title },
        );
      }
    });
    const unlistenWatching = listen<WatchingEvent>("capture-watching", (event) => {
      setWatching(event.payload.app_name);
    });
    return () => {
      void unlistenLog.then((f) => f());
      void unlistenWatching.then((f) => f());
    };
  }, []);

  useEffect(() => {
  }, [guardState]);

  useEffect(() => {
    // Merged rather than replaced -- a live `capture-log` event may already
    // have landed via the listener above before this fetch resolves, and
    // this shouldn't clobber it.
    void api.listEvents().then((persisted) => {
      setEntries((prev) => [...prev, ...persisted.map(fromPersisted)].slice(0, MAX_ENTRIES));
    });
  }, []);

  useEffect(() => {
    let alive = true;
    // `last_opened_at` filters out the sidebar-preview contamination this
    // view used to show: WhatsApp's chat list previews every contact's
    // latest message so an unread task isn't missed, but a name that was
    // only ever seen that way -- never actually opened -- has no history
    // worth showing here (see its doc comment on `Conversation`).
    const load = () =>
      void api.listConversations(50).then((rows) => {
        if (!alive) return;
        setConversations(rows.filter((c) => c.last_opened_at !== null));
        // An already-expanded conversation only ever loaded its messages
        // once before -- the header's message count kept climbing on
        // every poll while the body below it silently stayed frozen at
        // whatever it was on first expand (live 2026-09-01: header said
        // "59 messages", the last several minutes of the conversation
        // never appeared below it).
        for (const id of expandedConvsRef.current) loadConvMessages(id);
      });
    load();
    const timer = setInterval(load, CONVERSATIONS_POLL_MS);
    return () => {
      alive = false;
      clearInterval(timer);
    };
  }, []);

  // Whichever conversation matches the live "open" thread for its app
  // auto-expands -- that's the one thing this section exists to surface
  // without a click; every other chat stays collapsed until asked for.
  useEffect(() => {
    for (const c of conversations) {
      if (openThreadByApp[c.app_name] === c.title && !expandedConvs.has(c.id)) {
        setExpandedConvs((prev) => new Set(prev).add(c.id));
        if (!messagesByConv[c.id]) loadConvMessages(c.id);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conversations, openThreadByApp]);

  const convApps = useMemo(
    () => Array.from(new Set(conversations.map((c) => c.app_name))).sort(),
    [conversations],
  );
  // Defaults to whichever app currently has an open thread, else the first
  // app alphabetically -- but only to *pick* a tab, never to yank the user
  // away from one they already chose.
  useEffect(() => {
    setActiveAppTab((prev) => {
      if (prev && convApps.includes(prev)) return prev;
      const openApp = convApps.find((a) => openThreadByApp[a]);
      return openApp ?? convApps[0] ?? null;
    });
  }, [convApps, openThreadByApp]);
  const shownConvs = useMemo(
    () => conversations.filter((c) => c.app_name === activeAppTab),
    [conversations, activeAppTab],
  );

  return (
    <section className="view">
      <div className="view-header">
        <div className="view-title">Activity Log</div>
        <div className="view-subtitle">
          What Jelly has read and remembered. Cleaned before it is stored, and kept across
          restarts.
        </div>
      </div>

      <GuardBanner
        observing={observing}
        guardState={guardState}
        guardReason={guardReason}
        watching={watching}
      />

      <div className="session-toolbar">
        <button className={`filter-chip${viewMode === "raw" ? " active" : ""}`} onClick={() => setViewMode("raw")}>
          Raw feed
        </button>
        <button
          className={`filter-chip${viewMode === "chats" ? " active" : ""}`}
          onClick={() => setViewMode("chats")}
        >
          Chats
        </button>
        <button
          className={`filter-chip${viewMode === "protected" ? " active" : ""}`}
          onClick={() => setViewMode("protected")}
        >
          Protected
        </button>
      </div>

      {viewMode === "protected" ? (
        <ProtectedPanel />
      ) : viewMode === "chats" ? (
        conversations.length === 0 ? (
          <div className="empty-state">
            Nothing structured yet. Chats show up here once Jelly has read at least one message
            in them.
          </div>
        ) : (
          <div className="conv-section">
            {convApps.length > 1 && (
              <div className="session-toolbar">
                {convApps.map((a) => (
                  <button
                    key={a}
                    className={`filter-chip${activeAppTab === a ? " active" : ""}`}
                    onClick={() => setActiveAppTab(a)}
                  >
                    {a}
                  </button>
                ))}
              </div>
            )}
            <div className="conv-list">
              {shownConvs.map((c) => {
                const isOpen = openThreadByApp[c.app_name] === c.title;
                const isExpanded = expandedConvs.has(c.id);
                const msgs = messagesByConv[c.id];
                return (
                  <div className="conv-card" key={c.id}>
                    <button className="conv-card-head" onClick={() => toggleConv(c.id)}>
                      <span className="conv-title">
                        {c.title || c.app_name}
                        <span className="conv-title-app"> · {c.app_name}</span>
                      </span>
                      {isOpen && <span className="badge completed">open</span>}
                      <span className="conv-meta">
                        {c.message_count} message{c.message_count === 1 ? "" : "s"} · last opened{" "}
                        {c.last_opened_at === null ? "never" : relativeTime(c.last_opened_at)}
                      </span>
                      <span className="conv-chevron">{isExpanded ? "−" : "+"}</span>
                    </button>
                    {isExpanded && (
                      <div className="conv-messages">
                        {msgs === undefined ? (
                          <div className="conv-messages-loading">Loading…</div>
                        ) : msgs.length === 0 ? (
                          <div className="conv-messages-loading">No stored messages yet.</div>
                        ) : (
                          msgs.map((m) => (
                            <div className={`conv-message ${m.direction}`} key={m.id}>
                              <div className="conv-message-meta">
                                {m.direction === "outgoing" ? "You" : m.sender ?? c.title} ·{" "}
                                {formatMessageTime(m.ts_utc)}
                              </div>
                              {m.reply_to_text && (
                                <div className="conv-message-reply">{m.reply_to_text}</div>
                              )}
                              <div className="conv-message-text">{m.text}</div>
                            </div>
                          ))
                        )}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        )
      ) : entries.length === 0 ? (
        <div className="empty-state">
          {observing
            ? "No captures yet. Switch to (or interact with) a focused app to see AX walks appear here."
            : "Nothing logged this session yet."}
        </div>
      ) : (
        <div className="log-list">
          {entries.map((e, i) => {
            const key = `${e.ts_ms}-${i}`;
            const isExpanded = expanded.has(key);
            return (
              <div className="log-entry" key={key}>
                <div className="log-entry-head">
                  <span className="log-time">{formatTime(e.ts_ms)}</span>
                  <span className="log-app">{e.site ? `${e.app_name} (${e.site})` : e.app_name}</span>
                  {e.source === "file" && <span className="source-badge">disk read</span>}
                  {e.source === "ax-bg" && <span className="source-badge">background</span>}
                  {e.source === "notification" && <span className="source-badge">notification</span>}
                  {e.source === "ocr" && <span className="source-badge">visual</span>}
                  {!!e.recapture_count && e.recapture_count > 1 && (
                    <span className="source-badge">seen {e.recapture_count}×</span>
                  )}
                  <span className="log-stats">
                    {(e.source === "ax" || e.source === "ax-bg" || e.source === "ocr") && (
                      <>nodes={e.node_count} · fragments={e.fragment_count} · </>
                    )}
                    chars={e.char_count}
                    {e.redaction_count > 0 && (
                      <span className="redaction-badge"> · {e.redaction_count} redacted</span>
                    )}{" "}
                    · {e.latency_ms}ms
                  </span>
                </div>
                {isExpanded ? (
                  <pre
                    className="log-preview log-full-text"
                    style={{ whiteSpace: "pre-wrap", wordBreak: "break-word", margin: 0 }}
                  >
                    {e.full_text}
                  </pre>
                ) : (
                  e.preview.length > 0 && (
                    <div className="log-preview">
                      {e.preview.map((line, j) => (
                        <div className="log-preview-line" key={j}>
                          {line}
                        </div>
                      ))}
                    </div>
                  )
                )}
                {e.full_text.length > 0 && (
                  <button className="log-expand-toggle" onClick={() => toggleExpanded(key)}>
                    {isExpanded ? "Show less" : "Show full entry"}
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}

      {/* Blind events used to render here, outside the tab switch, so they
          appeared under the raw feed and under Chats as well -- the same
          list three times, next to content it had nothing to do with.
          They belong in Protected, which is the tab about what Jelly did
          NOT read (2026-09-25). */}
    </section>
  );
}

function GuardBanner({
  observing,
  guardState,
  guardReason,
  watching,
}: {
  observing: boolean;
  guardState: GuardState;
  guardReason: string | null;
  watching: string | null;
}) {
  if (!observing) {
    return (
      <div className="watching-banner off">
        <span className="status-dot" />
        <span>Observation is off. Turn it on in Permissions to see live activity here.</span>
      </div>
    );
  }

  if (guardState === "blinded") {
    return (
      <div className="watching-banner blinded">
        <span className="status-dot blinded" />
        <span>
          Paused for privacy: {guardReason ?? "a privacy trigger matched"}. Capture is fully halted until this
          clears.
        </span>
      </div>
    );
  }

  if (guardState === "paused") {
    return (
      <div className="watching-banner paused">
        <span className="status-dot paused" />
        <span>Paused by you. Resume in Permissions to keep watching.</span>
      </div>
    );
  }

  return (
    <div className="watching-banner active">
      <span className="status-dot active" />
      {watching ? (
        <span>
          Now watching <strong>{watching}</strong>
        </span>
      ) : (
        <span>Waiting for a focused app…</span>
      )}
    </div>
  );
}

/// The Protected tab: what Jelly took out, and what it never read.
///
/// The most important thing in this view and the reason the whole view is
/// called "transparent by design". Everything else here shows what Jelly
/// KEPT; a reader has no way to check the other half unless it is written
/// down.
///
/// There is no value anywhere in this panel, by construction: the backend
/// records a pattern's name and nothing else.
///
/// Two halves, deliberately separated. "Removed" is text Jelly read and
/// then took out; "never read" is a window it refused to look at at all.
/// They were rendered as one undifferentiated list, which made a blind
/// event look like a redaction (2026-09-25).
function ProtectedPanel() {
  const [report, setReport] = useState<ProtectedReport | null>(null);
  const [days, setDays] = useState(7);

  useEffect(() => {
    void api.protectedReport(days).then(setReport).catch(() => setReport(null));
  }, [days]);

  if (!report) return <div className="empty-state">Checking what was protected…</div>;

  // Grouped by how sure the match is. Lumping them together makes an
  // entropy guess look like a confirmed credential, which flatters the
  // number and misleads the reader -- 526 "looked like a secret" next to
  // 5 real passcodes is not 531 secrets.
  const tierOf = (label: string) =>
    label === "high_entropy" ? 2 : PII_LABELS.has(label) ? 1 : 0;
  const tiers: { key: number; title: string; blurb: string }[] = [
    { key: 0, title: "Credentials", blurb: "Matched a known secret format exactly." },
    { key: 1, title: "Personal identifiers", blurb: "Checksum-validated, and named by the text around them." },
    { key: 2, title: "Possible secrets", blurb: "Looked random enough to be one. A guess, made in your favour." },
  ];
  const confirmed = report.kinds.filter((k) => tierOf(k.label) < 2).reduce((n, k) => n + k.count, 0);
  const guessed = report.kinds.filter((k) => tierOf(k.label) === 2).reduce((n, k) => n + k.count, 0);

  return (
    <div className="prot">
      <div className="prot-head">
        <div className="prot-stats">
          <div className="prot-stat">
            <span className="prot-n">{confirmed.toLocaleString()}</span>
            <span className="prot-l">secrets removed</span>
          </div>
          <div className="prot-stat">
            <span className="prot-n">{guessed.toLocaleString()}</span>
            <span className="prot-l">removed just in case</span>
          </div>
          <div className="prot-stat">
            <span className="prot-n">{report.blind_events.length.toLocaleString()}</span>
            <span className="prot-l">windows never read</span>
          </div>
          <div className="prot-stat is-quiet">
            <span className="prot-n">{report.events_in_window.toLocaleString()}</span>
            <span className="prot-l">captures, for scale</span>
          </div>
        </div>
        <div className="prot-range" role="group" aria-label="Time range">
          {[7, 30, 90].map((d) => (
            <button key={d} className={`prot-seg${days === d ? " active" : ""}`} onClick={() => setDays(d)}>
              {d}d
            </button>
          ))}
        </div>
      </div>

      <section className="prot-sec">
        <h3 className="prot-h">Removed before anything was stored</h3>
        <p className="prot-say">
          Taken out of what Jelly read <strong>before it reached the database</strong>, and so before it could
          reach a model. Jelly records the kind of thing it found, never the value, and never the text around it.
        </p>

        {report.kinds.length === 0 ? (
          <div className="empty-state">Nothing matched in this window.</div>
        ) : (
          /* Three columns, one per confidence tier. A tier usually holds
             one or two kinds, so a wrapping card grid left a single narrow
             box marooned in a wide column -- side by side, the width is
             carrying information instead of air (2026-09-25). */
          <div className="prot-tiers">
            {tiers.map((t) => {
              const kinds = report.kinds.filter((k) => tierOf(k.label) === t.key);
              return (
                <div className={`prot-tier tier-${t.key}`} key={t.key}>
                  <div className="prot-tier-head">
                    <span className="prot-tier-name">{t.title}</span>
                    <span className="prot-tier-blurb">{t.blurb}</span>
                  </div>
                  {kinds.length === 0 ? (
                    <div className="prot-kind is-none">
                      <span className="prot-kind-n">0</span>
                      <span className="prot-kind-name">Nothing matched</span>
                    </div>
                  ) : (
                    kinds.map((k) => (
                      <div className="prot-kind" key={k.label}>
                        <span className="prot-kind-n">{k.count.toLocaleString()}</span>
                        <span className="prot-kind-body">
                          <span className="prot-kind-name">
                            {REDACTION_LABEL[k.label] ?? k.label.replace(/_/g, " ")}
                          </span>
                          <span className="prot-kind-meta">
                            {k.app_count === 1 ? "1 app" : `${k.app_count} apps`} · {relativeTime(k.last_at)}
                          </span>
                        </span>
                      </div>
                    ))
                  )}
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Side by side: two short feeds, each ~40 chars of content, stacked
          full width left most of the row empty. */}
      <div className="prot-split">
      {report.recent.length > 0 && (
        <section className="prot-sec">
          <h3 className="prot-h">Most recent</h3>
          <div className="prot-rows">
            {report.recent.map((r, i) => (
              <div className="prot-row" key={`${r.created_at}-${i}`}>
                <span className={`prot-pip tier-${tierOf(r.label)}`} aria-hidden="true" />
                <span className="prot-row-kind">{REDACTION_LABEL[r.label] ?? r.label.replace(/_/g, " ")}</span>
                <span className="prot-row-app">{r.app_name || "unknown app"}</span>
                <span className="prot-row-time">{relativeTime(r.created_at)}</span>
              </div>
            ))}
          </div>
        </section>
      )}

      <section className="prot-sec">
        <h3 className="prot-h">Never read at all</h3>
        <p className="prot-say">
          A different thing from the list above: these are moments the privacy guard stopped Jelly looking, so
          there was nothing to scrub. Only what tripped it is recorded.
        </p>
        {report.blind_events.length === 0 ? (
          <div className="empty-state">Nothing tripped the privacy guard in this window.</div>
        ) : (
          <div className="prot-rows">
            {report.blind_events.map((b, i) => (
              <div className="prot-row" key={`${b.created_at}-${i}`}>
                <span className="prot-pip is-blind" aria-hidden="true" />
                <span className="prot-row-kind">{BLIND_LABEL[b.trigger_type] ?? b.trigger_type.replace(/_/g, " ")}</span>
                <span className="prot-row-app"><code>{b.detail}</code></span>
                <span className="prot-row-time">{relativeTime(b.created_at)}</span>
              </div>
            ))}
          </div>
        )}
      </section>
      </div>
    </div>
  );
}

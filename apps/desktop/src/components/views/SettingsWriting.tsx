import { onOs } from "../../lib/os";
import { useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import type { WritingDraft, WritingView } from "../../types";
import { SettingCard, SettingRow, Toggle } from "./SettingsRows";
import { Icon } from "../Icon";

/// Settings › Your writing, so the reader can tell whether a piece
/// really tried to sound like them.
/// Every message Jelly wrote for the reader, what it first wrote, what it
/// typed in their voice, what they really sent, and what it learned.
/// Measured against their own sent messages (`your_voice.rs`).

function formatTimestamp(ts: number): string {
  return new Date(ts).toLocaleString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" });
}

const PURPOSE: Record<string, string> = { talk: "Talk", ask: "Ask Jelly", reply_card: "Tasks", email: "Email" };

/// What a piece Jelly wrote is (`task_help::write_piece`), and a note it kept.
const KIND: Record<string, string> = {
  article: "Article", post: "Post", email: "Email", script: "Script", speech: "Speech",
  report: "Report", document: "Document", bio: "Bio", note: "Note",
};

/// A long piece in one short line: the list shows where it starts, the
/// Notepad has the whole of it.
function preview(text: string): string {
  const one = text.split(/\s+/).join(" ").trim();
  return one.length > 240 ? `${one.slice(0, 240).trimEnd()}…` : one;
}

function pct(c: [number, number]): number | null {
  return c[0] > 0 ? Math.round((100 * c[1]) / c[0]) : null;
}

function Score({ score }: { score: number | null }) {
  if (score == null) return <span className="yv-score is-none">not measured</span>;
  const tone = score >= 80 ? "is-high" : score >= 60 ? "is-mid" : "is-low";
  return (
    <span className={`yv-score ${tone}`}>
      <i aria-hidden="true"><b style={{ width: `${Math.max(6, Math.min(100, score))}%` }} /></i>
      {score}%
    </span>
  );
}

/// A piece Jelly wrote (an article, a post, a note it kept): its title,
/// what it wrote and how that sounds like them, and their edit of it in the
/// Notepad, which is what teaches the next one.
function PieceRow({ d }: { d: WritingDraft }) {
  const kind = KIND[d.kind ?? ""] ?? "Piece";
  return (
    <div className="yv-draft">
      <div className="yv-draft-head">
        <span>{d.title || kind}</span>
        <span>{kind}{d.app && d.app !== "Notepad" ? ` for ${d.app}` : ""} · {formatTimestamp(d.at)}</span>
      </div>
      <div className="yv-line">
        <span className="yv-line-label">Jelly wrote</span>
        <span className="yv-line-text">{preview(d.text)}</span>
        <Score score={d.score} />
      </div>
      <div className={`yv-line is-sent${d.outcome === "edited" ? " is-edited" : ""}`}>
        <span className="yv-line-label">Your edit</span>
        {d.outcome === "edited" && <span className="yv-line-text">{preview(d.sent_text ?? "")}</span>}
        {d.outcome === "sent_as_is" && <span className="yv-line-text yv-same"><Icon name="check" size={13} /> Kept as Jelly wrote it</span>}
        {d.outcome !== "edited" && d.outcome !== "sent_as_is" && <span className="yv-line-text yv-quiet">Not edited</span>}
        {d.outcome === "edited" ? <Score score={d.sent_score ?? null} /> : <span />}
      </div>
      {d.learned.length > 0 && (
        <div className="yv-line is-learned">
          <span className="yv-line-label">Jelly learned</span>
          <span className="yv-tags">{d.learned.map((l) => <span key={l}>{l}</span>)}</span>
          <span />
        </div>
      )}
    </div>
  );
}

function DraftRow({ d }: { d: WritingDraft }) {
  if (d.purpose === "piece") return <PieceRow d={d} />;
  const where = [d.app, d.thread].filter(Boolean).join(" · ");
  return (
    <div className="yv-draft">
      <div className="yv-draft-head">
        <span>{where}</span>
        <span>{PURPOSE[d.purpose] ?? d.purpose} · {formatTimestamp(d.at)}</span>
      </div>
      {d.first_try && (
        <div className="yv-line is-first">
          <span className="yv-line-label">Jelly's first try</span>
          <span className="yv-line-text">{d.first_try}</span>
          <Score score={d.first_score} />
        </div>
      )}
      <div className="yv-line">
        <span className="yv-line-label">{d.first_try ? "In your voice" : "Offered"}</span>
        <span className="yv-line-text">{d.text}</span>
        <Score score={d.score} />
      </div>
      <div className={`yv-line is-sent${d.outcome === "edited" ? " is-edited" : ""}`}>
        <span className="yv-line-label">You sent</span>
        {d.outcome === "sent_as_is" && <span className="yv-line-text yv-same"><Icon name="check" size={13} /> As Jelly wrote it</span>}
        {d.outcome === "edited" && <span className="yv-line-text">{d.sent_text}</span>}
        {d.outcome === "waiting" && <span className="yv-line-text yv-quiet">Not sent yet</span>}
        {d.outcome === "not_sent" && <span className="yv-line-text yv-quiet">Not sent</span>}
        <span />
      </div>
      {d.learned.length > 0 && (
        <div className="yv-line is-learned">
          <span className="yv-line-label">Jelly learned</span>
          <span className="yv-tags">{d.learned.map((l) => <span key={l}>{l}</span>)}</span>
          <span />
        </div>
      )}
    </div>
  );
}

export function SettingsWriting() {
  const [view, setView] = useState<WritingView | null>(null);
  const [draft, setDraft] = useState("");
  const [showAll, setShowAll] = useState(false);

  useEffect(() => {
    void api.yourWriting().then(setView).catch(() => {});
  }, []);

  if (!view) return null;
  const act = (p: Promise<WritingView>) => void p.then(setView).catch(() => {});
  const now = pct(view.this_month);
  const before = pct(view.last_month);
  const shown = showAll ? view.drafts : view.drafts.slice(0, 3);

  return (
    <>
      <SettingCard>
        <SettingRow
          label="Write in my voice"
          desc={onOs("When Jelly writes a message for you, it reads how you write to that person first and keeps the version that sounds most like you. It learns from what you change before sending. Kept on this Mac.", "When Jelly writes a message for you, it reads how you write to that person first and keeps the version that sounds most like you. It learns from what you change before sending. Kept on this PC.")}
          control={<Toggle on={view.on} label="Write in my voice" onChange={(on) => act(api.setWritingOn(on))} />}
        />
      </SettingCard>

      <div className="yv-stats">
        <div>
          <span>Sent without changes, last 30 days</span>
          <span className="yv-stat-line">
            <strong>{now === null ? "None yet" : `${view.this_month[1]} of ${view.this_month[0]}`}</strong>
            {now !== null && before !== null && now !== before && (
              <em className={now > before ? "is-better" : "is-worse"}>{now > before ? `up from ${before}%` : `down from ${before}%`}</em>
            )}
          </span>
        </div>
        <div>
          <span>Sounds like you, on average</span>
          <strong>{view.average === null ? "Not yet" : `${view.average}%`}</strong>
        </div>
        <div>
          <span>Measured on</span>
          <strong>{view.measured_on.toLocaleString()}</strong>
          <small>of your sent messages</small>
        </div>
      </div>

      <section className="set-card">
        <h3 className="set-card-title yv-title">Recent drafts<span>100% reads like a typical message of yours</span></h3>
        <div className="set-rows">
          {shown.map((d) => <DraftRow key={d.id} d={d} />)}
          {!showAll && view.drafts.length > 3 && (
            <button type="button" className="yv-more" onClick={() => setShowAll(true)}>Show all {view.drafts.length}</button>
          )}
        </div>
      </section>

      <section className="set-card">
        <h3 className="set-card-title yv-title">Learned from your edits<span>Jelly follows these next time</span></h3>
        <div className="set-rows">
          {view.lessons.map((l) => (
            <div className="yv-lesson" key={l.id}>
              <span>
                <strong>{l.text}</strong>
                <small>{l.scope || "Everywhere"} · seen {l.count === 1 ? "once" : l.count === 2 ? "twice" : `${l.count} times`}</small>
              </span>
              <button type="button" className="yv-remove" aria-label={`Remove ${l.text}`} title="Remove" onClick={() => act(api.removeWritingLesson(l.id))}>
                <Icon name="xmark" size={13} />
              </button>
            </div>
          ))}
        </div>
      </section>

      <SettingCard title="Words Jelly won't use for you">
        <div className="yv-avoid">
          {view.avoid.map((a) => (
            <span key={a.id} className={`yv-chip${a.scope === "cut" ? " is-cut" : ""}`}>
              {a.text}
              <button type="button" aria-label={`Allow ${a.text}`} title="Allow it" onClick={() => act(api.removeWritingLesson(a.id))}>
                <Icon name="xmark" size={11} />
              </button>
            </span>
          ))}
        </div>
        <form
          className="yv-add"
          onSubmit={(e) => {
            e.preventDefault();
            if (!draft.trim()) return;
            act(api.addWritingAvoid(draft.trim()));
            setDraft("");
          }}
        >
          <input value={draft} onChange={(e) => setDraft(e.target.value)} placeholder="Add a phrase you'd never say" aria-label="Add a phrase" />
          <button type="submit" className="yv-primary" disabled={!draft.trim()}>Add</button>
        </form>
        <p className="yv-note">Jelly starts with phrases AI tends to write and leaves out any you use yourself. The darker ones you cut from its drafts.</p>
      </SettingCard>
    </>
  );
}

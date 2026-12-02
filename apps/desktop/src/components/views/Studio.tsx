import { Fragment, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { listen } from "@tauri-apps/api/event";
import { api } from "../../lib/tauri";
import type { DraftSet, DraftSuggestion, DraftTopic, MyXPost, SkillDetail, SkillRow, SocialPlatform, StudioDraft, XCollection, XPost, XSummary } from "../../types";

/// Studio (2026-10-07).
///
/// Posts for X and LinkedIn (one switch, the platform kept
/// apart in skills, drafting and outcomes), from what Smart Jelly reads
/// there while the reader scrolls in Chrome (`social.rs`, `linkedin.rs`): collections they name and fill themselves,
/// skills compiled from those posts (`skills.rs`), and the built-in guide
/// to posting on X, and drafting (`drafts.rs`). Collections are
/// the reader's own -- nothing here is about any one kind of post
/// (2026-10-07). This screen never posts anything.

type Page = { page: "home" } | { page: "skill"; id: string } | { page: "guide" } | { page: "draft"; skill?: string };

const DAY = 86_400_000;

function ago(ms: number | null | undefined): string {
  if (!ms) return "never";
  const m = Math.floor((Date.now() - ms) / 60_000);
  if (m < 1) return "just now";
  if (m < 60) return `${m} minute${m === 1 ? "" : "s"} ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h} hour${h === 1 ? "" : "s"} ago`;
  const d = Math.floor((Date.now() - ms) / DAY);
  if (d === 1) return "yesterday";
  return new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" });
}

function day(ms: number | null): string {
  return ms ? new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "short" }) : "";
}

function num(n: number | null): string {
  if (n == null) return "0";
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 10_000) return `${Math.round(n / 1000)}K`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)}K`;
  return String(n);
}

function plural(n: number | null, one: string, many: string): string {
  return `${num(n)} ${(n ?? 0) === 1 ? one : many}`;
}

function initials(name: string): string {
  return name.split(/\s+/).filter(Boolean).slice(0, 2).map((w) => w[0]?.toUpperCase() ?? "").join("") || "·";
}

const KIND_LABEL: Record<string, string> = { taste: "Taste", pattern: "Pattern", style: "Style", voice: "Voice", guide: "Guide" };

// ------------------------------------------------------------ markdown

/// `**bold**`, `*italic*`, `` `code` `` and [links](url), as elements --
/// never as HTML, since skill files hold other people's words.
function inline(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /(\*\*[^*]+\*\*|\*[^*\s][^*]*\*|_[^_\s][^_]*_|`[^`]+`|\[[^\]]+\]\([^)]+\))/g;
  let last = 0;
  let m: RegExpExecArray | null;
  let k = 0;
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const t = m[0];
    if (t.startsWith("**")) out.push(<strong key={k++}>{t.slice(2, -2)}</strong>);
    else if (t.startsWith("`")) out.push(<code key={k++}>{t.slice(1, -1)}</code>);
    else if (t.startsWith("[")) {
      const lm = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(t);
      out.push(lm ? <a key={k++} href={lm[2]} target="_blank" rel="noreferrer">{lm[1]}</a> : t);
    } else out.push(<em key={k++}>{t.slice(1, -1)}</em>);
    last = m.index + t.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

/// Enough markdown for the guide and a skill: headings, paragraphs, lists,
/// quotes and tables.
function Markdown({ text }: { text: string }) {
  const lines = text.replace(/^---\n[\s\S]*?\n---\n/, "").split("\n");
  const blocks: ReactNode[] = [];
  let i = 0;
  let k = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    if (line.startsWith("|")) {
      const rows: string[][] = [];
      while (i < lines.length && lines[i].startsWith("|")) {
        const cells = lines[i].trim().replace(/^\||\|$/g, "").split("|").map((c) => c.trim());
        if (!cells.every((c) => /^:?-+:?$/.test(c))) rows.push(cells);
        i++;
      }
      const [head, ...body] = rows;
      blocks.push(
        <div className="st-table-wrap" key={k++}>
          <table className="st-table">
            <thead><tr>{head.map((c, j) => <th key={j}>{inline(c)}</th>)}</tr></thead>
            <tbody>{body.map((r, ri) => <tr key={ri}>{r.map((c, j) => <td key={j}>{inline(c)}</td>)}</tr>)}</tbody>
          </table>
        </div>,
      );
      continue;
    }
    const h = /^(#{1,4})\s+(.*)$/.exec(line);
    if (h) {
      const level = h[1].length;
      const content = inline(h[2]);
      blocks.push(level <= 1 ? <h2 key={k++}>{content}</h2> : level === 2 ? <h3 key={k++}>{content}</h3> : <h4 key={k++}>{content}</h4>);
      i++;
      continue;
    }
    if (/^\s*([-*]|\d+\.)\s+/.test(line)) {
      const ordered = /^\s*\d+\./.test(line);
      const items: string[] = [];
      while (i < lines.length && (/^\s*([-*]|\d+\.)\s+/.test(lines[i]) || (/^\s{2,}\S/.test(lines[i]) && items.length))) {
        if (/^\s*([-*]|\d+\.)\s+/.test(lines[i])) items.push(lines[i].replace(/^\s*([-*]|\d+\.)\s+/, ""));
        else items[items.length - 1] += " " + lines[i].trim();
        i++;
      }
      const list = items.map((it, j) => <li key={j}>{inline(it)}</li>);
      blocks.push(ordered ? <ol key={k++}>{list}</ol> : <ul key={k++}>{list}</ul>);
      continue;
    }
    if (line.startsWith(">")) {
      const q: string[] = [];
      while (i < lines.length && lines[i].startsWith(">")) { q.push(lines[i].replace(/^>\s?/, "")); i++; }
      blocks.push(<blockquote key={k++}>{q.map((l, j) => <Fragment key={j}>{inline(l)}{j < q.length - 1 && <br />}</Fragment>)}</blockquote>);
      continue;
    }
    const para: string[] = [];
    while (i < lines.length && lines[i].trim() && !/^(#|\||>|\s*([-*]|\d+\.)\s)/.test(lines[i])) { para.push(lines[i]); i++; }
    blocks.push(<p key={k++}>{inline(para.join(" "))}</p>);
  }
  return <div className="st-md">{blocks}</div>;
}

// ---------------------------------------------------------- skill parsing

interface Section {
  title: string;
  pinned: boolean;
  body: string;
  bullets: string[];
  paragraphs: string[];
}

const CODE_SECTIONS = ["Measured", "How to use this skill"];

function frontmatter(md: string): Record<string, string> {
  const m = /^---\n([\s\S]*?)\n---/.exec(md);
  const out: Record<string, string> = {};
  if (!m) return out;
  for (const line of m[1].split("\n")) {
    const i = line.indexOf(":");
    if (i > 0) out[line.slice(0, i).trim()] = line.slice(i + 1).trim().replace(/^"|"$/g, "").replace(/\\"/g, '"');
  }
  return out;
}

function sections(md: string): Section[] {
  const body = md.replace(/^---\n[\s\S]*?\n---\n/, "");
  const out: Section[] = [];
  let cur: Section | null = null;
  for (const line of body.split("\n")) {
    const h = /^##\s+(.*)$/.exec(line);
    if (h) {
      if (cur) out.push(cur);
      const raw = h[1].trim();
      const pinned = /\(pinned\)\s*$/i.test(raw);
      cur = { title: raw.replace(/\s*\(pinned\)\s*$/i, ""), pinned, body: "", bullets: [], paragraphs: [] };
      continue;
    }
    if (!cur) continue;
    cur.body += (cur.body ? "\n" : "") + line;
    if (/^\s*[-*]\s+/.test(line)) cur.bullets.push(line.replace(/^\s*[-*]\s+/, ""));
    else if (/^\s{2,}\S/.test(line) && cur.bullets.length) cur.bullets[cur.bullets.length - 1] += " " + line.trim();
    else if (line.trim()) cur.paragraphs.push(line.trim());
  }
  if (cur) out.push(cur);
  return out.map((s) => ({ ...s, body: s.body.trim() }));
}

/// "… the reason. _(seen in 3 posts)_" -> ["… the reason.", 3]
function splitSeen(bullet: string): [string, number | null] {
  const m = /\s*_\(seen in (\d+) posts?\)_\s*$/.exec(bullet);
  return m ? [bullet.slice(0, m.index).trim(), Number(m[1])] : [bullet.trim(), null];
}

// --------------------------------------------------------------- pieces

const PLATFORM_NAME: Record<SocialPlatform, string> = { x: "X", linkedin: "LinkedIn" };

/// A skill's platform: its source's, X for skills compiled before LinkedIn,
/// and "" for a pattern, whose collection may hold posts from both.
function skillPlatform(s: SkillRow): SocialPlatform | "" {
  if (s.kind === "pattern") return "";
  return s.source.platform === "linkedin" ? "linkedin" : "x";
}
function onPlatform(s: SkillRow, p: SocialPlatform): boolean {
  const sp = skillPlatform(s);
  return sp === "" || sp === p;
}

/// The X / LinkedIn switch: a sand track with the chosen side
/// raised -- never the orange of an action.
function PlatformSwitch({ value, onChange, label, counts }: { value: SocialPlatform; onChange: (p: SocialPlatform) => void; label: string; counts?: Record<string, number> }) {
  return (
    <div className="st-switch" role="group" aria-label={label}>
      {(["x", "linkedin"] as SocialPlatform[]).map((p) => (
        <button key={p} type="button" aria-pressed={value === p} className={value === p ? "is-on" : ""} onClick={() => onChange(p)}>
          {PLATFORM_NAME[p]}
          {counts && <span className="st-switch-count">{counts[p] ?? 0}</span>}
        </button>
      ))}
    </div>
  );
}

function PostCard({ p }: { p: XPost }) {
  if (p.platform === "linkedin") {
    return (
      <article className="st-post">
        <div className="st-post-head">
          <span className="st-avatar" aria-hidden="true">{initials(p.author || p.handle)}</span>
          <span className="st-post-who">
            <span className="st-post-name">{p.author || p.handle}</span>
            <span className="st-post-meta">{p.headline ?? "LinkedIn"}{p.posted_at ? ` · ${day(p.posted_at)}` : ""}</span>
          </span>
          {(p.bookmarked || p.liked || p.is_mine) && (
            <span className="st-tag">{p.is_mine ? "Yours" : p.bookmarked ? "You saved it" : "You reacted"}</span>
          )}
        </div>
        <p className="st-post-text">{p.text.length > 520 ? `${p.text.slice(0, 520)}…` : p.text}</p>
        <span className="st-post-stats">
          {plural(p.likes, "reaction", "reactions")} · {plural(p.replies, "comment", "comments")} · {plural(p.reposts, "repost", "reposts")}
          {p.media.length > 0 ? ` · ${p.media.map((m) => m.split(":")[0]).join(", ")}` : ""}
        </span>
        {p.url && <a className="st-post-link" href={p.url} target="_blank" rel="noreferrer">Open on LinkedIn</a>}
      </article>
    );
  }
  const rate = p.views && p.views >= 500 ? (((p.likes ?? 0) + (p.reposts ?? 0) + (p.replies ?? 0)) * 100) / p.views : null;
  return (
    <article className="st-post">
      <div className="st-post-head">
        <span className="st-avatar" aria-hidden="true">{initials(p.author || p.handle)}</span>
        <span className="st-post-who">
          <span className="st-post-name">{p.author || `@${p.handle}`}</span>
          <span className="st-post-meta">@{p.handle}{p.posted_at ? ` · ${day(p.posted_at)}` : ""}</span>
        </span>
        {(p.bookmarked || p.liked || p.is_mine) && (
          <span className="st-tag">{p.is_mine ? "Yours" : p.bookmarked ? "You saved it" : "You liked it"}</span>
        )}
      </div>
      <p className="st-post-text">{p.text.length > 420 ? `${p.text.slice(0, 420)}…` : p.text}</p>
      <span className="st-post-stats">
        {plural(p.likes, "like", "likes")} · {plural(p.replies, "reply", "replies")} · {plural(p.reposts, "repost", "reposts")} · {plural(p.bookmarks, "bookmark", "bookmarks")} · {plural(p.views, "view", "views")}
        {rate != null ? ` · engagement ${rate.toFixed(1)}%` : ""}
        {p.media.length > 0 ? ` · ${p.media.map((m) => m.split(":")[0]).join(", ")}` : ""}
      </span>
      <a className="st-post-link" href={p.url} target="_blank" rel="noreferrer">Open on X</a>
    </article>
  );
}

function SkillRowView({ s, onOpen, onCompile, busy, both }: { s: SkillRow; onOpen: () => void; onCompile: () => void; busy: boolean; both?: boolean }) {
  return (
    <article className="st-row">
      <div className="st-row-main">
        <span className="st-row-title">
          <span className="st-tag">{KIND_LABEL[s.kind] ?? s.kind}</span>
          <button type="button" className="st-link-title" onClick={onOpen}>{s.name}</button>
          {both && <span className="st-row-meta">X and LinkedIn</span>}
        </span>
        <span className="st-row-meta">Learned from {s.posts} posts: {s.source.label} · version {s.version}</span>
      </div>
      <span className="st-row-status">{busy || s.compiling ? "Compiling…" : `Compiled ${ago(s.compiled_at)}`}</span>
      <button type="button" className="st-button" disabled={busy || s.compiling} onClick={onCompile}>{busy || s.compiling ? "Compiling…" : "Recompile"}</button>
    </article>
  );
}

// ----------------------------------------------------------------- home

/// Your own posts against your own usual (Phase 4): the comparison the
/// guide says matters. On X with the first hour when Jelly saw it; on
/// LinkedIn, which rarely shows impressions, by reactions, comments and
/// reposts against the same count on your other posts.
function YourPosts({ platform, handle }: { platform: SocialPlatform; handle: string | null }) {
  const [posts, setPosts] = useState<MyXPost[]>([]);
  useEffect(() => { setPosts([]); void api.myXPosts(platform).then(setPosts).catch(() => {}); }, [platform]);
  const li = platform === "linkedin";
  return (
    <section className="mem-block">
      <header className="mem-block-head">
        <h3>How your posts did <span className="st-count">{posts.length}</span></h3>
        <span>{li ? "Against your own usual, by reactions, comments and reposts" : "Against your own usual, not other people’s posts"}</span>
      </header>
      <div className="st-list">
        {posts.length === 0 ? (
          <p className="st-row-meta st-pad">
            {li
              ? "Your own posts appear here once Jelly has read them. Open your LinkedIn profile, then Activity › Posts, in Chrome and scroll; each look also records how a post is doing."
              : `Your original posts appear here once Jelly has read your profile on X${handle ? ` (x.com/${handle})` : ""}. Open it in Chrome now and then; each look also records how a post is doing, so the first hour can be compared.`}
          </p>
        ) : (
          posts.slice(0, 12).map((p) => (
            <article key={p.id} className="st-row">
              <div className="st-row-main">
                <span className="st-mypost-text">{p.text.length > 160 ? `${p.text.slice(0, 160)}…` : p.text}</span>
                <span className="st-row-meta">
                  {p.posted_at ? day(p.posted_at) : ""}
                  {li
                    ? ` · ${plural(p.likes, "reaction", "reactions")} · ${plural(p.replies, "comment", "comments")} · ${plural(p.reposts, "repost", "reposts")}${p.views != null ? ` · ${num(p.views)} impressions` : ""}`
                    : `${p.views_at_hour != null ? ` · ${num(p.views_at_hour)} views at about an hour` : ""} · ${num(p.views)} views now · ${plural(p.replies, "reply", "replies")} · ${plural(p.bookmarks, "bookmark", "bookmarks")}`}
                  {p.draft_topic ? ` · from a Studio draft` : ""}
                </span>
              </div>
              {p.vs_usual != null && (
                <span className={`st-usual${p.vs_usual >= 1.2 ? " is-up" : p.vs_usual <= 0.8 ? " is-down" : ""}`}>{p.vs_usual}× your usual</span>
              )}
              {p.url && <a className="st-text-button" href={p.url} target="_blank" rel="noreferrer">Open on {PLATFORM_NAME[platform]}</a>}
            </article>
          ))
        )}
      </div>
      {li && posts.length > 0 && (
        <p className="st-quiet st-foot">LinkedIn shows impressions only on some of your own pages, so a post without them is compared by its reactions, comments and reposts.</p>
      )}
    </section>
  );
}

const LINKEDIN_PLACES = [
  { place: "Feed", what: "every post you scroll past; ads are skipped" },
  { place: "Saved posts", what: "what you keep: your taste" },
  { place: "Your Reactions", what: "what you react to: your taste" },
  { place: "Your Activity › Posts", what: "your own posts: your voice" },
];

function Home({ go, platform, setPlatform }: { go: (p: Page) => void; platform: SocialPlatform; setPlatform: (p: SocialPlatform) => void }) {
  const [summary, setSummary] = useState<XSummary | null>(null);
  const [collections, setCollections] = useState<XCollection[]>([]);
  const [skills, setSkills] = useState<SkillRow[]>([]);
  const [name, setName] = useState("");
  const [style, setStyle] = useState("");
  const [note, setNote] = useState<string | null>(null);
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const [startCount, setStartCount] = useState<number | null>(null);
  const [lastFiled, setLastFiled] = useState<XPost | null>(null);
  const [openCol, setOpenCol] = useState<string | null>(null);
  const [colPosts, setColPosts] = useState<XPost[]>([]);
  const [removing, setRemoving] = useState<string | null>(null);
  const li = platform === "linkedin";

  const load = () => {
    void api.xSummary(platform).then(setSummary).catch(() => {});
    void api.listCollections().then(setCollections).catch(() => {});
    void api.listSkills().then(setSkills).catch(() => {});
  };
  useEffect(load, [platform]);
  useEffect(() => {
    const un = listen<{ id: string; ok: boolean; error?: string }>("skills-changed", (e) => {
      // A compile's id is its folder ("pattern-launch-posts"), not the key
      // the button used, so any finished compile clears every spinner and
      // the list says what is still running (`compiling`).
      setBusy({});
      if (!e.payload.ok && e.payload.error) setNote(e.payload.error);
      load();
    });
    return () => { void un.then((f) => f()).catch(() => {}); };
  }, [platform]);

  const active = collections.find((c) => c.active) ?? null;
  // While collecting, the count moves as posts are filed: look every two
  // seconds, only while this screen is open and a collection is running.
  useEffect(() => {
    if (!active) return;
    const t = window.setInterval(() => {
      void api.listCollections().then(setCollections).catch(() => {});
      void api.collectionPosts(active.id, 1).then((p) => setLastFiled(p[0] ?? null)).catch(() => {});
      void api.xSummary(platform).then(setSummary).catch(() => {});
    }, 2000);
    return () => window.clearInterval(t);
  }, [active?.id, platform]);

  const start = () => {
    const n = name.trim();
    if (!n) return;
    void api.startCollection(n).then((c) => { setStartCount(c.posts); setName(""); setLastFiled(null); load(); }).catch((e) => setNote(String(e)));
  };
  const stop = () => { void api.stopCollection().then(() => { setStartCount(null); load(); }); };

  const compile = (key: string, kind: string, source?: string) => {
    setNote(null);
    setBusy((b) => ({ ...b, [key]: true }));
    void api.compileSkill(kind, source).catch((e) => { setBusy((b) => ({ ...b, [key]: false })); setNote(String(e)); });
  };

  const seePosts = (id: string) => {
    if (openCol === id) { setOpenCol(null); return; }
    setOpenCol(id);
    setColPosts([]);
    void api.collectionPosts(id, 30).then(setColPosts).catch(() => {});
  };

  const here = skills.filter((s) => onPlatform(s, platform));
  const taste = here.find((s) => s.kind === "taste");
  const voice = here.find((s) => s.kind === "voice");
  const others = here.filter((s) => s.kind !== "taste" && s.kind !== "voice");
  const skillFor = (colId: string) => skills.find((s) => s.kind === "pattern" && s.source.key === colId);
  const handle = summary?.my_handle;
  const counts = Object.fromEntries(summary?.by_platform ?? []);
  // The key a LinkedIn taste or voice is compiled under; X keeps none.
  const key = li ? "linkedin" : undefined;
  const voiceId = li ? "voice-linkedin" : "voice";
  const tasteId = li ? "taste-linkedin" : "taste";
  const kept = (summary?.bookmarked ?? 0) + (summary?.liked ?? 0);

  return (
    <div className="st">
      <PlatformSwitch value={platform} onChange={setPlatform} label="Platform" counts={counts} />

      <section className="signature-card st-intro">
        <div className="st-intro-head">
          <div>
            <h2>{li ? "Posts for LinkedIn" : "Posts for X"}</h2>
            <p>
              {li
                ? "Smart Jelly reads LinkedIn while you scroll it in Chrome: your feed, the posts you save, the ones you react to, and your own. Studio turns them into skills you can read and edit, then drafts posts in your LinkedIn voice from what Jelly remembers about your work."
                : "Smart Jelly reads X while you scroll it in Chrome: the posts you pass, your bookmarks and your likes. Studio turns them into skills you can read and edit, then drafts posts from what Jelly remembers about your work."}
            </p>
          </div>
          <button type="button" className="pp-ask" onClick={() => go({ page: "draft" })}>{li ? "Write a LinkedIn post" : "Write a post"}</button>
        </div>
        <dl className="mem-measures">
          <div><dt>Posts read</dt><dd>{summary?.posts ?? 0} <span>from {summary?.authors ?? 0} {li ? "people and pages" : "people"}</span></dd></div>
          <div><dt>{li ? "Saved" : "Bookmarked"}</dt><dd>{summary?.bookmarked ?? 0} <span>{li ? "seen on My items › Saved posts" : "seen on your bookmarks page"}</span></dd></div>
          <div><dt>{li ? "Reacted to" : "Liked"}</dt><dd>{summary?.liked ?? 0} <span>{li ? "seen on your Reactions" : "seen on your likes page"}</span></dd></div>
          <div>
            <dt>Yours</dt>
            <dd>{summary?.mine ?? 0} <span>{summary?.mine ? (li ? "from your Activity › Posts" : "your own posts") : li ? "scroll Activity › Posts to add them" : "scroll your profile to add them"}</span></dd>
          </div>
        </dl>
        <p className="st-quiet">
          <span className="st-dot" aria-hidden="true" />
          {summary?.last_read_at ? `Last read ${li ? "linkedin.com" : "x.com"} in Chrome ${ago(summary.last_read_at)}` : `Nothing read from ${li ? "linkedin.com" : "x.com"} yet`}
          {li && summary?.linkedin_handle ? ` · your profile: linkedin.com/${summary.linkedin_handle}` : ""}
        </p>
        {li && (
          <div className="st-where">
            <span className="st-eyebrow">Where Jelly reads LinkedIn</span>
            <ul>
              {LINKEDIN_PLACES.map((w) => (
                <li key={w.place}><strong>{w.place}</strong><span>{w.what}</span></li>
              ))}
            </ul>
          </div>
        )}
      </section>

      <section className="mem-block">
        <header className="mem-block-head">
          <h3>Collections <span className="st-count">{collections.length}</span></h3>
          <span>Posts filed while you scroll a search or a profile, on X or LinkedIn</span>
        </header>
        <div className="st-list">
          {active ? (
            <div className="st-live" aria-live="polite">
              <div className="st-live-head">
                <span className="st-pulse" aria-hidden="true" />
                <div className="st-live-text">
                  <span className="st-live-title">Collecting into {active.name}</span>
                  <span className="st-row-meta">Scroll X or LinkedIn in Chrome. Every post you pass is filed here.</span>
                </div>
                <div className="st-live-count">
                  <span className="st-big">{startCount != null ? Math.max(0, active.posts - startCount) : active.posts}</span>
                  <span className="st-row-meta">{startCount != null ? `filed this run · ${active.posts} in all` : "in this collection"}</span>
                </div>
                <button type="button" className="st-button is-dark" onClick={stop}>Stop</button>
              </div>
              {lastFiled && (
                <div className="st-last">
                  <span className="st-row-meta">Last filed</span>
                  <span className="st-last-who">{lastFiled.author || `@${lastFiled.handle}`}</span>
                  <span className="st-row-meta">{lastFiled.platform === "linkedin" ? "LinkedIn" : `@${lastFiled.handle}`}</span>
                  <span className="st-last-text">“{lastFiled.text.slice(0, 140)}{lastFiled.text.length > 140 ? "…" : ""}”</span>
                </div>
              )}
            </div>
          ) : (
            <form className="st-collect" onSubmit={(e) => { e.preventDefault(); start(); }}>
              <label htmlFor="st-collect-name">Collect</label>
              <div className="st-collect-row">
                <input
                  id="st-collect-name"
                  value={name}
                  onChange={(e) => setName(e.target.value)}
                  placeholder="Name it anything: a topic, a format, or people you learn from"
                />
                <button type="submit" className="st-button is-dark" disabled={!name.trim()}>Start</button>
              </div>
              <p className="st-row-meta">
                After you start, scroll a search or a profile on X or LinkedIn in Chrome. Every post you pass is filed into this collection until
                you stop. A name you used before adds to that collection.
              </p>
            </form>
          )}
          {collections.map((c) => {
            const used = skillFor(c.id);
            return (
              <Fragment key={c.id}>
                <article className="st-row">
                  <div className="st-row-main">
                    <span className="st-row-title">
                      {c.name}
                      {c.active && <span className="st-tag"><span className="st-dot" aria-hidden="true" />Collecting</span>}
                    </span>
                    <span className="st-row-meta">{c.posts} posts · started {day(c.created_at)}{used ? ` · used by ${used.name}` : ""}</span>
                  </div>
                  {!used && !c.active && c.posts >= 5 && (
                    <button type="button" className="st-button" disabled={busy[`pattern-${c.id}`]} onClick={() => compile(`pattern-${c.id}`, "pattern", c.id)}>
                      {busy[`pattern-${c.id}`] ? "Compiling…" : "Make a skill"}
                    </button>
                  )}
                  <button type="button" className="st-text-button" onClick={() => seePosts(c.id)} aria-expanded={openCol === c.id}>
                    {openCol === c.id ? "Hide posts" : "See posts"}
                  </button>
                  {removing === c.id ? (
                    <>
                      <button type="button" className="st-text-button" onClick={() => setRemoving(null)}>Keep</button>
                      <button type="button" className="st-text-button is-danger" onClick={() => { void api.deleteCollection(c.id).then(() => { setRemoving(null); load(); }); }}>Remove collection</button>
                    </>
                  ) : (
                    <button type="button" className="st-text-button is-quiet" onClick={() => setRemoving(c.id)}>Remove</button>
                  )}
                </article>
                {openCol === c.id && (
                  <div className="st-posts">
                    {colPosts.length === 0 ? <p className="st-row-meta">No posts in it yet.</p> : colPosts.map((p) => <PostCard key={p.id} p={p} />)}
                    {removing === c.id && <p className="st-row-meta">The posts stay in what Smart Jelly has read; only the collection goes.</p>}
                  </div>
                )}
              </Fragment>
            );
          })}
        </div>
      </section>

      <section className="mem-block">
        <header className="mem-block-head">
          <h3>Skills <span className="st-count">{here.length + 1}</span></h3>
          <span>{li ? "Learned from LinkedIn posts only. Your X voice is kept apart." : "Learned from X posts only. Your LinkedIn voice is kept apart."}</span>
        </header>
        <div className="st-list">
          <article className="st-row">
            <div className="st-row-main">
              <span className="st-row-title">
                <span className="st-tag">Guide</span>
                <button type="button" className="st-link-title" onClick={() => go({ page: "guide" })}>{li ? "Posting on LinkedIn" : "Posting on X"}</button>
              </span>
              <span className="st-row-meta">
                {li
                  ? "What LinkedIn’s feed rewards: an opening that earns “see more”, posts worth saving, real questions over “Agree?”, no link (not even in the comments). Every rule marked by how strong its evidence is."
                  : "What X ranks up and down: replies over likes, a hook in the first line, no stacked posts, what gets you muted. Every rule marked by how strong its evidence is."}
              </span>
            </div>
            <span className="st-row-status">
              {li ? "Built in · checked against LinkedIn’s engineering blog and three large studies, Oct 2026" : "Built in · checked against X’s published ranking code, Oct 2026"}
            </span>
          </article>
          {voice ? (
            <SkillRowView s={voice} busy={!!busy[voice.id]} onOpen={() => go({ page: "skill", id: voice.id })} onCompile={() => compile(voice.id, "voice", key)} />
          ) : (
            <article className="st-row">
              <div className="st-row-main">
                <span className="st-row-title"><span className="st-tag">Voice</span>{li ? "LinkedIn post as me" : "X post as me"}</span>
                <span className="st-row-meta">
                  {summary?.mine
                    ? `How you write on ${PLATFORM_NAME[platform]}, from your ${summary.mine} posts Jelly has read.`
                    : li
                      ? "Learns from your own posts. Open your LinkedIn profile, then Activity › Posts, in Chrome and scroll it."
                      : `Learns from your own posts. Open your profile on X${handle ? ` (x.com/${handle})` : ""} in Chrome and scroll it.`}
                </span>
              </div>
              {summary?.mine ? (
                <button type="button" className="st-button" disabled={busy[voiceId]} onClick={() => compile(voiceId, "voice", key)}>{busy[voiceId] ? "Compiling…" : "Learn it"}</button>
              ) : (
                <span className="st-row-status">Not learned yet</span>
              )}
            </article>
          )}
          {taste ? (
            <SkillRowView s={taste} busy={!!busy[taste.id]} onOpen={() => go({ page: "skill", id: taste.id })} onCompile={() => compile(taste.id, "taste", key)} />
          ) : (
            <article className="st-row">
              <div className="st-row-main">
                <span className="st-row-title"><span className="st-tag">Taste</span>{li ? "What you save on LinkedIn" : "What you bookmark"}</span>
                <span className="st-row-meta">
                  {li ? `The topics and kinds of posts you save and react to, from ${kept} posts.` : `The topics and kinds of posts you save and like, from ${kept} posts.`}
                </span>
              </div>
              <button type="button" className="st-button" disabled={busy[tasteId] || kept < 5} onClick={() => compile(tasteId, "taste", key)}>
                {busy[tasteId] ? "Compiling…" : "Learn it"}
              </button>
            </article>
          )}
          {others.map((s) => (
            <SkillRowView
              key={s.id}
              s={s}
              both={s.kind === "pattern"}
              busy={!!busy[s.id]}
              onOpen={() => go({ page: "skill", id: s.id })}
              onCompile={() => compile(s.id, s.kind, s.source.key)}
            />
          ))}
          <form
            className="st-row st-style-form"
            onSubmit={(e) => {
              e.preventDefault();
              const h = style.trim().replace(/^@/, "");
              if (h) { compile(`style-${h.toLowerCase()}`, "style", h); setStyle(""); }
            }}
          >
            <div className="st-row-main">
              <label htmlFor="st-style" className="st-row-title"><span className="st-tag">Style</span>Learn how someone writes</label>
              <span className="st-row-meta">
                {li
                  ? "Scroll their posts on LinkedIn in Chrome first. Jelly learns their structure and rhythm, never their sentences."
                  : "Scroll their profile on X in Chrome first. Jelly learns their structure and rhythm, never their sentences."}
              </span>
            </div>
            <input id="st-style" className="st-handle" value={style} onChange={(e) => setStyle(e.target.value)} placeholder={li ? "Their name or profile link" : "@handle"} />
            <button type="submit" className="st-button" disabled={!style.trim()}>Learn</button>
          </form>
        </div>
        {note && <p className="st-note" role="status">{note}</p>}
      </section>

      <YourPosts platform={platform} handle={handle ?? null} />

      <p className="st-quiet st-foot">
        {li
          ? "Each skill is a folder with a SKILL.md you can open and edit. Sections you edit are pinned: recompiling never rewrites them. Smart Jelly reads LinkedIn only in the Chrome window you scroll, the same way it reads your other apps, and only because LinkedIn is on your list. It never opens LinkedIn on its own, and never posts or comments for you."
          : "Each skill is a folder with a SKILL.md you can open and edit. Sections you edit are pinned: recompiling never rewrites them. Smart Jelly reads X only in the Chrome window you scroll, the same way it reads your other apps, and only because X is on your list. It never posts for you."}
      </p>
    </div>
  );
}

// ---------------------------------------------------------------- skill

function Measured({ d }: { d: SkillDetail }) {
  const st = d.stats?.stats;
  if (!st) return null;
  const t = st.timing;
  const max = t ? Math.max(1, ...t.by_hour) : 1;
  const media = [
    { label: "No media", pct: st.media_none_pct },
    { label: "Image", pct: st.media_image_pct },
    { label: "Video", pct: st.media_video_pct, extra: st.median_video_seconds ? ` · median ${st.median_video_seconds}s` : "" },
  ];
  return (
    <aside className="st-aside">
      <section className="st-panel">
        <h3>Measured</h3>
        <p className="st-row-meta">Counted by code from {st.posts} posts by {st.authors} people, not written by the model.</p>
        {st.engagement && (
          <div className="st-figure">
            <span className="st-eyebrow">Engagement per view</span>
            <span className="st-figure-line">median {st.engagement.median_pct}% · top quarter starts at {st.engagement.p75_pct}%</span>
            <span className="st-row-meta">(likes + reposts + replies) ÷ views, over {st.engagement.posts} posts with 500+ views</span>
          </div>
        )}
        {t && (
          <div className="st-figure">
            <span className="st-eyebrow">Hour posted, your time</span>
            <div className="st-hours" role="img" aria-label={`Posts by hour posted; busiest ${t.peak}`}>
              {t.by_hour.map((n, h) => <span key={h} style={{ height: `${Math.max(3, Math.round((n / max) * 100))}%` }} title={`${String(h).padStart(2, "0")}:00 · ${n}`} />)}
            </div>
            <div className="st-hours-axis"><span>00</span><span>06</span><span>12</span><span>18</span><span>23</span></div>
            <span className="st-row-meta">Busiest {t.peak}. Only posts under a day old when read have an exact hour ({t.posts} here).</span>
          </div>
        )}
        <div className="st-figure">
          <span className="st-eyebrow">Media</span>
          {media.map((m) => (
            <div key={m.label} className="st-bar-row">
              <span className="st-bar-label">{m.label}</span>
              <span className="st-bar"><i style={{ width: `${m.pct}%` }} /></span>
              <span className="st-bar-value">{m.pct}%{m.extra ?? ""}</span>
            </div>
          ))}
        </div>
        {st.top_quarter && (
          <div className="st-figure">
            <span className="st-eyebrow">Top quarter ({st.top_quarter.top}) against the rest ({st.top_quarter.rest})</span>
            <div className="st-table-wrap">
              <table className="st-table is-compact">
                <thead><tr><th /><th>Top</th><th>Rest</th></tr></thead>
                <tbody>{st.top_quarter.contrasts.map((c) => <tr key={c.feature}><td>{c.feature}</td><td>{c.top}</td><td>{c.rest}</td></tr>)}</tbody>
              </table>
            </div>
          </div>
        )}
        {st.notes.length > 0 && (
          <div className="st-figure">
            <span className="st-eyebrow">Not measured</span>
            {st.notes.map((n, i) => <span key={i} className="st-row-meta">{n}</span>)}
          </div>
        )}
      </section>
      {d.skill && (
        <section className="st-panel">
          <h3>Versions</h3>
          <span className="st-row-meta">Version {d.skill.version}, compiled {ago(d.skill.compiled_at)} (current)</span>
          {d.versions.map((v) => <span key={v} className="st-row-meta">Version {v}, kept in versions/SKILL.{v}.md</span>)}
        </section>
      )}
    </aside>
  );
}

function SkillPage({ id, back, write }: { id: string; back: () => void; write: () => void }) {
  const [d, setD] = useState<SkillDetail | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [tab, setTab] = useState<"readable" | "raw">("readable");
  const [editing, setEditing] = useState(false);
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [open, setOpen] = useState<string | null>(null);
  const [compiling, setCompiling] = useState(false);
  const [forgetting, setForgetting] = useState(false);

  const load = () => { void api.skillDetail(id).then(setD).catch((e) => setErr(String(e))); };
  useEffect(load, [id]);
  useEffect(() => {
    const un = listen<{ id: string; ok: boolean; error?: string }>("skills-changed", (e) => {
      if (e.payload.id !== id) return;
      setCompiling(false);
      if (!e.payload.ok && e.payload.error) setErr(e.payload.error);
      load();
    });
    return () => { void un.then((f) => f()).catch(() => {}); };
  }, [id]);

  const fm = useMemo(() => frontmatter(d?.skill_md ?? ""), [d]);
  const title = useMemo(() => /^#\s+(.*)$/m.exec((d?.skill_md ?? "").replace(/^---\n[\s\S]*?\n---\n/, ""))?.[1] ?? d?.skill?.name ?? id, [d]);
  const all = useMemo(() => sections(d?.skill_md ?? ""), [d]);
  const editable = all.filter((s) => !CODE_SECTIONS.includes(s.title));
  const byId = useMemo(() => new Map((d?.posts ?? []).map((p) => [p.id, p])), [d]);
  const evidenceFor = (section: string, bullet: string): XPost[] => {
    const key = bullet.slice(0, 48);
    const e = d?.stats?.evidence?.find((x) => x.section === section && (x.bullet.startsWith(key) || bullet.startsWith(x.bullet.slice(0, 48))));
    return (e?.posts ?? []).map((pid) => byId.get(pid)).filter((p): p is XPost => !!p);
  };

  if (err && !d) return <div className="st"><button type="button" className="st-crumb" onClick={back}>Studio</button><p className="st-note">{err}</p></div>;
  if (!d) return <div className="st"><p className="st-row-meta">Opening the skill…</p></div>;
  const s = d.skill;
  const recompile = () => {
    if (!s) return;
    setErr(null);
    setCompiling(true);
    void api.compileSkill(s.kind, s.source.key || undefined).catch((e) => { setCompiling(false); setErr(String(e)); });
  };
  const save = async () => {
    for (const sec of editable) {
      const draft = drafts[sec.title];
      if (draft != null && draft.trim() !== sec.body.trim()) {
        await api.saveSkillSection(id, sec.title, draft).catch((e) => setErr(String(e)));
      }
    }
    setEditing(false);
    setDrafts({});
    load();
  };

  return (
    <div className="st">
      <nav className="st-breadcrumb" aria-label="Breadcrumb">
        <button type="button" className="st-crumb" onClick={back}>Studio</button>
        <span aria-hidden="true">›</span>
        <span>{title}</span>
      </nav>
      <section className="signature-card st-intro">
        <div className="st-intro-head">
          <div>
            <span className="st-tag">{KIND_LABEL[s?.kind ?? ""] ?? s?.kind}</span>
            <h2>{title}</h2>
            {fm.description && <p>{fm.description}</p>}
          </div>
          <div className="st-actions">
            <button type="button" className="st-button" aria-pressed={editing} onClick={() => { setEditing((v) => !v); setDrafts({}); setTab("readable"); }}>{editing ? "Stop editing" : "Edit"}</button>
            <button type="button" className="st-button" disabled={compiling || s?.compiling} onClick={recompile}>{compiling || s?.compiling ? "Compiling…" : "Recompile"}</button>
            <button type="button" className="pp-ask" onClick={write}>Write with this skill</button>
          </div>
        </div>
        <div className="st-meta-line">
          <span>Learned from {s?.posts ?? 0} posts: {s?.source.label} · version {s?.version} · compiled {ago(s?.compiled_at)}</span>
          <span className="st-spacer" />
          <button type="button" className="st-text-button" onClick={() => { void api.openSkillFolder(id).catch((e) => setErr(String(e))); }}>Open folder</button>
          <button type="button" className="st-text-button is-quiet" onClick={() => setForgetting(true)}>Forget</button>
        </div>
        {forgetting && (
          <div className="st-confirm">
            <span>Forget {title}? Its folder and every earlier version are deleted. The posts it learned from stay.</span>
            <button type="button" className="st-text-button" onClick={() => setForgetting(false)}>Cancel</button>
            <button type="button" className="st-button is-dark" onClick={() => { void api.deleteSkill(id).then(back).catch((e) => setErr(String(e))); }}>Forget skill</button>
          </div>
        )}
        {err && <p className="st-note" role="status">{err}</p>}
      </section>

      <nav className="signature-tabs" aria-label="View">
        <button className={tab === "readable" ? "active" : ""} onClick={() => setTab("readable")}>Readable</button>
        <button className={tab === "raw" ? "active" : ""} onClick={() => { setTab("raw"); setEditing(false); }}>SKILL.md</button>
      </nav>

      <div className="st-skill">
        <div className="st-skill-main">
          {editing && (
            <div className="st-editbar">
              <span>A section you change is pinned: recompiling keeps it exactly as you wrote it.</span>
              <button type="button" className="st-text-button" onClick={() => { setEditing(false); setDrafts({}); }}>Cancel</button>
              <button type="button" className="st-button is-dark" onClick={() => { void save(); }}>Save</button>
            </div>
          )}
          {tab === "raw" ? (
            <pre className="st-raw">{d.skill_md}</pre>
          ) : (
            editable.map((sec) => (
              <section key={sec.title} className="st-section">
                <header className="st-section-head">
                  <h3>{sec.title}</h3>
                  {sec.pinned && <span className="st-pin">Pinned · you edited this</span>}
                </header>
                {editing ? (
                  <label className="st-edit">
                    <span className="st-row-meta">One line per point</span>
                    <textarea
                      rows={Math.max(4, sec.body.split("\n").length + 1)}
                      value={drafts[sec.title] ?? sec.body}
                      onChange={(e) => setDrafts((x) => ({ ...x, [sec.title]: e.target.value }))}
                    />
                  </label>
                ) : (
                  <>
                    {sec.paragraphs.map((p, i) => <p key={i} className="st-section-p">{inline(p)}</p>)}
                    <ul className="st-points">
                      {sec.bullets.map((b, i) => {
                        const [text, seen] = splitSeen(b);
                        const posts = evidenceFor(sec.title, text);
                        const key = `${sec.title}#${i}`;
                        const isOpen = open === key;
                        return (
                          <li key={key}>
                            {posts.length > 0 ? (
                              <button type="button" className="st-point" aria-expanded={isOpen} onClick={() => setOpen(isOpen ? null : key)}>
                                <span className="st-point-text">{inline(text)}</span>
                                <span className="st-point-count">{seen ?? posts.length} posts {isOpen ? "▾" : "▸"}</span>
                              </button>
                            ) : (
                              <div className="st-point is-static"><span className="st-point-text">{inline(text)}</span></div>
                            )}
                            {isOpen && <div className="st-posts">{posts.map((p) => <PostCard key={p.id} p={p} />)}</div>}
                          </li>
                        );
                      })}
                    </ul>
                  </>
                )}
              </section>
            ))
          )}
        </div>
        <Measured d={d} />
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- guide

function GuidePage({ back, platform }: { back: () => void; platform: SocialPlatform }) {
  const [text, setText] = useState("");
  useEffect(() => { setText(""); void api.xPostingGuide(platform).then(setText).catch(() => {}); }, [platform]);
  return (
    <div className="st">
      <nav className="st-breadcrumb" aria-label="Breadcrumb">
        <button type="button" className="st-crumb" onClick={back}>Studio</button>
        <span aria-hidden="true">›</span>
        <span>Posting on {PLATFORM_NAME[platform]}</span>
      </nav>
      <section className="signature-card st-guide">
        <span className="st-tag">Guide · built in</span>
        <Markdown text={text} />
      </section>
    </div>
  );
}

// ---------------------------------------------------------------- draft

/// What a phone shows of a LinkedIn post before "…see more" (the guide's
/// ~140 characters): up to the last word that fits, or the first line
/// break, whichever comes first.
const LINKEDIN_FOLD = 140;
function fold(text: string): [string, string] {
  if ([...text].length <= LINKEDIN_FOLD) return [text, ""];
  let cut = text.lastIndexOf(" ", LINKEDIN_FOLD);
  const nl = text.indexOf("\n");
  if (nl > 0 && (cut < 0 || nl < cut)) cut = nl;
  if (cut <= 0) cut = LINKEDIN_FOLD;
  return [text.slice(0, cut).trim(), text.slice(cut).trim()];
}

function DraftCard({ d, n, who, handle, whole }: { d: StudioDraft; n: number; who: string; handle: string | null; whole?: boolean }) {
  const li = d.platform === "linkedin";
  const sep = li ? "" : "\n\n---\n\n";
  const original = li ? d.parts.join("\n\n") : d.parts.join(sep);
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(original);
  const [copied, setCopied] = useState(false);
  const [posted, setPosted] = useState(d.status === "posted");
  const [unfolded, setUnfolded] = useState(false);
  const edited = text !== original;
  const parts = li ? [text.trim()].filter(Boolean) : text.split(/\n\s*---\s*\n/).map((p) => p.trim()).filter(Boolean);
  const longest = Math.max(0, ...parts.map((p) => [...p].length));
  const limit = li ? 3000 : 280;
  const copy = () => {
    void navigator.clipboard.writeText(parts.join("\n\n")).then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 1600); }).catch(() => {});
  };
  const markPosted = () => {
    void api.markDraftPosted(d.id, parts.join("\n\n")).then(() => setPosted(true)).catch(() => {});
  };
  const [above, below] = li ? fold(parts[0] ?? "") : ["", ""];
  const showWhole = !!whole || unfolded;
  return (
    <article className="st-draft">
      <header className="st-draft-head">
        <h3>Draft {n}</h3>
        {d.angle && <span className="st-row-meta">{d.angle}</span>}
        <span className="st-spacer" />
        {edited && !editing && <span className="st-tag">Your edit</span>}
        {posted && <span className="st-tag"><span className="st-dot" aria-hidden="true" />Marked as posted</span>}
      </header>
      <div className="st-draft-body">
        <span className="st-avatar is-me" aria-hidden="true">{initials(who)}</span>
        <div className="st-draft-main">
          <span className="st-draft-who"><strong>{who}</strong>{!li && handle ? <span className="st-row-meta"> @{handle}</span> : null}</span>
          {editing ? (
            <label className="st-edit">
              <span className="st-row-meta">Edit draft {n}{parts.length > 1 ? " · separate parts with a line of ---" : ""}</span>
              <textarea rows={Math.max(5, text.split("\n").length + 1)} value={text} onChange={(e) => setText(e.target.value)} />
            </label>
          ) : li ? (
            below === "" ? (
              <p className="st-draft-text">{above}</p>
            ) : showWhole ? (
              <>
                <p className="st-draft-text">{above}</p>
                <div className="st-fold" aria-hidden="true"><span />“see more” on a phone<span /></div>
                <p className="st-draft-text st-after-fold">{below}</p>
              </>
            ) : (
              <p className="st-draft-text">
                {above}
                <button type="button" className="st-see-more" onClick={() => setUnfolded(true)}>…see more</button>
              </p>
            )
          ) : (
            parts.map((p, i) => <p key={i} className="st-draft-text">{p}</p>)
          )}
          {d.media && <div className="st-media-slot">Attach: {d.media}</div>}
          {d.first_reply && !li && <p className="st-row-meta">First reply: {d.first_reply}</p>}
        </div>
      </div>
      {d.first_reply && li && (
        <div className="st-comment">
          <span className="st-eyebrow">Comment after the first hour</span>
          <span>{d.first_reply}</span>
          <span className="st-row-meta">A link costs reach, in the post or in the comments. Adding it once the post has had its first hour keeps the cost off its start.</span>
        </div>
      )}
      <ul className="st-checks" aria-label="Checks">
        {d.checks.map((c) => (
          <li key={c.label} className={c.ok ? "is-ok" : "is-off"} title={c.note}>
            <span aria-hidden="true">{c.ok ? "✓" : "·"}</span>{c.label}
          </li>
        ))}
      </ul>
      {d.checks.filter((c) => !c.ok).map((c) => <p key={c.label} className="st-warn st-check-note">{c.label}: {c.note}</p>)}
      <footer className="st-draft-foot">
        <span className={`st-row-meta${longest > limit ? " is-over" : ""}`}>{longest.toLocaleString("en-US")} / {limit.toLocaleString("en-US")}</span>
        {d.uses && <span className="st-row-meta">{d.uses}</span>}
        <span className="st-spacer" />
        {editing ? (
          <>
            <button type="button" className="st-text-button" onClick={() => { setText(original); setEditing(false); }}>Cancel</button>
            <button type="button" className="st-button is-dark" onClick={() => setEditing(false)}>Save</button>
          </>
        ) : (
          <>
            <button type="button" className="st-button" onClick={copy}>{copied ? "Copied" : "Copy"}</button>
            <button type="button" className="st-button" onClick={() => setEditing(true)}>Edit</button>
            <button type="button" className="st-button" aria-pressed={posted} disabled={posted} onClick={markPosted}>{posted ? "Posted" : "I posted this"}</button>
          </>
        )}
      </footer>
    </article>
  );
}

// ---------------------------------------------------------- write with me

type AskKind = "finish" | "openings" | "tighten";

/// "From my words" (2026-10-07): the reader writes and
/// Jelly helps -- grey text that finishes the sentence they stopped in
/// (Tab takes it), three endings, three openings, or a tighter version.
/// Every suggestion is held to the drafting gate on the backend: their
/// words and what Jelly remembers, nothing invented.
function WriteWithMe({ platform, who }: { platform: SocialPlatform; who: string }) {
  const li = platform === "linkedin";
  const KEY = `studio-words-${platform}`;
  const [text, setText] = useState<string>(() => {
    try { return window.localStorage.getItem(KEY) ?? ""; } catch { return ""; }
  });
  const [ghost, setGhost] = useState("");
  const [panel, setPanel] = useState<{ ask: AskKind; items: DraftSuggestion[] } | null>(null);
  const [busy, setBusy] = useState<AskKind | "ghost" | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [checks, setChecks] = useState<{ label: string; ok: boolean; note: string }[]>([]);
  const [undo, setUndo] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [copied, setCopied] = useState(false);
  const latest = useRef(text);
  latest.current = text;
  const mirror = useRef<HTMLDivElement | null>(null);

  // An unsent draft survives leaving the page (this Mac only).
  useEffect(() => {
    try { window.localStorage.setItem(KEY, text); } catch { /* private storage: fine */ }
    setSaved(false);
  }, [text]);
  useEffect(() => {
    try { setText(window.localStorage.getItem(KEY) ?? ""); } catch { setText(""); }
    setGhost("");
    setPanel(null);
  }, [platform]);

  // The guide's checks, as they write.
  useEffect(() => {
    if (!text.trim()) { setChecks([]); return; }
    const t = window.setTimeout(() => { void api.draftChecks(text, platform).then(setChecks).catch(() => {}); }, 350);
    return () => window.clearTimeout(t);
  }, [text, platform]);

  // Grey text: after a pause mid-sentence, the first way to finish it.
  // Thrown away if they typed on while it was being written.
  useEffect(() => {
    setGhost("");
    const trimmed = text.trimEnd();
    const mid = trimmed.length > 0 && !/[.?!:…)"”]$/.test(trimmed) && text.split(/\s+/).filter(Boolean).length >= 5;
    if (!mid) return;
    const asked = text;
    const t = window.setTimeout(() => {
      setBusy((b) => b ?? "ghost");
      void api.assistDraft(asked, "finish", platform)
        .then((a) => { if (latest.current === asked && a.suggestions[0]) setGhost(a.suggestions[0].text); })
        .catch(() => {})
        .finally(() => setBusy((b) => (b === "ghost" ? null : b)));
    }, 1600);
    return () => window.clearTimeout(t);
  }, [text, platform]);

  const ask = (kind: AskKind) => {
    if (!text.trim() || busy === kind) return;
    setErr(null);
    setBusy(kind);
    const asked = text;
    void api.assistDraft(asked, kind, platform)
      .then((a) => {
        if (latest.current !== asked) return;
        setPanel({ ask: kind, items: a.suggestions });
        if (a.suggestions.length === 0) setErr("Nothing came back that kept to your words. Try again, or write a little more.");
      })
      .catch((e) => setErr(String(e)))
      .finally(() => setBusy(null));
  };
  const change = (next: string) => { setUndo(text); setText(next); setGhost(""); setPanel(null); };
  const use = (kind: AskKind, s: DraftSuggestion) => {
    if (kind === "finish") change(text.trimEnd() + (s.text.startsWith(" ") || /^[,.;:!?]/.test(s.text) ? s.text : ` ${s.text}`));
    else if (kind === "openings") change(`${s.text}\n\n${text.trimStart()}`);
    else change(s.text);
  };
  const tail = text.trimEnd().split(/(?<=[.?!])\s+/).pop()?.split(/\s+/).slice(-6).join(" ") ?? "";
  const copy = () => { void navigator.clipboard.writeText(text.trim()).then(() => { setCopied(true); window.setTimeout(() => setCopied(false), 1500); }).catch(() => {}); };
  const save = () => { void api.saveWords(text, platform).then(() => setSaved(true)).catch((e) => setErr(String(e))); };

  return (
    <div className="st-drafts">
      <article className="st-draft ww-editor">
        <div className="st-draft-body">
          <span className="st-avatar is-me" aria-hidden="true">{initials(who)}</span>
          <span className="st-draft-who"><strong>{who}</strong><span className="st-row-meta"> Your words · {PLATFORM_NAME[platform]}</span></span>
        </div>
        <label className="ww-field">
          <span className="st-row-meta">Write it your way. Stop anywhere and ask for help.</span>
          <div className="ww-box">
            <div className="ww-mirror" aria-hidden="true" ref={mirror}>
              <span className="ww-mirror-text">{text}</span>
              <span className="ww-ghost">{ghost}</span>
            </div>
            <textarea
              value={text}
              rows={8}
              placeholder={li ? "What happened, what you learned, what you decided…" : "What you shipped, learned or noticed…"}
              onChange={(e) => setText(e.target.value)}
              onScroll={(e) => { if (mirror.current) mirror.current.scrollTop = e.currentTarget.scrollTop; }}
              onKeyDown={(e) => {
                if (e.key === "Tab" && ghost) {
                  e.preventDefault();
                  change(text + ghost);
                }
                if (e.key === "Escape") setGhost("");
              }}
            />
          </div>
        </label>
        <div className="ww-bar">
          <span className="st-row-meta">
            {ghost ? <>Grey text is a suggestion · <kbd>Tab</kbd> takes it · <kbd>Esc</kbd> hides it</> : busy === "ghost" ? "Thinking of a way to finish…" : ""}
          </span>
          <span className="st-spacer" />
          <button type="button" className="st-button" disabled={!text.trim() || !!busy && busy !== "ghost"} onClick={() => ask("finish")}>{busy === "finish" ? "Finishing…" : "Finish this sentence"}</button>
          <button type="button" className="st-button" disabled={!text.trim() || !!busy && busy !== "ghost"} onClick={() => ask("openings")}>{busy === "openings" ? "Thinking…" : "Openings for this"}</button>
          <button type="button" className="st-button" disabled={text.trim().length < 40 || !!busy && busy !== "ghost"} onClick={() => ask("tighten")}>{busy === "tighten" ? "Tightening…" : "Tighten it"}</button>
        </div>
        {checks.length > 0 && (
          <ul className="st-checks" aria-label="Checks">
            {checks.map((c) => (
              <li key={c.label} className={c.ok ? "is-ok" : "is-off"} title={c.note}><span aria-hidden="true">{c.ok ? "✓" : "·"}</span>{c.label}</li>
            ))}
          </ul>
        )}
        {checks.filter((c) => !c.ok).map((c) => <p key={c.label} className="st-warn st-check-note">{c.label}: {c.note}</p>)}
      </article>

      {err && <p className="st-note" role="status">{err}</p>}
      {panel && panel.items.length > 0 && (
        <section className="st-panel ww-panel">
          <h3>
            {panel.ask === "finish" ? `Ways to finish “${tail}”` : panel.ask === "openings" ? "Openings for what you wrote" : "A tighter version"}
          </h3>
          {panel.items.map((s, i) => (
            <div key={i} className="ww-option">
              <span className="ww-option-text">{panel.ask === "finish" ? `…${s.text.trim()}` : s.text}</span>
              <span className="st-row-meta ww-why">{panel.ask === "openings" ? `${[...s.text].length} chars · ${s.why}` : s.why}</span>
              <button type="button" className="st-button" onClick={() => use(panel.ask, s)}>
                {panel.ask === "openings" ? "Use as first line" : panel.ask === "tighten" ? "Use this version" : "Use"}
              </button>
            </div>
          ))}
        </section>
      )}

      <div className="ww-actions">
        <button type="button" className="st-button" disabled={!text.trim()} onClick={copy}>{copied ? "Copied" : "Copy"}</button>
        <button type="button" className="st-button" disabled={!text.trim() || saved} onClick={save}>{saved ? "Saved to Notepad" : "Save to Notepad"}</button>
        {undo != null && <button type="button" className="st-text-button" onClick={() => { setText(undo); setUndo(null); }}>Undo</button>}
        <span className="st-row-meta">Kept in Notepad › Drafts for {PLATFORM_NAME[platform]}. Nothing is posted for you.</span>
      </div>
    </div>
  );
}

function DraftPage({ back, skill, platform, setPlatform }: { back: () => void; skill?: string; platform: SocialPlatform; setPlatform: (p: SocialPlatform) => void }) {
  const [topic, setTopic] = useState("");
  const [context, setContext] = useState<string | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  const [topics, setTopics] = useState<DraftTopic[]>([]);
  const [skills, setSkills] = useState<SkillRow[]>([]);
  const [chosen, setChosen] = useState<string[]>(skill ? [skill] : []);
  const [thread, setThread] = useState(false);
  const [busy, setBusy] = useState(false);
  const [set, setSet] = useState<DraftSet | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [who, setWho] = useState("You");
  const [handle, setHandle] = useState<string | null>(null);
  const [mine, setMine] = useState(0);
  const [whole, setWhole] = useState(false);
  // From a topic (Jelly writes three drafts) or from my words.
  const [how, setHow] = useState<"topic" | "words">("topic");
  const [recent, setRecent] = useState<{ topic: string; created_at: number; draft: StudioDraft }[]>([]);
  const li = platform === "linkedin";
  const loadRecent = () => { void api.recentDrafts().then(setRecent).catch(() => {}); };
  useEffect(() => {
    loadRecent();
    // Drafts asked for by voice or in chat land here too.
    const un = listen("drafts-ready", loadRecent);
    return () => { void un.then((f) => f()).catch(() => {}); };
  }, []);

  useEffect(() => {
    void api.draftTopics().then(setTopics).catch(() => {});
    void api.listSkills().then((s) => {
      setSkills(s);
      // Opened from a skill's page: write for that skill's platform.
      const from = skill ? s.find((x) => x.id === skill) : undefined;
      const sp = from ? skillPlatform(from) : "";
      if (sp) setPlatform(sp);
    }).catch(() => {});
    void api.getUserName().then((n) => n && setWho(n)).catch(() => {});
  }, []);

  // Your voice on this platform, when it exists, is on to begin with; a
  // skill from the other platform never rides along.
  useEffect(() => {
    void api.xSummary(platform).then((x) => { setHandle(x.my_handle); setMine(x.mine); }).catch(() => {});
    setSet(null);
    setErr(null);
    setChosen((c) => {
      const kept = c.filter((id) => { const s = skills.find((x) => x.id === id); return !s || onPlatform(s, platform); });
      const voice = skills.find((x) => x.kind === "voice" && skillPlatform(x) === platform);
      return voice && !kept.includes(voice.id) ? [voice.id, ...kept] : kept;
    });
  }, [platform, skills]);

  const pick = (t: DraftTopic) => {
    if (picked === t.label) { setPicked(null); setContext(null); return; }
    setPicked(t.label);
    setTopic(t.label);
    setContext(t.context);
  };
  const toggle = (id: string) => setChosen((c) => (c.includes(id) ? c.filter((x) => x !== id) : [...c, id]));
  const here = skills.filter((s) => onPlatform(s, platform));
  const using = chosen.filter((id) => here.some((s) => s.id === id));
  const write = () => {
    if (!topic.trim() || busy) return;
    setBusy(true);
    setErr(null);
    void api.writeDrafts(topic.trim(), picked === topic ? context : null, using, !li && thread, platform)
      .then(setSet)
      .catch((e) => setErr(String(e)))
      .finally(() => setBusy(false));
  };
  const named = here.filter((s) => using.includes(s.id)).map((s) => s.name);
  const recentHere = recent.filter((r) => (r.draft.platform ?? "x") === platform);

  return (
    <div className="st">
      <nav className="st-breadcrumb" aria-label="Breadcrumb">
        <button type="button" className="st-crumb" onClick={back}>Studio</button>
        <span aria-hidden="true">›</span>
        <span>New post</span>
      </nav>
      <div className="st-draft-layout">
        <section className="st-panel st-compose">
          <div className="st-figure">
            <span className="st-eyebrow">Post to</span>
            <PlatformSwitch value={platform} onChange={setPlatform} label="Post to" />
          </div>
          <div className="st-figure">
            <span className="st-eyebrow">How</span>
            <div className="ww-modes" role="group" aria-label="How">
              {([
                ["topic", "From a topic", "Jelly writes three drafts from what it remembers"],
                ["words", "From my words", "You write; Jelly finishes a sentence or offers an opening"],
              ] as const).map(([id, label, note]) => (
                <button key={id} type="button" className={`st-idea${how === id ? " is-on" : ""}`} aria-pressed={how === id} onClick={() => setHow(id)}>
                  <span className="st-idea-label">{label}</span>
                  <span className="st-row-meta">{note}</span>
                </button>
              ))}
            </div>
          </div>
          {how === "words" ? (
            <div className="st-figure">
              <span className="st-eyebrow">Suggestions use</span>
              <div className="st-chips">
                {here.filter((s) => s.kind === "voice").map((s) => (
                  <span key={s.id} className="st-chip is-on is-fixed"><span className="st-chip-kind">Voice</span>{s.name}</span>
                ))}
                <span className="st-chip is-on is-fixed"><span className="st-chip-kind">Guide</span>Posting on {PLATFORM_NAME[platform]}</span>
              </div>
              <p className="st-row-meta">
                Suggestions keep your words and add only what Jelly remembers. A number you did not write and Jelly does not know is never offered.
              </p>
            </div>
          ) : (
          <>
          <label htmlFor="st-topic" className="st-compose-label">What is it about?</label>
          <textarea id="st-topic" rows={3} value={topic} onChange={(e) => { setTopic(e.target.value); if (e.target.value !== picked) setPicked(null); }} placeholder={li ? "What you shipped, learned or decided" : "What you shipped, learned or noticed"} />
          {topics.length > 0 && (
            <div className="st-figure">
              <span className="st-eyebrow">From your memory</span>
              {topics.map((t) => (
                <button key={t.label} type="button" className={`st-idea${picked === t.label ? " is-on" : ""}`} aria-pressed={picked === t.label} onClick={() => pick(t)}>
                  <span className="st-idea-label">{t.label}</span>
                  <span className="st-row-meta">{t.from}</span>
                </button>
              ))}
            </div>
          )}
          <div className="st-figure">
            <span className="st-eyebrow">Skills</span>
            <div className="st-chips">
              <span className="st-chip is-on is-fixed" title="Always used">
                <span className="st-chip-kind">Guide</span>Posting on {PLATFORM_NAME[platform]}
              </span>
              {here.map((s) => (
                <button key={s.id} type="button" className={`st-chip${using.includes(s.id) ? " is-on" : ""}`} aria-pressed={using.includes(s.id)} onClick={() => toggle(s.id)}>
                  <span className="st-chip-kind">{KIND_LABEL[s.kind] ?? s.kind}</span>{s.name}
                </button>
              ))}
            </div>
            {!here.some((s) => s.kind === "voice") ? (
              <p className="st-row-meta">
                {mine > 0
                  ? `Learn “${li ? "LinkedIn" : "X"} post as me” on the Studio page so drafts sound like you.`
                  : li
                    ? "Drafts sound like you once Jelly has read your own posts: open your LinkedIn profile, then Activity › Posts, in Chrome and scroll."
                    : `Drafts sound like you once Jelly has read your own posts: scroll your profile${handle ? ` (x.com/${handle})` : ""} in Chrome.`}
              </p>
            ) : (
              <p className="st-row-meta">
                {li ? "Your LinkedIn voice is on. Skills learned on X are not offered here, except patterns from collections." : "Your X voice is on. Skills learned on LinkedIn are not offered here, except patterns from collections."}
              </p>
            )}
          </div>
          <div className="st-figure">
            <span className="st-eyebrow">Format</span>
            {li ? (
              <p className="st-row-meta">One post, up to 3,000 characters. Most good ones are 600 to 1,500; it stops when it has said it.</p>
            ) : (
              <>
                <div className="st-seg" role="group" aria-label="Format">
                  <button type="button" aria-pressed={!thread} className={!thread ? "is-on" : ""} onClick={() => setThread(false)}>Single post</button>
                  <button type="button" aria-pressed={thread} className={thread ? "is-on" : ""} onClick={() => setThread(true)}>Thread</button>
                </div>
                {thread && <p className="st-row-meta">Threads don’t add reach on X: only one part of a conversation is shown in For You. Use one for depth.</p>}
              </>
            )}
          </div>
          <button type="button" className="pp-ask st-write" disabled={!topic.trim() || busy} onClick={write}>{busy ? "Writing…" : "Write 3 drafts"}</button>
          <p className="st-row-meta">Facts come from your memory. Nothing is posted for you.</p>
          </>
          )}
        </section>

        {how === "words" ? (
          <WriteWithMe platform={platform} who={who} />
        ) : (
        <div className={`st-drafts${busy ? " is-busy" : ""}`} aria-busy={busy}>
          {err && <p className="st-note" role="status">{err}</p>}
          {!set && !busy && !err && (
            <div className="st-panel st-empty">
              <h3>Three drafts appear here</h3>
              <p className="st-row-meta">
                Say what the post is about, or pick one of the ideas from your memory. Jelly writes three versions with different angles, each checked
                against the {PLATFORM_NAME[platform]} guide. You can also ask in chat or by voice: “{li ? "draft a LinkedIn post about what I shipped today" : "draft a post about what I shipped today"}”.
              </p>
            </div>
          )}
          {!set && !busy && recentHere.length > 0 && (
            <>
              <h3 className="st-recent-head">Recent drafts</h3>
              {recentHere.slice(0, 9).map((r, i) => (
                <div key={r.draft.id} className="st-recent">
                  {(i === 0 || recentHere[i - 1].topic !== r.topic) && <span className="st-row-meta">{r.topic} · {ago(r.created_at)}</span>}
                  <DraftCard d={r.draft} n={i + 1} who={who} handle={handle} />
                </div>
              ))}
            </>
          )}
          {busy && !set && <div className="st-panel st-empty"><p className="st-row-meta">Writing three drafts from what Jelly remembers…</p></div>}
          {set && (
            <>
              <header className="st-drafts-head">
                <h3>Three drafts for {PLATFORM_NAME[set.platform ?? "x"]}</h3>
                {(set.platform ?? "x") === "linkedin" && (
                  <div className="st-switch is-small" role="group" aria-label="Show drafts">
                    <button type="button" aria-pressed={!whole} className={!whole ? "is-on" : ""} onClick={() => setWhole(false)}>As in the feed</button>
                    <button type="button" aria-pressed={whole} className={whole ? "is-on" : ""} onClick={() => setWhole(true)}>Whole post</button>
                  </div>
                )}
              </header>
              <div className="st-draft-top">
                {set.post_time && (
                  <div className="st-panel">
                    <span className="st-eyebrow">When to post</span>
                    <span className="st-figure-line">{set.post_time.headline}</span>
                    <p className="st-row-meta">{set.post_time.why}</p>
                    {set.post_time.warn && <p className="st-warn">{set.post_time.warn}</p>}
                    <span className="st-row-meta">{set.post_time.source}</span>
                  </div>
                )}
              </div>
              {set.drafts.map((d, i) => <DraftCard key={d.id} d={d} n={i + 1} who={who} handle={handle} whole={whole} />)}
              <p className="st-quiet st-foot">
                {set.checked_against > 0
                  ? `Checked against the ${set.checked_against} posts ${named.join(" and ") || "your skills"} learned from: nothing copied.`
                  : "Written with the guide only."}
                {set.dropped.length > 0 ? ` ${set.dropped.length} draft${set.dropped.length === 1 ? " was" : "s were"} left out: ${set.dropped.join("; ")}.` : ""}
              </p>
            </>
          )}
        </div>
        )}
      </div>
    </div>
  );
}

/// Which platform Studio shows, remembered on this Mac only (a viewer
/// convenience; nothing depends on it).
const PLATFORM_KEY = "studio-platform";
function rememberedPlatform(): SocialPlatform {
  try {
    return window.localStorage.getItem(PLATFORM_KEY) === "linkedin" ? "linkedin" : "x";
  } catch {
    return "x";
  }
}

export function Studio() {
  const [page, setPage] = useState<Page>({ page: "home" });
  const [platform, setPlatformState] = useState<SocialPlatform>(rememberedPlatform);
  const setPlatform = (p: SocialPlatform) => {
    setPlatformState(p);
    try { window.localStorage.setItem(PLATFORM_KEY, p); } catch { /* private storage: fine */ }
  };
  const home = () => setPage({ page: "home" });
  if (page.page === "draft") return <DraftPage back={home} skill={page.skill} platform={platform} setPlatform={setPlatform} />;
  if (page.page === "skill") return <SkillPage id={page.id} back={home} write={() => setPage({ page: "draft", skill: page.id })} />;
  if (page.page === "guide") return <GuidePage back={home} platform={platform} />;
  return <Home go={setPage} platform={platform} setPlatform={setPlatform} />;
}

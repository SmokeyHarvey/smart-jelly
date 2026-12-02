import { Fragment, type ReactNode } from "react";
import { openUrl } from "@tauri-apps/plugin-opener";

/// An agent's report as it was written to be read
/// (2026-10-15): headings, numbered points with a bold lead-in, sub-points,
/// and a FROM line naming where the facts came from. Built as elements,
/// never as HTML: a report carries words from web pages.

type Block =
  | { kind: "h"; text: string }
  | { kind: "p"; lines: string[] }
  | { kind: "list"; ordered: boolean; items: { text: string; subs: string[] }[] };

const NUMBERED = /^\s*\d+[.)]\s+/;
const BULLET = /^\s*[-*•]\s+/;
const FROM = /^(from|sources?)\s*:\s*/i;

/// The report's blocks, and its FROM line when the last line is one.
export function parseReport(text: string): { blocks: Block[]; from: string[] } {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  // The FROM line: the last line that says where the facts came from.
  let end = lines.length;
  while (end > 0 && !lines[end - 1].trim()) end--;
  let from: string[] = [];
  if (end > 0 && FROM.test(lines[end - 1].trim())) {
    from = lines[end - 1].trim().replace(FROM, "").split(/\s+·\s+|\s*;\s*|\s*,\s+|\s+\|\s+/).map((s) => s.trim()).filter(Boolean).slice(0, 12);
    end--;
  }
  const blocks: Block[] = [];
  let i = 0;
  while (i < end) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    const h = /^\s*#{1,6}\s+(.*)$/.exec(line);
    if (h) {
      blocks.push({ kind: "h", text: h[1].trim() });
      i++;
      continue;
    }
    if (NUMBERED.test(line) || BULLET.test(line)) {
      const ordered = NUMBERED.test(line);
      const items: { text: string; subs: string[] }[] = [];
      while (i < end) {
        const l = lines[i];
        if (!l.trim()) {
          // A blank line between points keeps it one list when the next
          // line is another point of it (or a sub-point of a numbered one).
          let j = i + 1;
          while (j < end && !lines[j].trim()) j++;
          if (j < end && (ordered ? NUMBERED.test(lines[j]) || BULLET.test(lines[j]) : BULLET.test(lines[j]))) {
            i = j;
            continue;
          }
          break;
        }
        const indented = /^\s{2,}/.test(l);
        const isNum = NUMBERED.test(l);
        const isBullet = BULLET.test(l);
        if (ordered && isNum && !indented) items.push({ text: l.replace(NUMBERED, ""), subs: [] });
        else if (!ordered && isBullet && !indented) items.push({ text: l.replace(BULLET, ""), subs: [] });
        // A bullet under a numbered point (indented or not), or an indented
        // point under a bullet, is a sub-point of the point above it.
        else if (items.length && (isBullet || isNum) && (ordered || indented)) items[items.length - 1].subs.push(l.replace(isBullet ? BULLET : NUMBERED, ""));
        // A wrapped line belongs to the line above it.
        else if (items.length && !isNum && !isBullet && !/^\s*#{1,6}\s+/.test(l)) {
          const last = items[items.length - 1];
          if (last.subs.length) last.subs[last.subs.length - 1] += ` ${l.trim()}`;
          else last.text += ` ${l.trim()}`;
        } else break;
        i++;
      }
      blocks.push({ kind: "list", ordered, items });
      continue;
    }
    const para: string[] = [];
    while (i < end && lines[i].trim() && !NUMBERED.test(lines[i]) && !BULLET.test(lines[i]) && !/^\s*#{1,6}\s+/.test(lines[i])) {
      para.push(lines[i].trim());
      i++;
    }
    blocks.push({ kind: "p", lines: para });
  }
  return { blocks, from };
}

/// The report as plain text, for Copy: no markers, links as "words (address)".
export function reportPlainText(text: string): string {
  return text
    .split("\n")
    .map((l) => l.replace(/^\s*#{1,6}\s+/, ""))
    .join("\n")
    .replace(/\*\*([^*]+)\*\*/g, "$1")
    .replace(/(^|[^*])\*([^*\s][^*]*)\*/g, "$1$2")
    .replace(/`([^`]+)`/g, "$1")
    .replace(/\[([^\]]+)\]\(([^)]+)\)/g, "$1 ($2)");
}

function hrefOf(raw: string): string | null {
  const v = raw.trim().replace(/[).,;]+$/, "");
  if (/^https?:\/\/\S+$/i.test(v)) return v;
  if (/^[a-z0-9-]+(\.[a-z0-9-]+)+(\/\S*)?$/i.test(v)) return `https://${v}`;
  return null;
}

function Link({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a
      href={href}
      className="ag-rt-link"
      onClick={(e) => {
        e.preventDefault();
        void openUrl(href).catch(() => {});
      }}
    >
      {children}
    </a>
  );
}

/// **bold**, *italic*, `code`, [words](address) and bare addresses.
export function inline(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /(\*\*[^*]+\*\*|\*[^*\s][^*]*\*|`[^`]+`|\[[^\]]+\]\([^)\s]+\)|https?:\/\/[^\s)]+)/g;
  let last = 0;
  let k = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text))) {
    if (m.index > last) out.push(text.slice(last, m.index));
    const t = m[0];
    if (t.startsWith("**")) out.push(<strong key={k++}>{t.slice(2, -2)}</strong>);
    else if (t.startsWith("`")) out.push(<code key={k++}>{t.slice(1, -1)}</code>);
    else if (t.startsWith("[")) {
      const lm = /^\[([^\]]+)\]\(([^)\s]+)\)$/.exec(t);
      const href = lm ? hrefOf(lm[2]) : null;
      out.push(lm && href ? <Link key={k++} href={href}>{lm[1]}</Link> : t);
    } else if (/^https?:/i.test(t)) {
      const href = hrefOf(t);
      out.push(href ? <Link key={k++} href={href}>{t.replace(/^https?:\/\/(www\.)?/i, "").replace(/\/$/, "")}</Link> : t);
    } else out.push(<em key={k++}>{t.slice(1, -1)}</em>);
    last = m.index + t.length;
  }
  if (last < text.length) out.push(text.slice(last));
  return out;
}

export function ReportText({ text }: { text: string }) {
  const { blocks, from } = parseReport(text);
  return (
    <div className="ag-report-text is-formatted">
      {blocks.map((b, i) => {
        if (b.kind === "h") return <h4 key={i} className="ag-rt-h">{inline(b.text)}</h4>;
        if (b.kind === "p") return <p key={i}>{b.lines.map((l, j) => <Fragment key={j}>{inline(l)}{j < b.lines.length - 1 && <br />}</Fragment>)}</p>;
        const items = b.items.map((it, j) => (
          <li key={j}>
            {inline(it.text)}
            {it.subs.length > 0 && <ul>{it.subs.map((s, n) => <li key={n}>{inline(s)}</li>)}</ul>}
          </li>
        ));
        return b.ordered ? <ol key={i}>{items}</ol> : <ul key={i}>{items}</ul>;
      })}
      {from.length > 0 && (
        <div className="ag-rt-from">
          <span>FROM:</span>
          {from.map((f, i) => {
            const href = hrefOf(f);
            const shown = f.replace(/^https?:\/\/(www\.)?/i, "").replace(/\/$/, "");
            return (
              <Fragment key={i}>
                {i > 0 && <span aria-hidden="true"> · </span>}
                {href ? <Link href={href}>{shown}</Link> : <span>{f}</span>}
              </Fragment>
            );
          })}
        </div>
      )}
    </div>
  );
}

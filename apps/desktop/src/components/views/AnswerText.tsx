import { Fragment } from "react";
import { inline, reportPlainText } from "./ReportText";

/// An Ask Jelly answer as it was written to be read
/// (2026-10-26): the shape follows the question. Paragraphs, ### and ####
/// subheadings, bullets and numbered steps with sub-points, small tables,
/// and **bold**, *italics* and links inside a line. Built as elements,
/// never as HTML: an answer carries words from mail and web pages. Also
/// renders an answer still being written, so a half-made table or list
/// simply shows as far as it has come.

type Item = { text: string; subs: string[] };
type Block =
  | { kind: "h"; level: 3 | 4; text: string }
  | { kind: "p"; lines: string[] }
  | { kind: "list"; ordered: boolean; start: number; items: Item[] }
  | { kind: "table"; head: string[]; rows: string[][] };

const NUMBERED = /^\s*(\d+)[.)]\s+/;
const BULLET = /^\s*[-*•]\s+/;
const HEADING = /^\s*(#{1,6})\s+(.*)$/;
const TABLE_ROW = /^\s*\|.*\|\s*$/;
const TABLE_RULE = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;

function cells(line: string): string[] {
  return line.trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
}

function startsBlock(line: string): boolean {
  return NUMBERED.test(line) || BULLET.test(line) || HEADING.test(line) || TABLE_ROW.test(line);
}

export function parseAnswer(text: string): Block[] {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  const end = lines.length;
  const blocks: Block[] = [];
  let i = 0;
  while (i < end) {
    const line = lines[i];
    if (!line.trim()) { i++; continue; }
    const h = HEADING.exec(line);
    if (h) {
      // One size down from the page's own titles: # and ## are read as ###.
      blocks.push({ kind: "h", level: h[1].length >= 4 ? 4 : 3, text: h[2].replace(/^\*\*(.*)\*\*$/, "$1").trim() });
      i++;
      continue;
    }
    if (TABLE_ROW.test(line)) {
      const head = cells(line);
      i++;
      if (i < end && TABLE_RULE.test(lines[i])) i++;
      const rows: string[][] = [];
      while (i < end && TABLE_ROW.test(lines[i])) {
        if (!TABLE_RULE.test(lines[i])) rows.push(cells(lines[i]));
        i++;
      }
      blocks.push({ kind: "table", head, rows });
      continue;
    }
    if (NUMBERED.test(line) || BULLET.test(line)) {
      const ordered = NUMBERED.test(line);
      const start = ordered ? Number(NUMBERED.exec(line)![1]) || 1 : 1;
      const items: Item[] = [];
      while (i < end) {
        const l = lines[i];
        if (!l.trim()) {
          // A blank line between points keeps it one list when a point of
          // it comes next.
          let j = i + 1;
          while (j < end && !lines[j].trim()) j++;
          if (j < end && (ordered ? NUMBERED.test(lines[j]) || (BULLET.test(lines[j]) && /^\s{2,}/.test(lines[j])) : BULLET.test(lines[j]))) {
            i = j;
            continue;
          }
          break;
        }
        const indented = /^\s{2,}/.test(l);
        const isNum = NUMBERED.test(l);
        const isBullet = BULLET.test(l);
        if (!indented && ((ordered && isNum) || (!ordered && isBullet))) items.push({ text: l.replace(ordered ? NUMBERED : BULLET, ""), subs: [] });
        else if (items.length && indented && (isBullet || isNum)) items[items.length - 1].subs.push(l.replace(isBullet ? BULLET : NUMBERED, ""));
        else if (items.length && !startsBlock(l)) {
          // A wrapped line belongs to the point above it.
          const last = items[items.length - 1];
          if (last.subs.length) last.subs[last.subs.length - 1] += ` ${l.trim()}`;
          else last.text += ` ${l.trim()}`;
        } else break;
        i++;
      }
      blocks.push({ kind: "list", ordered, start, items });
      continue;
    }
    const para: string[] = [];
    while (i < end && lines[i].trim() && !startsBlock(lines[i])) {
      para.push(lines[i].trim());
      i++;
    }
    blocks.push({ kind: "p", lines: para });
  }
  return blocks;
}

/// For Copy and for reading aloud: the words, without the marks.
export function answerPlainText(text: string): string {
  return reportPlainText(
    text
      .split("\n")
      .filter((l) => !TABLE_RULE.test(l))
      .map((l) => (TABLE_ROW.test(l) ? cells(l).filter(Boolean).join(", ") : l))
      .join("\n"),
  ).replace(/\n{3,}/g, "\n\n");
}

export function AnswerText({ text }: { text: string }) {
  const blocks = parseAnswer(text);
  return (
    <div className="cg-md">
      {blocks.map((b, i) => {
        if (b.kind === "h") return b.level === 3 ? <h3 key={i}>{inline(b.text)}</h3> : <h4 key={i}>{inline(b.text)}</h4>;
        if (b.kind === "p") return <p key={i}>{b.lines.map((l, j) => <Fragment key={j}>{inline(l)}{j < b.lines.length - 1 && <br />}</Fragment>)}</p>;
        if (b.kind === "table") {
          return (
            <div key={i} className="cg-md-table">
              <table>
                <thead><tr>{b.head.map((c, j) => <th key={j} scope="col">{inline(c)}</th>)}</tr></thead>
                <tbody>{b.rows.map((r, j) => <tr key={j}>{r.map((c, n) => <td key={n}>{inline(c)}</td>)}</tr>)}</tbody>
              </table>
            </div>
          );
        }
        const items = b.items.map((it, j) => (
          <li key={j}>
            {inline(it.text)}
            {it.subs.length > 0 && <ul>{it.subs.map((s, n) => <li key={n}>{inline(s)}</li>)}</ul>}
          </li>
        ));
        return b.ordered ? <ol key={i} start={b.start}>{items}</ol> : <ul key={i}>{items}</ul>;
      })}
    </div>
  );
}

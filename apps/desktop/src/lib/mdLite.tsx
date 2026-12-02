import { Fragment, type ReactNode } from "react";

/// A piece Jelly wrote, shown the way it reads (2026-11-04): pieces carry
/// light markdown ("## heading", "**bold**", "- point", "1. step") so they
/// paste formatted into X, Docs or Notion; here it is shown, not the marks.
/// Text only: nothing in it is ever run as HTML.
export function MdLite({ text }: { text: string }) {
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  return (
    <>
      {lines.map((raw, i) => {
        const t = raw.trim();
        const heading = /^(#{1,6})\s+(.*)$/.exec(t);
        if (heading) {
          return (
            <Fragment key={i}>
              <strong className="md-h">{bold(heading[2])}</strong>
              {"\n"}
            </Fragment>
          );
        }
        const bullet = /^[-*•]\s+(.*)$/.exec(t);
        return (
          <Fragment key={i}>
            {bullet ? <>• {bold(bullet[1])}</> : bold(raw)}
            {i < lines.length - 1 ? "\n" : null}
          </Fragment>
        );
      })}
    </>
  );
}

function bold(s: string): ReactNode[] {
  return s.split(/(\*\*[^*]+\*\*)/g).map((part, i) =>
    /^\*\*[^*]+\*\*$/.test(part) ? <strong key={i}>{part.slice(2, -2)}</strong> : <Fragment key={i}>{part}</Fragment>,
  );
}

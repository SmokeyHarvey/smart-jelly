import { speakerLabel, type TranscriptUpdate } from "../../types";

/// Renders a two-sided transcript.
///
/// Speaker labels are not decoration. A meeting note that cannot tell
/// "you agreed to do this" from "they agreed to do this" is worse than no
/// note, so who said it is shown on every line rather than inferred from
/// position.
///
/// Words still being revised are dimmed. The recogniser rewrites them
/// freely until its task ends, and showing a guess at full weight presents
/// something about to change as settled fact.
export function TranscriptLines({
  update,
  emptyMessage,
  cloudMe,
  cloudOthers,
}: {
  update: TranscriptUpdate | null;
  emptyMessage: string;
  /// The cloud transcript for each speaker, when cloud transcription is on.
  /// Arrives roughly every 2 minutes, cumulative -- each event already
  /// carries everything transcribed so far, not just the newest piece.
  ///
  /// Real gap, live 2026-09-19: with the reader on the built-in mic (a
  /// real room, echo and distance, versus the system-audio tap's clean
  /// digital feed of exactly what the call plays), the ON-DEVICE
  /// recogniser took 8.5 minutes to settle its first word for "You" --
  /// even though real audio was reaching it the whole time -- while the
  /// SAME call's cloud pipeline for the reader's own voice had already
  /// transcribed 2,000+ characters within the first two minutes. The live
  /// panel only ever showed the on-device side, so it read as "not
  /// capturing my voice at all" for over eight minutes of a call that was
  /// actually being captured correctly the whole time.
  cloudMe?: string | null;
  cloudOthers?: string | null;
}) {
  const lines = update?.lines ?? [];
  const me = update?.partial_me?.trim() ?? "";
  const others = update?.partial_others?.trim() ?? "";
  const cloudMeText = cloudMe?.trim() ?? "";
  const cloudOthersText = cloudOthers?.trim() ?? "";

  if (lines.length === 0 && !me && !others && !cloudMeText && !cloudOthersText) {
    return <p className="note-waiting">{emptyMessage}</p>;
  }

  return (
    <div className="transcript">
      {lines.map((l, i) => (
        <p key={i} className={`transcript-line is-${l.speaker}`}>
          <span className="transcript-who">{speakerLabel(l)}</span>
          <span className="transcript-text">{l.text}</span>
        </p>
      ))}
      {others && (
        <p className="transcript-line is-others is-partial">
          <span className="transcript-who">Others</span>
          <span className="transcript-text">{others}</span>
        </p>
      )}
      {me && (
        <p className="transcript-line is-me is-partial">
          <span className="transcript-who">You</span>
          <span className="transcript-text">{me}</span>
        </p>
      )}
      {/* A separate block, not merged into the lines above: the two
          transcripts share no timeline to merge against, and pretending
          otherwise would claim a precision neither one has. Shown
          whenever it has content, not only when the on-device side is
          empty -- it is the better transcript the moment it exists. */}
      {(cloudMeText || cloudOthersText) && (
        <div className="transcript-cloud">
          <p className="transcript-cloud-label">Cloud transcript: more accurate, updates every ~2 min</p>
          {cloudMeText && (
            <p className="transcript-line is-me is-cloud">
              <span className="transcript-who">You</span>
              <span className="transcript-text">{cloudMeText}</span>
            </p>
          )}
          {cloudOthersText && (
            <p className="transcript-line is-others is-cloud">
              <span className="transcript-who">Others</span>
              <span className="transcript-text">{cloudOthersText}</span>
            </p>
          )}
        </div>
      )}
    </div>
  );
}

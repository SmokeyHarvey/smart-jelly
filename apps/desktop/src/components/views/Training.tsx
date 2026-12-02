import { useCallback, useEffect, useState } from "react";
import { api } from "../../lib/tauri";
import type { TrainingOverview } from "../../types";

// The learning loop, made visible: how much labelled data exists, of what
// grade, how often the model already agrees with it, and what the local
// model would be trained on.
//
// Every number here is read from `training_examples` / `review_signals`.
// Nothing on this page is illustrative -- an empty library renders as
// empty, because a scoreboard that shows plausible numbers when there is
// no data is worse than no scoreboard.

type Tab = "scoreboard" | "pipeline" | "library";

// Readiness gates. Stated as constants rather than inline so the page and
// the `db_scoreboard` diagnostic can't drift apart on what "ready" means.
// ~20 examples is enough to few-shot a prompt; LoRA on a narrow
// classification task usually wants a few hundred.
const FEW_SHOT_MIN = 20;
const LORA_MIN = 300;

const GRADE_NOTE: Record<string, string> = {
  correction: "Ground truth: you overrode the system. Usable for training and evaluation.",
  explicit: "Ground truth: a deliberate action of yours. Usable for training and evaluation.",
  model_audit: "Distillation only: a strong model's opinion. Never usable as an eval set.",
  silence: "Not a label. Counted for context, never trained on.",
};

export function Training() {
  const [tab, setTab] = useState<Tab>("scoreboard");
  const [data, setData] = useState<TrainingOverview | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);

  const load = useCallback(() => {
    void api.trainingOverview().then(setData);
  }, []);

  useEffect(load, [load]);

  const backfill = async () => {
    setBusy(true);
    setNote(null);
    try {
      const n = await api.backfillTrainingLibrary();
      setNote(
        n > 0
          ? `Migrated ${n} past correction${n === 1 ? "" : "s"} into the library.`
          : "Nothing new to migrate. Every past correction is already in the library.",
      );
      load();
    } finally {
      setBusy(false);
    }
  };

  if (!data) return <div className="view"><p className="muted">Reading the training library…</p></div>;

  const pendingSignals = data.review_signals.reduce((n, s) => n + s.total, 0);

  return (
    <div className="view">
      <h1>Training</h1>
      <p className="view-intro">
        What Jelly has learned it got wrong, and what a local model could be
        taught from it. Human corrections are ground truth; a strong model's
        audit can only ever teach a smaller one.
      </p>

      <div className="segmented">
        {(["scoreboard", "pipeline", "library"] as Tab[]).map((t) => (
          <button key={t} className={tab === t ? "active" : ""} onClick={() => setTab(t)}>
            {t === "scoreboard" ? "Scoreboard" : t === "pipeline" ? "Distillation" : "Library"}
          </button>
        ))}
      </div>

      {tab === "scoreboard" && (
        <section>
          <div className="stat-row">
            <div className="stat">
              <span className="stat-value">{data.human_rows}</span>
              <span className="stat-label">human-labelled</span>
              <span className="muted small">ground truth</span>
            </div>
            <div className="stat">
              <span className="stat-value">{data.distilled_rows}</span>
              <span className="stat-label">model-audited</span>
              <span className="muted small">teaching signal only</span>
            </div>
            <div className="stat">
              <span className="stat-value">{pendingSignals}</span>
              <span className="stat-label">past corrections</span>
              <span className="muted small">not yet migrated</span>
            </div>
          </div>

          <h3>Readiness</h3>
          <ul className="plain">
            <li>
              Few-shot prompting: needs ~{FEW_SHOT_MIN} human rows.{" "}
              <strong>{data.human_rows >= FEW_SHOT_MIN ? "Reached" : `${data.human_rows} of ${FEW_SHOT_MIN}`}</strong>
            </li>
            <li>
              LoRA fine-tune: needs ~{LORA_MIN} human rows.{" "}
              <strong>{data.human_rows >= LORA_MIN ? "Reached" : `${data.human_rows} of ${LORA_MIN}`}</strong>
            </li>
            <li>
              Distillation: needs audited rows.{" "}
              <strong>{data.distilled_rows > 0 ? `${data.distilled_rows} available` : "none yet"}</strong>
            </li>
          </ul>

          <h3>How often the model was right</h3>
          <p className="muted">
            Measured only on the held-out fifth of your labels, rows kept back
            from teaching, so the score isn't marking its own homework.
          </p>
          {data.accuracy.length === 0 ? (
            <p className="muted">
              Nothing held out yet. The set fills as you confirm and correct
              things; roughly one label in five is reserved for scoring.
            </p>
          ) : (
            <table className="data">
              <thead><tr><th>Job</th><th>Right</th><th>Rate</th><th>Held out</th></tr></thead>
              <tbody>
                {data.accuracy.map((a) => {
                  const total = a.right + a.wrong;
                  // A rate needs both a confirmation and a correction.
                  // Corrections alone would read 0% forever, which is what
                  // the old "agreement" number did.
                  const rate = total > 0 && a.right > 0
                    ? `${Math.round((a.right / total) * 100)}%`
                    : null;
                  return (
                    <tr key={a.kind}>
                      <td>{a.kind}</td>
                      <td>{a.right}/{total}</td>
                      <td>{rate ?? <span className="muted">not yet</span>}</td>
                      <td className="muted">
                        {rate
                          ? `${a.eval_rows} row${a.eval_rows === 1 ? "" : "s"}`
                          : `${a.wrong} correction${a.wrong === 1 ? "" : "s"}, no confirmations; a rate needs both`}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}

          <h3>By job and grade</h3>
          {data.counts.length === 0 ? (
            <p className="muted">The library is empty. It fills as you correct things.</p>
          ) : (
            <table className="data">
              <thead><tr><th>Job</th><th>Grade</th><th>Rows</th><th>Usable as</th></tr></thead>
              <tbody>
                {data.counts.map((c) => (
                  <tr key={`${c.kind}-${c.label_source}`}>
                    <td>{c.kind}</td>
                    <td>{c.label_source}</td>
                    <td>{c.rows}</td>
                    <td className="muted">{GRADE_NOTE[c.label_source] ?? "Unknown source"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}

          {pendingSignals > 0 && (
            <div className="callout">
              <p>
                <strong>{pendingSignals} corrections you already made</strong> are recorded
                as review signals, from before this library existed. Migrating them
                is the difference between starting at zero and starting with real data.
              </p>
              <button onClick={backfill} disabled={busy}>
                {busy ? "Migrating…" : "Migrate past corrections"}
              </button>
              {note && <p className="muted small">{note}</p>}
            </div>
          )}
        </section>
      )}

      {tab === "pipeline" && (
        <section>
          <p>
            Distillation teaches a small local model to imitate the cloud model
            on your four narrow judgement jobs. It is cheaper and private, and
            for these specific tasks a tuned small model can match a large
            general one, because it has been shown what <em>you</em> mean.
          </p>

          <h3>How an example is made</h3>
          <ol className="steps">
            <li><strong>A judgement happens.</strong> Jelly extracts a task, resolves one, merges two people, or attaches a fact.</li>
            <li><strong>It gets checked.</strong> Either you correct it, or the resolution audit asks the cloud model whether the closure really holds.</li>
            <li><strong>The whole trace is stored</strong>: the exact input, what the model said, what the right answer was, and which gates fired on the way.</li>
            <li><strong>Grade is recorded.</strong> Your correction is ground truth. The audit's verdict is a teaching signal and nothing more.</li>
          </ol>

          <h3>The two grades, and why they never mix</h3>
          <table className="data">
            <thead><tr><th>Grade</th><th>Comes from</th><th>Ceiling</th><th>In eval set?</th></tr></thead>
            <tbody>
              <tr>
                <td>correction / explicit</td>
                <td>You</td>
                <td>None. This is what correct means</td>
                <td>Yes</td>
              </tr>
              <tr>
                <td>model_audit</td>
                <td>The cloud model</td>
                <td>The cloud model's own accuracy</td>
                <td><strong>Never</strong></td>
              </tr>
            </tbody>
          </table>
          <p className="muted">
            Mixing them makes the score measure agreement with the teacher instead
            of correctness, which reads as improvement while the model gets worse.
          </p>

          <h3>What happens next</h3>
          <ol className="steps">
            <li><strong>Baseline.</strong> Run the stock local model over the eval set. This says how much headroom exists before any training is attempted.</li>
            <li><strong>Distil.</strong> Fine-tune on the audited rows so the small model imitates the large one.</li>
            <li><strong>Correct.</strong> Fine-tune further on your corrections, which is what can push it past the teacher.</li>
            <li><strong>Shadow.</strong> Run local alongside cloud, log both, change nothing the user sees until it earns its way in on the scoreboard.</li>
          </ol>
          <p className="muted">
            Training runs on MLX, which serves and fine-tunes with the same
            toolchain: the model you tune is the model you run.
          </p>
        </section>
      )}

      {tab === "library" && (
        <section>
          <p className="muted">
            The {data.recent.length === 0 ? "library is empty." : `${data.recent.length} most recent examples.`}{" "}
            Each row keeps what the model said next to what was true, so a
            correction is a usable preference pair rather than just a label.
          </p>
          {data.recent.length === 0 ? (
            <p className="muted">
              Nothing yet. Reopen a task Jelly wrongly closed, or let a resolution
              audit run, and examples appear here.
            </p>
          ) : (
            <div className="example-list">
              {data.recent.map((r) => (
                <article key={r.id} className="example-card">
                  <header>
                    <span className="tag">{r.kind}</span>
                    <span className={`tag ${r.label_source === "model_audit" ? "tag-muted" : "tag-strong"}`}>
                      {r.label_source}
                    </span>
                    {r.app_name && <span className="muted small">{r.app_name}</span>}
                    <span className="muted small">
                      {new Date(r.created_at).toLocaleString()}
                    </span>
                  </header>
                  <div className="example-body">
                    <div>
                      <h4>Input</h4>
                      <pre>{r.input_preview}</pre>
                    </div>
                    <div className="pair">
                      <div>
                        <h4>Model said</h4>
                        <pre>{r.model_output ?? "(no model call; a miss you caught)"}</pre>
                      </div>
                      <div>
                        <h4>Truth</h4>
                        <pre>{r.label_preview}</pre>
                      </div>
                    </div>
                  </div>
                  {r.provenance && <footer className="muted small">{r.provenance}</footer>}
                </article>
              ))}
            </div>
          )}
        </section>
      )}
    </div>
  );
}

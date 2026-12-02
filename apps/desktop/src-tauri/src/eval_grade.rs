//! Deterministic, model-free structural grading of extraction output.
//! Shared by the eval scorecard (`evals.rs`, tests) and the dev-only eval
//! CLI (`src/bin/eval_extract.rs`, behind the `eval-cli` feature). Compiled
//! ONLY for tests or an eval-cli build -- NEVER into the shipped app.

use crate::tasks::ExtractedTask;

/// Result of the deterministic structural grade -- see `dag_check`.
pub(crate) struct DagVerdict {
    pub passed: bool,
    // Read only by the eval-cli JSON report (lib.rs); dead in the plain test build.
    #[cfg_attr(not(feature = "eval-cli"), allow(dead_code))]
    pub failures: Vec<String>,
}

/// Deterministic, model-free structural grading of extraction output --
/// our own take on deepeval's DAG (decision-tree) metric. It catches the
/// two highest-severity extraction failure classes without a judge, at
/// zero cost and with zero non-determinism, so it can gate CI:
///   1. an invented citation -- a `source_line` that is not a verbatim
///      line of the input (the silent-task-drop class);
///   2. a degenerate field -- an empty description, a literal "null",
///      or two tasks sharing one description (the dedup/"null" class).
/// `thread_lines` is the set of real input lines the model was shown.
/// This is the grader the per-request extraction schema (build plan
/// initiative 2) will later make redundant by construction -- until
/// then it is how we measure whether the model is drifting.
pub(crate) fn dag_check(tasks: &[ExtractedTask], thread_lines: &[&str]) -> DagVerdict {
    let mut failures = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for t in tasks {
        let desc = t.description.trim();
        if desc.is_empty() {
            failures.push("empty task description".to_string());
            continue;
        }
        let key = desc.to_lowercase();
        if seen.contains(&key) {
            failures.push(format!("duplicate description: {desc:?}"));
        }
        seen.push(key);

        match t.source_line.as_deref().map(str::trim) {
            None | Some("") => failures.push(format!("missing source_line for {desc:?}")),
            Some("null") => failures.push(format!("literal \"null\" source_line for {desc:?}")),
            Some(sl) => {
                // Must be a verbatim fragment of some real input line --
                // an invented citation is exactly the silent-drop bug.
                let cited = thread_lines.iter().any(|line| line.contains(sl));
                if !cited {
                    failures.push(format!("source_line not verbatim in the input: {sl:?}"));
                }
            }
        }
    }
    DagVerdict { passed: failures.is_empty(), failures }
}

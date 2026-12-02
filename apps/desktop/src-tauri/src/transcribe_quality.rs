//! Measuring whether a transcription change actually helped.
//!
//! Every accuracy change to this feature so far has been argued rather
//! than measured, and twice an "improvement" made things worse in a way
//! nobody could see until a real meeting went wrong. Reasoning about
//! speech recognition is unreliable: preprocessing that should obviously
//! help sometimes does nothing, and a model that benchmarks better on
//! English can be worse on the speech in front of you.
//!
//! So: word error rate, against a reference the reader wrote themselves.
//! WER is the standard measure -- the edit distance between what was said
//! and what came back, counted in words, divided by the number of words
//! actually said. 0.0 is perfect; 0.30 means roughly one word in three is
//! wrong, inserted or missing.
//!
//! **The comparison only means something on the same audio.** Live speech
//! differs every time it is spoken, so a change can look like an
//! improvement purely because the second take was clearer. The probes in
//! `transcribe_probe.rs` record once to a file and then re-transcribe that
//! same file under each setting.

// Gain normalisation was tried here and MEASURED USELESS.
//
// On 2026-09-18 the same twenty-second recording was transcribed three
// times -- untouched, normalised from a 0.20 peak to 0.70 (a 3.5x boost),
// and untouched again. All three came back byte-identical: "For some
// transcription". Apple's recogniser evidently normalises internally, so
// scaling the samples first is pure risk for no gain.
//
// Written down because the literature says gain normalisation is worth
// 5-10% WER, which is true in general and false for this recogniser.
// Anyone reading that and reaching for it again should run `probe_gain`
// against the current engine before spending an afternoon on it.
//
// An earlier run of that same probe DID appear to show a large win. It was
// an artefact: the first pass was cut off after a fixed 350ms while the
// second got as long as it needed. The third pass exists to catch exactly
// that, and it is the reason this is a deletion rather than a feature.

/// Words, lowercased and stripped of punctuation.
///
/// WER is a measure of words heard, not of formatting. A recogniser that
/// writes "Friday." where the reference says "Friday" has not made an
/// error, and counting it as one would hide the errors that matter.
pub fn normalise(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric() || *c == '\'')
                .flat_map(|c| c.to_lowercase())
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect()
}

/// How a hypothesis differs from the reference.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Errors {
    pub substitutions: usize,
    pub deletions: usize,
    pub insertions: usize,
    pub reference_words: usize,
}

impl Errors {
    /// Word error rate. Can exceed 1.0 when the recogniser invents more
    /// than it hears -- which is exactly what happens on a language it
    /// does not support, so the measure must not be clamped.
    pub fn rate(&self) -> f32 {
        if self.reference_words == 0 {
            return if self.insertions == 0 { 0.0 } else { 1.0 };
        }
        (self.substitutions + self.deletions + self.insertions) as f32 / self.reference_words as f32
    }
}

/// Levenshtein distance over words, keeping the three error kinds apart.
///
/// They are not interchangeable when deciding what to fix: deletions mean
/// the recogniser is not hearing, insertions mean it is hallucinating into
/// noise, substitutions mean it hears but picks wrong words. Gain
/// normalisation should move deletions; a vocabulary hint should move
/// substitutions.
pub fn compare(reference: &str, hypothesis: &str) -> Errors {
    let r = normalise(reference);
    let h = normalise(hypothesis);
    let (n, m) = (r.len(), h.len());

    // cost[i][j] = (distance, subs, dels, ins) for r[..i] vs h[..j].
    let mut prev: Vec<(usize, usize, usize, usize)> = (0..=m).map(|j| (j, 0, 0, j)).collect();
    for i in 1..=n {
        let mut cur = vec![(i, 0, i, 0); m + 1];
        for j in 1..=m {
            if r[i - 1] == h[j - 1] {
                cur[j] = prev[j - 1];
                continue;
            }
            let sub = prev[j - 1];
            let del = prev[j];
            let ins = cur[j - 1];
            // Ties go to substitution, then deletion: a one-for-one
            // mishearing is the likeliest explanation and reporting it as
            // an insert-plus-delete pair would double-count it.
            let best = if sub.0 <= del.0 && sub.0 <= ins.0 {
                (sub.0 + 1, sub.1 + 1, sub.2, sub.3)
            } else if del.0 <= ins.0 {
                (del.0 + 1, del.1, del.2 + 1, del.3)
            } else {
                (ins.0 + 1, ins.1, ins.2, ins.3 + 1)
            };
            cur[j] = best;
        }
        prev = cur;
    }
    let (_, subs, dels, ins) = prev[m];
    Errors { substitutions: subs, deletions: dels, insertions: ins, reference_words: n }
}

/// A one-line verdict, for probe output.
pub fn report(label: &str, reference: &str, hypothesis: &str) -> String {
    let e = compare(reference, hypothesis);
    format!(
        "{label:<22} WER {:.1}%  (sub {} del {} ins {} of {} words)",
        e.rate() * 100.0,
        e.substitutions,
        e.deletions,
        e.insertions,
        e.reference_words
    )
}

#[cfg(test)]
mod tests {
    use super::*;





    #[test]
    fn a_perfect_transcript_scores_zero() {
        let e = compare("we agreed to ship on Friday", "We agreed to ship on Friday.");
        assert_eq!(e.rate(), 0.0, "{e:?}");
        assert_eq!(e.reference_words, 6);
    }

    /// Punctuation and case are not errors. Counting them as errors would
    /// bury the mistakes that actually matter under noise.
    #[test]
    fn punctuation_and_case_are_not_errors() {
        assert_eq!(compare("hello there", "Hello, there!").rate(), 0.0);
        assert_eq!(compare("its Ravi's", "it's ravis").substitutions, 2);
    }

    /// The three kinds are kept apart because they point at different
    /// fixes: deletions mean it is not hearing, insertions mean it is
    /// inventing, substitutions mean it is guessing wrong words.
    #[test]
    fn the_three_error_kinds_are_distinguished() {
        // One word heard as another.
        let sub = compare("send the invoice", "send the invoices");
        assert_eq!((sub.substitutions, sub.deletions, sub.insertions), (1, 0, 0), "{sub:?}");
        // A word missed entirely.
        let del = compare("send the invoice today", "send the invoice");
        assert_eq!((del.substitutions, del.deletions, del.insertions), (0, 1, 0), "{del:?}");
        // A word that was never said.
        let ins = compare("send the invoice", "send the invoice today");
        assert_eq!((ins.substitutions, ins.deletions, ins.insertions), (0, 0, 1), "{ins:?}");
    }

    /// The real failure mode this exists to measure: speech in an
    /// unsupported language comes back as confident English nonsense
    /// rather than as silence, so the rate must be free to exceed 1.0.
    #[test]
    fn inventing_more_than_was_said_scores_above_one() {
        let e = compare("bhej do", "Bana company Virendra hostel Meha udhar baga");
        assert!(e.rate() > 1.0, "a hallucinated transcript is worse than an empty one: {e:?}");
    }

    /// An empty result is total loss, not a perfect score.
    #[test]
    fn hearing_nothing_is_a_complete_failure() {
        let e = compare("we agreed to ship on Friday", "");
        assert_eq!(e.rate(), 1.0, "{e:?}");
        assert_eq!(e.deletions, 6);
    }

    /// Nothing said and nothing heard is not an error either way.
    #[test]
    fn silence_transcribed_as_silence_is_correct() {
        assert_eq!(compare("", "").rate(), 0.0);
        assert!(compare("", "hello").rate() > 0.0, "words from silence are errors");
    }

    /// The whole point: the same reference scored against two hypotheses
    /// has to ORDER them correctly, or it cannot decide anything.
    #[test]
    fn a_better_transcript_scores_lower() {
        let reference = "set up a new Supabase project and invite the collaborators";
        let good = "set up a new Supabase project and invite the collaborators";
        let ok = "set up a new supabase project and invite collaborators";
        let bad = "set up a new super base project and in white the collaborate";
        let (g, o, b) = (
            compare(reference, good).rate(),
            compare(reference, ok).rate(),
            compare(reference, bad).rate(),
        );
        assert!(g < o, "identical must beat near-identical: {g} vs {o}");
        assert!(o < b, "near-identical must beat garbled: {o} vs {b}");
    }
}

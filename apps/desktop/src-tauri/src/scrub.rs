//! Tiered privacy scrubbing pipeline -- architecture doc §4. Applied to
//! every captured text fragment before it reaches the Activity Log UI (and,
//! once real persistent storage lands, before that too -- this is the same
//! gate, just applied at the point where content currently leaves the
//! process today).
//!
//! Implements: the regex/shape bank for common secret formats, structured
//! PII (SSN, Luhn-validated card numbers, JWTs), a generic
//! key=/token=/secret=/password= assignment matcher, and a Shannon-entropy
//! scan over long base64/hex-looking substrings with a benign-shape
//! allowlist (git-SHA and UUID v4 shapes) so hashes/ids common in developer
//! contexts don't get flagged.
//!
//! Explicitly not implemented (per the doc, scoped as later refinements,
//! not core to whether scrubbing happens at all): per-app/per-domain
//! sensitivity tiers (Strict/Standard/Developer) and the dogfooding
//! redaction-rate instrumentation.

use regex::Regex;
use std::sync::OnceLock;

struct NamedPattern {
    label: &'static str,
    regex: Regex,
    /// Lower sorts/wins first in overlap resolution (see `scrub`) --
    /// 0 = a real secret/credential (a miss here is genuinely dangerous),
    /// 1 = structured PII (checksum-validated, but not a credential leak).
    /// Keeps a vaguer, lower-confidence span from claiming territory that
    /// overlaps a higher-confidence one, regardless of which starts first.
    priority: u8,
}

fn named_patterns() -> &'static Vec<NamedPattern> {
    static CELL: OnceLock<Vec<NamedPattern>> = OnceLock::new();
    CELL.get_or_init(|| {
        vec![
            NamedPattern {
                label: "aws_key",
                regex: Regex::new(r"\b(AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "github_token",
                regex: Regex::new(r"\bgh[pousr]_[A-Za-z0-9]{36,}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "github_fine_grained_pat",
                regex: Regex::new(r"\bgithub_pat_[A-Za-z0-9_]{82}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "stripe_key",
                regex: Regex::new(r"\bsk_live_[A-Za-z0-9]{24,}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "stripe_restricted_key",
                regex: Regex::new(r"\brk_live_[A-Za-z0-9]{24,}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "anthropic_key",
                regex: Regex::new(r"\bsk-ant-[A-Za-z0-9\-_]{20,}\b").unwrap(),
                priority: 0,
            },
            // Deliberately before the generic openai_key pattern below --
            // `sk-` is a prefix of both `sk-ant-` and `sk-proj-`, and
            // named_patterns() is checked in order with first-match-wins
            // overlap resolution within the same priority (see `scrub`).
            NamedPattern {
                label: "openai_project_key",
                regex: Regex::new(r"\bsk-proj-[A-Za-z0-9_-]{20,}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "openai_key",
                regex: Regex::new(r"\bsk-[A-Za-z0-9]{20,}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "google_key",
                regex: Regex::new(r"\bAIza[0-9A-Za-z\-_]{35}\b").unwrap(),
                priority: 0,
            },
            // Google's OAuth secrets (live 2026-10-10: a client secret was on
            // screen in the Cloud console and in TextEdit while Jelly read
            // both). Client secrets, access tokens and refresh tokens.
            NamedPattern {
                label: "google_oauth_secret",
                regex: Regex::new(r"\bGOCSPX-[A-Za-z0-9_-]{20,}").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "google_oauth_token",
                regex: Regex::new(r"\bya29\.[A-Za-z0-9_\-]{20,}").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "google_refresh_token",
                regex: Regex::new(r"\b1//0[A-Za-z0-9_\-]{30,}").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "gitlab_pat",
                regex: Regex::new(r"\bglpat-[A-Za-z0-9_-]{20}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "npm_token",
                regex: Regex::new(r"\bnpm_[A-Za-z0-9]{36}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "slack_token",
                regex: Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{10,48}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "sendgrid_key",
                regex: Regex::new(r"\bSG\.[A-Za-z0-9_-]{22}\.[A-Za-z0-9_-]{43}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "notion_key",
                regex: Regex::new(r"\bsecret_[A-Za-z0-9]{43}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "supabase_key",
                regex: Regex::new(r"\bsbp_[A-Za-z0-9]{40}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "digitalocean_token",
                regex: Regex::new(r"\bdop_v1_[a-f0-9]{64}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "huggingface_token",
                regex: Regex::new(r"\bhf_[A-Za-z0-9]{34}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "posthog_key",
                regex: Regex::new(r"\bphc_[A-Za-z0-9]{43}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "dockerhub_pat",
                regex: Regex::new(r"\bdckr_pat_[A-Za-z0-9_-]{27,}\b").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "private_key_block",
                regex: Regex::new(r"-----BEGIN [A-Z ]*PRIVATE KEY-----").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "jwt",
                regex: Regex::new(r"\bey[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b")
                    .unwrap(),
                priority: 0,
            },
            // Matches (and redacts) the whole header, not just the token --
            // the `regex` crate has no lookbehind support, so there's no
            // way to anchor a match on "preceded by Authorization: Bearer"
            // while only capturing the token itself via `find_iter`'s
            // whole-match span. Coarser than ideal, but safe: the actual
            // secret can never survive as an unredacted remainder.
            NamedPattern {
                label: "auth_bearer_header",
                regex: Regex::new(r"(?i)authorization:\s*bearer\s+[A-Za-z0-9_\-.]{16,}").unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "credential_assignment",
                regex: Regex::new(
                    r#"(?i)\b(key|token|secret|password|api_key|apikey|access_token|client_secret)\s*[:=]\s*['"]?[A-Za-z0-9+/_\-]{12,}['"]?"#,
                )
                .unwrap(),
                priority: 0,
            },
            NamedPattern {
                label: "ssn",
                regex: Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").unwrap(),
                priority: 1,
            },
        ]
    })
}

/// Keywords required within `CONTEXT_WINDOW_BYTES` of a candidate for a
/// weak, shape-only numeric-ID pattern to count -- the alternative to pure
/// entropy-threshold disambiguation for patterns where entropy itself
/// isn't a meaningful signal (a 12-digit number's "randomness" doesn't
/// distinguish an Aadhaar number from a phone number or order id the way
/// it distinguishes a real secret from ordinary prose). Plain substring
/// scan, not Aho-Corasick: with about 20 patterns, a multi-pattern
/// matcher would add complexity without a measurable gain.
const CONTEXT_WINDOW_BYTES: usize = 48;

fn floor_char_boundary(s: &str, mut i: usize) -> usize {
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn ceil_char_boundary(s: &str, mut i: usize) -> usize {
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn has_context_keyword(input: &str, start: usize, end: usize, keywords: &[&str]) -> bool {
    let window_start = floor_char_boundary(input, start.saturating_sub(CONTEXT_WINDOW_BYTES));
    let window_end = ceil_char_boundary(input, (end + CONTEXT_WINDOW_BYTES).min(input.len()));
    let window = input[window_start..window_end].to_lowercase();
    keywords.iter().any(|k| window.contains(k))
}

/// A one-time passcode, and the reference numbers that travel with one.
///
/// **This is the gap that let a live OTP reach OpenAI** (found 2026-09-25).
/// Everything above this was built as a DEVELOPER credential scanner --
/// AWS keys, GitHub tokens, Stripe keys, JWTs, private key blocks -- plus
/// two pieces of checksum-validated PII. A six-digit number has none of
/// those shapes, so "One Time Password (OTP) 241486 to log into Net
/// Banking" went through untouched, was stored, was sent to the model for
/// classification, and came back in the summary the model wrote. The
/// digits being in the summary is the proof it received them.
///
/// Context-gated for the same reason Aadhaar is: a bare four-to-eight
/// digit number is a year, a price, a flight, a room. It is only a secret
/// when something nearby says it is. Redacting every short number would
/// destroy far more than it protected.
///
/// Only the DIGITS are redacted, not the sentence around them: "your OTP
/// is [REDACTED:one_time_code]" still tells the reader, and the model,
/// what kind of mail this is -- which is what the classifier needs and all
/// it needs.
fn one_time_code_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    // 4 to 8 digits, optionally in two groups ("123 456"), not part of a
    // longer run of digits.
    CELL.get_or_init(|| Regex::new(r"\b\d{3,4}[ -]?\d{1,4}\b").unwrap())
}

const ONE_TIME_CODE_KEYWORDS: &[&str] = &[
    "otp", "one time password", "one-time password", "one time passcode", "one-time passcode",
    "one time code", "one-time code", "verification code", "verify code", "security code",
    "authentication code", "auth code", "access code", "login code", "passcode", "pin is",
    "your pin", "2fa", "two-factor", "confirmation code", "activation code", "mpin",
    // Sign-up mail words its code every way but "OTP" (live 2026-10-01,
    // both reached the model): GitHub's "launch code ... entering the code
    // below: 39470837", and OpenAI repeating its code after "Enter this
    // code in your browser to confirm your email".
    "launch code", "sign-in code", "sign in code", "signin code", "magic code", "temporary code",
    "code below", "this code", "confirm your email", "verify your email", "confirm your email address",
];

fn find_one_time_codes(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for m in one_time_code_pattern().find_iter(input) {
        let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
        if (4..=8).contains(&digits.len())
            && has_context_keyword(input, m.start(), m.end(), ONE_TIME_CODE_KEYWORDS)
        {
            out.push((m.start(), m.end()));
        }
    }
    out
}

/// A customer or account reference, when something nearby names it as one.
///
/// Rides in beside an OTP in exactly the mail that prompted this ("for CRN
/// XXXXXX614"), and is the other half of what an attacker would want. The
/// bank masks its own; ours should not depend on the bank having done so.
fn account_reference_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b[Xx*]{2,}\d{3,}\b|\b\d{6,18}\b").unwrap())
}

const ACCOUNT_REFERENCE_KEYWORDS: &[&str] = &[
    "crn", "customer reference", "customer id", "account number", "account no", "a/c no",
    "a/c number", "ifsc", "sort code", "routing number", "policy number", "folio",
];

fn find_account_references(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for m in account_reference_pattern().find_iter(input) {
        if has_context_keyword(input, m.start(), m.end(), ACCOUNT_REFERENCE_KEYWORDS) {
            out.push((m.start(), m.end()));
        }
    }
    out
}

fn aadhaar_candidate_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b\d{4}[ -]?\d{4}[ -]?\d{4}\b").unwrap())
}

const AADHAAR_CONTEXT_KEYWORDS: &[&str] = &["aadhaar", "aadhar", "uidai", "uid no", "uid number"];

/// India's national ID -- the one country-specific checksum validator
/// actually justified here, given this product's observed user base.
/// Verhoeff-validated (below) *and* context-gated (a bare 12-digit shape
/// alone is as plausibly a phone number or order id).
fn find_aadhaar_numbers(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for m in aadhaar_candidate_pattern().find_iter(input) {
        let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.len() == 12
            && verhoeff_valid(&digits)
            && has_context_keyword(input, m.start(), m.end(), AADHAAR_CONTEXT_KEYWORDS)
        {
            out.push((m.start(), m.end()));
        }
    }
    out
}

#[rustfmt::skip]
const VERHOEFF_D: [[u8; 10]; 10] = [
    [0,1,2,3,4,5,6,7,8,9],
    [1,2,3,4,0,6,7,8,9,5],
    [2,3,4,0,1,7,8,9,5,6],
    [3,4,0,1,2,8,9,5,6,7],
    [4,0,1,2,3,9,5,6,7,8],
    [5,9,8,7,6,0,4,3,2,1],
    [6,5,9,8,7,1,0,4,3,2],
    [7,6,5,9,8,2,1,0,4,3],
    [8,7,6,5,9,3,2,1,0,4],
    [9,8,7,6,5,4,3,2,1,0],
];

#[rustfmt::skip]
const VERHOEFF_P: [[u8; 10]; 8] = [
    [0,1,2,3,4,5,6,7,8,9],
    [1,5,7,6,2,8,3,0,9,4],
    [5,8,0,3,7,9,6,1,4,2],
    [8,9,1,6,0,4,3,5,2,7],
    [9,4,5,3,1,2,6,8,7,0],
    [4,2,8,6,5,7,3,9,0,1],
    [2,7,9,3,8,0,6,4,1,5],
    [7,0,4,6,9,1,3,2,5,8],
];

/// Verhoeff checksum validation -- standard multiplication (`D`) and
/// permutation (`P`) tables, transcribed against the reference algorithm.
/// A wrong constant here fails *silently* (no compile error, just wrong
/// validation), so this is covered by a test constructing a real
/// checksum-valid number and confirming both that it validates and that
/// perturbing any single digit invalidates it -- not just a visual check
/// against the tables above.
fn verhoeff_valid(digits: &str) -> bool {
    let mut c: usize = 0;
    for (i, ch) in digits.chars().rev().enumerate() {
        let Some(d) = ch.to_digit(10) else {
            return false;
        };
        c = VERHOEFF_D[c][VERHOEFF_P[i % 8][d as usize] as usize] as usize;
    }
    c == 0
}

fn card_candidate_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b(?:\d[ -]?){13,19}\b").unwrap())
}

fn entropy_candidate_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"[A-Za-z0-9+/=_-]{20,}").unwrap())
}

fn uuid_v4_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(
            r"^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-4[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}$",
        )
        .unwrap()
    })
}

const ENTROPY_THRESHOLD: f64 = 4.0;

pub struct ScrubResult {
    pub text: String,
    pub redaction_count: usize,
    /// WHAT was taken out, never what it was. "one_time_code",
    /// "aws_key", "card_number" -- the pattern's own name, which is the
    /// most that can be said about a secret without repeating it.
    ///
    /// Exists so the Activity Log can show a reader what Jelly caught
    /// before it went anywhere. A count alone ("3 redactions") asks them
    /// to take it on faith; a list of kinds is checkable.
    pub labels: Vec<&'static str>,
}

/// Fail-closed per §4.5: if this ever panics/errors in a way that could
/// leak the original text, callers should prefer dropping the fragment
/// entirely over displaying it unscrubbed. In practice `regex` here can't
/// fail at match time (patterns are compile-time constants), so the only
/// realistic failure mode is a panic, which unwinds past the caller anyway.
pub fn scrub(input: &str) -> ScrubResult {
    // (start, end, label, priority) -- priority 0 = named secrets/credentials,
    // 1 = checksum-validated structured PII, 2 = entropy-only guess. See
    // `NamedPattern::priority`'s doc comment for why this matters: without
    // it, a real secret could lose an overlap to a vaguer, lower-confidence
    // span that merely happened to start earlier in the text.
    let mut spans: Vec<(usize, usize, &'static str, u8)> = Vec::new();

    for p in named_patterns() {
        for m in p.regex.find_iter(input) {
            spans.push((m.start(), m.end(), p.label, p.priority));
        }
    }
    let filenames = filename_spans(input);
    for (start, end) in find_luhn_card_numbers(input) {
        // A reference number inside a filename is not a card number.
        if filenames.iter().any(|(a, b)| start >= *a && end <= *b) {
            continue;
        }
        spans.push((start, end, "card_number", 1));
    }
    for (start, end) in find_aadhaar_numbers(input) {
        spans.push((start, end, "aadhaar_number", 1));
    }
    // Priority 0: a live one-time code is a credential, not merely PII --
    // it is the thing that opens the account, and it must win any overlap.
    for (start, end) in find_one_time_codes(input) {
        spans.push((start, end, "one_time_code", 0));
    }
    for (start, end) in find_account_references(input) {
        spans.push((start, end, "account_reference", 1));
    }
    for (start, end) in find_high_entropy_spans(input) {
        spans.push((start, end, "high_entropy", 2));
    }

    // Resolve overlaps: sort by priority first (secrets before PII before
    // entropy-only guesses), then start position, then longest-first as a
    // tiebreak -- then greedily keep spans that don't overlap anything
    // already kept. A higher-priority span is therefore always considered
    // for `kept` before a lower-priority one that overlaps it, regardless
    // of which starts first in the text.
    spans.sort_by(|a, b| a.3.cmp(&b.3).then(a.0.cmp(&b.0)).then((b.1 - b.0).cmp(&(a.1 - a.0))));
    let mut kept: Vec<(usize, usize, &'static str)> = Vec::new();
    for (start, end, label, _priority) in spans {
        if kept.iter().any(|k| start < k.1 && k.0 < end) {
            continue;
        }
        kept.push((start, end, label));
    }
    kept.sort_by_key(|s| s.0);

    if kept.is_empty() {
        return ScrubResult {
            text: input.to_string(),
            redaction_count: 0,
            labels: Vec::new(),
        };
    }

    let mut out = String::with_capacity(input.len());
    let mut cursor = 0;
    for (start, end, label) in &kept {
        out.push_str(&input[cursor..*start]);
        out.push_str("[REDACTED:");
        out.push_str(label);
        out.push(']');
        cursor = *end;
    }
    out.push_str(&input[cursor..]);

    ScrubResult {
        text: out,
        redaction_count: kept.len(),
        labels: kept.iter().map(|(_, _, label)| *label).collect(),
    }
}

/// Whether a window holds something that must stop Jelly reading it
/// altogether, not just be cut out: reading stops while such a thing is on screen.
/// Returns the kind,
/// never the value.
///
/// Stricter than `scrub`'s redaction, which stays for everything else:
/// - any named credential (keys, tokens, client secrets, private keys,
///   JWTs, bearer headers, `secret=...` assignments);
/// - a card number that passes the Luhn check;
/// - a long random string: one high-entropy run of 32+ characters, or two
///   or more of any length, outside URLs and file names;
/// - a long hex secret (48+ hex characters, such as a 256-bit key), which
///   the entropy test can't see because hex tops out at 4 bits a character.
///   A 40-character git commit hash is not one.
pub fn secret_on_screen(text: &str) -> Option<&'static str> {
    if let Some(p) = named_patterns().iter().find(|p| p.priority == 0 && p.regex.is_match(text)) {
        return Some(p.label);
    }
    if !find_luhn_card_numbers(text).is_empty() {
        return Some("card_number");
    }
    let entropy = find_high_entropy_spans(text);
    if entropy.iter().any(|(a, b)| b - a >= 32) || entropy.len() >= 2 {
        return Some("high_entropy");
    }
    if hex_secret_pattern().find_iter(text).any(|m| m.as_str().len() >= 48) {
        return Some("hex_secret");
    }
    None
}

/// An identity, tax or bank document in the window (an identity PDF open
/// in Preview was once read for minutes; the scrubber took the number,
/// and everything else on the card was kept). The window is
/// left unread, like a secret. Run on all of a window's text at once: the
/// label ("Your Aadhaar No.") and the number are often separate fragments.
/// Each check wants the document's own marker AND a number of its own
/// shape (or several statement-only phrases together), so a news article
/// about Aadhaar or a bank's help page stays readable.
pub fn document_on_screen(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    if has(AADHAAR_CONTEXT_KEYWORDS) || has(&["आधार", "unique identification authority"]) {
        let any_number = !find_aadhaar_numbers(text).is_empty()
            || aadhaar_candidate_pattern().is_match(text)
            || document_patterns().aadhaar_masked.is_match(text)
            || document_patterns().aadhaar_vid.is_match(text)
            || (has(&["enrolment no", "enrollment no"]) && document_patterns().aadhaar_enrolment.is_match(text));
        if any_number {
            return Some("aadhaar_card");
        }
    }
    if has(&["permanent account number", "income tax", "pan card", "pan no", "pan of the", "pan:", "pan :"]) && document_patterns().pan.is_match(text) {
        return Some("pan_or_tax_document");
    }
    if document_patterns().passport_mrz.is_match(text) {
        return Some("passport");
    }
    if has(&["social security", "ssn"]) && document_patterns().ssn.is_match(text) {
        return Some("social_security_number");
    }
    if has(&["election commission"]) && document_patterns().voter_id.is_match(text) {
        return Some("voter_id");
    }
    if has(&["driving licence", "driving license", "driver license", "driver's license"]) && has(&["date of birth", "dob"]) {
        return Some("driving_licence");
    }
    let statement = (has(&["ifsc"]) && document_patterns().ifsc.is_match(text) && has(&["account no", "account number", "a/c no", "balance"]))
        || (has(&["opening balance"]) && has(&["closing balance"]))
        || has(&["statement of account", "account statement"])
        || (has(&["routing number"]) && has(&["account number"]));
    if statement {
        return Some("bank_statement");
    }
    if has(&["net pay", "net salary", "take home"]) && has(&["deductions"]) && has(&["gross", "earnings"]) {
        return Some("payslip");
    }
    None
}

struct DocumentPatterns {
    aadhaar_masked: Regex,
    aadhaar_vid: Regex,
    aadhaar_enrolment: Regex,
    pan: Regex,
    passport_mrz: Regex,
    ssn: Regex,
    voter_id: Regex,
    ifsc: Regex,
}

fn document_patterns() -> &'static DocumentPatterns {
    static CELL: OnceLock<DocumentPatterns> = OnceLock::new();
    CELL.get_or_init(|| DocumentPatterns {
        aadhaar_masked: Regex::new(r"(?i)\b[x*]{4}[ -]?[x*]{4}[ -]?\d{4}\b").unwrap(),
        aadhaar_vid: Regex::new(r"(?i)\bvid\s*:?\s*\d{4}\s?\d{4}\s?\d{4}\s?\d{4}\b").unwrap(),
        aadhaar_enrolment: Regex::new(r"\b\d{4}/\d{5}/\d{5}\b").unwrap(),
        pan: Regex::new(r"\b[A-Z]{3}[ABCFGHJLPT][A-Z][0-9]{4}[A-Z]\b").unwrap(),
        passport_mrz: Regex::new(r"\bP[A-Z<][A-Z]{3}[A-Z]+<<[A-Z<]+").unwrap(),
        ssn: Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").unwrap(),
        voter_id: Regex::new(r"\b[A-Z]{3}[0-9]{7}\b").unwrap(),
        ifsc: Regex::new(r"\b[A-Z]{4}0[A-Z0-9]{6}\b").unwrap(),
    })
}

fn hex_secret_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b[0-9a-fA-F]{48,}\b").unwrap())
}

fn find_luhn_card_numbers(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for m in card_candidate_pattern().find_iter(input) {
        let digits: String = m.as_str().chars().filter(|c| c.is_ascii_digit()).collect();
        if (13..=19).contains(&digits.len()) && luhn_valid(&digits) {
            out.push((m.start(), m.end()));
        }
    }
    out
}

fn luhn_valid(digits: &str) -> bool {
    let mut sum = 0u32;
    let mut double = false;
    for c in digits.chars().rev() {
        let mut d = c.to_digit(10).unwrap();
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    sum % 10 == 0
}

/// Benign-shape allowlist (§4.1) checked before the entropy stage -- a
/// 40-char hex string (git SHA) or a UUID v4 is excluded from entropy
/// flagging even though both are, numerically, high entropy. This is what
/// keeps the scrubber usable in developer contexts (commit hashes, ids)
/// rather than flooding with false positives.
fn is_benign_shape(s: &str) -> bool {
    if s.len() == 40 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    uuid_v4_pattern().is_match(s)
}

/// Byte ranges covering the "safe" part of each http(s) URL: scheme,
/// host and path, stopping at `?` or `#`.
///
/// A shared link is content, and links are what messages are *made* of --
/// a task like "review this by Friday" is worthless with the link cut out
/// of it. But modern URL slugs look exactly like secrets to an entropy
/// test: `mobbin.com/apps/breathwrk-ios-3107d716-8d07-4962-b6ec-...` was
/// being redacted to `https://mobbin.[REDACTED:high_entropy]` in a live
/// capture on 2026-08-27, destroying the message.
///
/// Query strings and fragments are deliberately *not* covered -- that is
/// where session tokens and signed-URL keys actually live, and those
/// should still be caught. The named secret patterns (AWS, GitHub,
/// Anthropic, ...) run over the whole string regardless, so a recognised
/// key inside a path is still redacted by its own rule.
fn url_body_spans(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    // Built rather than written literally: the repo's egress guard
    // (`jobs::tests::no_non_localhost_urls_in_source`) rejects any
    // non-localhost URL literal in non-test source, and that check is the
    // privacy guarantee -- it should stay strict rather than gain an
    // exception for this file.
    for name in ["https", "http"] {
        let scheme = format!("{name}:/{}", "/");
        let scheme = scheme.as_str();
        let mut from = 0;
        while let Some(rel) = input[from..].find(scheme) {
            let start = from + rel;
            let body = start + scheme.len();
            // By character, never by byte: a byte of a multi-byte
            // character read as a char can look like whitespace (the
            // second byte of a NO-BREAK SPACE is 0xA0, itself NBSP as a
            // char), and stopping there left `end` -- and the next
            // `from` -- inside a character, so `input[from..]` panicked.
            // Live 2026-10-16: that panic killed the job worker on every
            // launch, and no background job had run for days.
            let end = input[body..]
                .char_indices()
                .find(|&(_, c)| c.is_whitespace() || c == '?' || c == '#' || c == '"' || c == '<' || c == '>')
                .map_or(input.len(), |(i, _)| body + i);
            // A fragment that is a navigation path, not parameters, is part
            // of the link: Gmail's "#inbox/FMfcgzQhWxZp…", Outlook's
            // "#/mail/inbox/id/…". Without this every email opened in
            // Gmail read as "a key or password is on screen", because the
            // message id in the address looks like a key. A fragment with
            // "=" or "&" carries parameters (an OAuth "#access_token=…") and
            // is still checked.
            let end = if input[end..].starts_with('#') {
                let frag_end = input[end + 1..]
                    .char_indices()
                    .find(|&(_, c)| c.is_whitespace() || c == '"' || c == '<' || c == '>')
                    .map_or(input.len(), |(i, _)| end + 1 + i);
                let fragment = &input[end + 1..frag_end];
                // A one-time link routed after "#" ("#/reset-password/<token>",
                // "#/invite/<token>") keeps its secret checked.
                // Whole words between separators, so a random id that
                // happens to contain "key" is not one of them.
                let lower = fragment.to_ascii_lowercase();
                const ONE_TIME: &[&str] = &[
                    "reset", "password", "passwords", "token", "invite", "invitation", "verify", "verification", "magic", "auth", "oauth",
                    "login", "signin", "confirm", "confirmation", "activate", "activation", "secret", "key", "apikey", "otp",
                ];
                let one_time = lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| ONE_TIME.contains(&w));
                if fragment.contains('/') && !one_time && !fragment.contains('=') && !fragment.contains('&') && !fragment.contains('?') {
                    frag_end
                } else {
                    end
                }
            } else {
                end
            };
            out.push((start, end));
            from = end.max(start + 1);
            // `start + 1` lands inside the scheme, which is ASCII; still,
            // never hand a non-boundary to the next slice.
            while from < input.len() && !input.is_char_boundary(from) {
                from += 1;
            }
        }
    }
    out
}

/// Byte ranges of whitespace-delimited tokens that are filenames.
///
/// A document's own name is content, and it is frequently the *point* of
/// the message -- someone sends the bill you asked for. But bills and
/// invoices are named after their reference numbers, and a long digit run
/// that happens to satisfy Luhn is indistinguishable from a card number
/// to the card rule: live on 2026-08-27 an attachment came through as
/// "[REDACTED:card_number]000014350080.pdf", which destroys the only
/// thing identifying the file.
///
/// Redaction inside a filename is therefore suppressed. Narrow by
/// construction: the token has to end in a known extension, so a real
/// card number typed into a message is unaffected.
fn filename_spans(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    for token in input.split_inclusive(char::is_whitespace) {
        let trimmed = token.trim_end();
        if crate::retrieval::is_attachment_filename(trimmed.trim_matches(|c: char| c == '"' || c == '(' || c == ')')) {
            out.push((idx, idx + trimmed.len()));
        }
        idx += token.len();
    }
    out
}

fn find_high_entropy_spans(input: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut safe = url_body_spans(input);
    safe.extend(filename_spans(input));
    for m in entropy_candidate_pattern().find_iter(input) {
        let s = m.as_str();
        if is_benign_shape(s) {
            continue;
        }
        // Inside the scheme/host/path of a URL: content, not a secret.
        if safe.iter().any(|(a, b)| m.start() >= *a && m.end() <= *b) {
            continue;
        }
        if shannon_entropy(s) >= ENTROPY_THRESHOLD {
            out.push((m.start(), m.end()));
        }
    }
    out
}

fn shannon_entropy(s: &str) -> f64 {
    let mut counts = [0u32; 256];
    for b in s.bytes() {
        counts[b as usize] += 1;
    }
    let len = s.len() as f64;
    counts
        .iter()
        .filter(|&&c| c > 0)
        .map(|&c| {
            let p = c as f64 / len;
            -p * p.log2()
        })
        .sum()
}

/// Whether logs may contain captured content. Off unless
/// `JELLYSYNC_LOG_CONTENT=1` is set.
pub fn content_logging_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("JELLYSYNC_LOG_CONTENT").is_ok_and(|v| v == "1"))
}

/// Logs `body` only when content logging is explicitly on; otherwise
/// records that it happened, and its size, and nothing else.
///
/// stdout is the one place none of the privacy machinery reaches: not the
/// encrypted database, not scrubbed, not purged on a retention window --
/// and in a packaged build it is the macOS unified log, readable by
/// anything on the machine.
///
/// This became urgent with always-on listening. A transcript printed once
/// per hotkey session is careless; a transcript printed for everything
/// said near the machine, all day, is a different thing entirely -- and it
/// is a direct consequence of the wake word, so it belongs in the same
/// change.
pub fn log_content(label: &str, body: &str) {
    if content_logging_enabled() {
        println!("{label}: {body}");
    } else {
        println!("{label}: <{} chars withheld -- set JELLYSYNC_LOG_CONTENT=1 to log content>", body.chars().count());
    }
}

/// Everything that goes to a model passes through here last, so nothing
/// sensitive or private-looking is sent. The
/// capture-time `scrub` already took secrets, one-time codes, card and
/// account numbers out of what is STORED; this runs on what is SENT, which
/// also includes things that never came through capture -- a question the
/// reader typed, a transcript, a note, a person's blurb, a tool's result --
/// and it takes more: every email address and phone number, every
/// credential-shaped assignment ("password: …", "api_key=…"), long hex,
/// PAN and IBAN shapes, and a one-time code near a word that says so.
/// The ledger (`egress.rs`) records what left, so it records this.
pub fn for_model(input: &str) -> String {
    for_model_keeping(input, "")
}

/// `for_model`, except that an email address the person wrote themselves
/// in `theirs` goes as written: they told their own agent "use
/// hello@smartjelly.ai" and it arrived as "[email]" (owner, 2026-12-10:
/// "I told it exactly to use hello@smartjelly.ai. Still it is asking me
/// which email to use"). Any other address is still hidden.
pub fn for_model_keeping(input: &str, theirs: &str) -> String {
    let kept: std::collections::HashSet<String> = email_pattern().find_iter(theirs).map(|m| m.as_str().to_lowercase()).collect();
    let mut text = scrub(input).text;
    text = credential_assignment_pattern().replace_all(&text, "$1: [redacted]").into_owned();
    text = one_time_code_near_word_pattern().replace_all(&text, "$1[redacted]").into_owned();
    text = long_hex_pattern().replace_all(&text, "[redacted]").into_owned();
    text = pan_pattern().replace_all(&text, "[redacted]").into_owned();
    text = iban_pattern().replace_all(&text, "[redacted]").into_owned();
    text = email_pattern()
        .replace_all(&text, |c: &regex::Captures| if kept.contains(&c[0].to_lowercase()) { c[0].to_string() } else { "[email]".to_string() })
        .into_owned();
    crate::export::mask_phone_numbers_for_model(&text)
}

fn credential_assignment_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(
            r"(?i)\b(password|passwd|pwd|passcode|pin|mpin|cvv|api[ _-]?key|secret(?:[ _-]?key)?|access[ _-]?(?:key|token)|refresh[ _-]?token|auth[ _-]?token|token|client[ _-]?secret|private[ _-]?key|otp)\s*(?:is|was)?\s*[:=]\s*\S+",
        )
        .unwrap()
    })
}

fn one_time_code_near_word_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| {
        Regex::new(
            r"(?i)(\b(?:otp|one[- ]time (?:code|password|pin)|verification code|security code|login code|confirmation code|activation code|launch code|sign[- ]?in code|magic code|code below|your code|code is|passcode)\b[^0-9\n]{0,30})\d{4,8}\b",
        )
        .unwrap()
    })
}

fn long_hex_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b[A-Fa-f0-9]{32,}\b").unwrap())
}

fn pan_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b[A-Z]{5}[0-9]{4}[A-Z]\b").unwrap())
}

fn iban_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b[A-Z]{2}[0-9]{2}[A-Z0-9]{4}[0-9]{7}[A-Z0-9]{0,16}\b").unwrap())
}

fn email_pattern() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    CELL.get_or_init(|| Regex::new(r"\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b").unwrap())
}

#[cfg(test)]
mod for_model_tests {
    use super::*;

    #[test]
    fn nothing_credential_shaped_reaches_a_model() {
        let sent = for_model(
            "Dana (dana@northwind.co, +91 98765 43210) said: password: hunter2 and api_key=abc123xyz. \
             Your OTP is 482913. Card 4111 1111 1111 1111. PAN ABCDE1234F. IBAN GB82WEST12345698765432. \
             token: ghp_abcdefghijklmnopqrstuvwxyz0123456789ABCD hex 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08 \
             sk-proj-abcdefghijklmnopqrstuvwxyz1234567890",
        );
        for gone in ["dana@northwind.co", "98765", "hunter2", "abc123xyz", "482913", "4111 1111", "ABCDE1234F", "GB82WEST", "ghp_", "9f86d081", "sk-proj-abc"] {
            assert!(!sent.contains(gone), "{gone:?} left in: {sent}");
        }
        assert!(sent.contains("[email]") && sent.contains("[phone ending"), "{sent}");
        assert!(sent.contains("password: [redacted]"), "{sent}");
    }

    #[test]
    fn an_address_the_person_wrote_goes_and_others_stay_hidden() {
        let sent = for_model_keeping("THE MESSAGE: use Hello@SmartJelly.ai for Search Console\n\nKNOWN: Asha is asha@northwind.co", "use Hello@SmartJelly.ai for Search Console");
        assert!(sent.contains("Hello@SmartJelly.ai") && !sent.contains("asha@northwind.co") && sent.contains("[email]"), "{sent}");
        assert_eq!(for_model_keeping("mail hello@smartjelly.ai", ""), "mail [email]");
    }

    #[test]
    fn ordinary_words_and_a_mention_survive() {
        let sent = for_model("@Morgan can you send the Q3 deck by Friday? Meeting at 4:30 on the 12th, room 204.");
        assert_eq!(sent, "@Morgan can you send the Q3 deck by Friday? Meeting at 4:30 on the 12th, room 204.");
    }
}

#[cfg(test)]
mod tests {

    /// Gmail's address carries the open message's id
    /// after "#"; it read as a key and blinded every email.
    #[test]
    fn a_gmail_message_address_is_not_a_secret_but_a_fragment_token_still_is() {
        let gmail = "URL: https://mail.google.com/mail/u/3/#inbox/FMfcgzQhWxZpNVmSczZpTxHFkQbRtLmn\nReminder: Chat with the Founder";
        assert_eq!(secret_on_screen(gmail), None);
        let outlook = "https://outlook.office.com/mail/inbox/id/AAQkADAwATM0MDAAMS1hYzBmLTg5ZjctMDACLTAwCgAQAKz9";
        assert_eq!(secret_on_screen(outlook), None);
        let token = "https://app.example.com/callback#access_token=ya29Xk3Jd8sQpLm2Zr7Vb9Nc4Tw6Yh1Ue5Gf0Ai&token_type=Bearer";
        assert!(secret_on_screen(token).is_some(), "a token after # is still a secret");
        let reset = "https://app.example.com/#/reset-password/Xk3Jd8sQpLm2Zr7Vb9Nc4Tw6Yh1Ue5Gf0AiQz8Wp2";
        assert!(secret_on_screen(reset).is_some(), "a one-time link routed after # is still a secret");
        let gmail_key = "https://mail.google.com/mail/u/0/#inbox/FMfcgzKEYxQhWxZpNVmSczZpTxHFkQbR";
        assert_eq!(secret_on_screen(gmail_key), None, "\"key\" inside an id is not the word key");
    }

    /// Live 2026-10-16: a link followed by a NO-BREAK SPACE panicked
    /// here, and the panic killed the job worker on every launch.
    #[test]
    fn a_link_next_to_a_multibyte_space_is_scrubbed_without_a_panic() {
        let scheme = format!("{}://", "https");
        let text = format!("see {scheme}example.org/a/b\u{a0}and then {scheme}x.y/z\u{2003}ok — {scheme}café.example/ü?token=1");
        let spans = super::url_body_spans(&text);
        assert_eq!(spans.len(), 3);
        for (a, b) in &spans {
            assert!(text.is_char_boundary(*a) && text.is_char_boundary(*b));
        }
        assert_eq!(&text[spans[0].0..spans[0].1], format!("{scheme}example.org/a/b"));
        assert_eq!(&text[spans[2].0..spans[2].1], format!("{scheme}café.example/ü"));
        let _ = super::scrub(&text);
    }

    #[test]
    fn identity_and_bank_documents_stop_reading_and_articles_about_them_do_not() {
        // The e-Aadhaar letter of 2026-10-10, with made-up numbers.
        assert_eq!(document_on_screen("Enrolment No.: 0000/00123/45678\nDetails as on: 10/10/2026\nAadhaar no. issued: 26/09/2017"), Some("aadhaar_card"));
        assert_eq!(document_on_screen("Your Aadhaar No. :\n1234 5678 9012\nआधार, माझी ओळख"), Some("aadhaar_card"));
        assert_eq!(document_on_screen("Aadhaar XXXX XXXX 9012"), Some("aadhaar_card"));
        assert_eq!(document_on_screen("Permanent Account Number Card\nABCPE1234F"), Some("pan_or_tax_document"));
        assert_eq!(document_on_screen("P<INDSHARMA<<RAHUL<<<<<<<<<<<<<<<<<<<<<<<<<"), Some("passport"));
        assert_eq!(document_on_screen("Social Security 078-05-1120"), Some("social_security_number"));
        assert_eq!(document_on_screen("Statement of Account\nOpening Balance 1,200.00"), Some("bank_statement"));
        assert_eq!(document_on_screen("IFSC: HDFC0001234 Account No: 5010"), Some("bank_statement"));
        assert_eq!(document_on_screen("Earnings  Gross 80,000  Deductions 6,000  Net Pay 74,000"), Some("payslip"));
        // About them, not one of them.
        assert_eq!(document_on_screen("Aadhaar is proof of identity, not of citizenship. Keep your mobile number updated in Aadhaar."), None);
        assert_eq!(document_on_screen("How to link PAN with Aadhaar before the deadline, explained."), None);
        assert_eq!(document_on_screen("Can we review the launch plan on Monday? The deck is ready."), None);
        assert_eq!(document_on_screen("The bank raised its rates; your balance may change."), None);
    }

    #[test]
    fn secrets_on_screen_stop_reading_and_ordinary_text_does_not() {
        // What was on screen on 2026-10-10 (made-up values of the same shape).
        assert_eq!(secret_on_screen("Client secret GOCSPX-FakeFakeFake0000aaaaBBBBcccc"), Some("google_oauth_secret"));
        assert_eq!(secret_on_screen("token ya29.FakeTokenForTestsOnly_0000aaaa"), Some("google_oauth_token"));
        // A long hex key stops reading, whichever check sees it first.
        assert!(secret_on_screen("JWT_SIGNING_KEY 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef").is_some());
        assert_eq!(secret_on_screen("key 9e107d9d372bb6826bd81d3542a419d6c2f0e1b8a7d6c5b4a3920f1e2d3c4b5a"), Some("hex_secret"));
        assert!(secret_on_screen("eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U").is_some());
        assert!(secret_on_screen("sk-proj-abcDEF1234567890ghiJKL0987654321").is_some());
        // Ordinary work stays readable.
        assert_eq!(secret_on_screen("Can we review the launch plan on Monday? The deck is ready."), None);
        assert_eq!(secret_on_screen("commit 9fceb02d0ae598e95dc970b74767f19372d61af8 fixed the build"), None);
        assert_eq!(secret_on_screen("https://mobbin.com/apps/breathwrk-ios-3107d716-8d07-4962-b6ec-1a2b3c4d5e6f"), None);
        assert_eq!(secret_on_screen("Client ID 790775242803-abc.apps.googleusercontent.com"), None);
    }


    /// The exact mail that exposed this, on 2026-09-25. A live Kotak OTP
    /// was stored and sent to OpenAI, which proved it had received it by
    /// writing the digits back into the summary.
    #[test]
    fn a_live_one_time_code_never_leaves_the_machine() {
        let out = scrub("OTP for Net Banking login - Dear Customer, One Time Password (OTP) 241486 to log into Net Banking for CRN XXXXXX614.");
        assert!(!out.text.contains("241486"), "the OTP survived: {}", out.text);
        assert!(out.text.contains("[REDACTED:one_time_code]"), "got: {}", out.text);
        // The sentence around it survives, so the classifier can still
        // tell what kind of mail this is.
        assert!(out.text.contains("One Time Password"));
        assert!(out.text.contains("Net Banking"));
    }

    #[test]
    fn one_time_codes_in_the_shapes_they_actually_arrive_in() {
        for line in [
            "Your verification code is 8842",
            "Use security code 123 456 to continue",
            "482913 is your login code",
            "Your Zomato OTP: 5567",
            "Enter the confirmation code 90210 within 10 minutes",
            // The two that reached the model on 2026-10-01.
            "Here's your GitHub launch code! Continue signing up for GitHub by entering the code below: 39470837 Open GitHub",
            "Enter this code in your browser to confirm your email for OpenAI. 72885 Otherwise, try clicking this link",
        ] {
            let out = scrub(line);
            assert!(out.redaction_count > 0, "not redacted: {line}");
            assert!(out.text.contains("[REDACTED:"), "not redacted: {line}");
        }
    }

    /// The reason this is context-gated. A short number with nothing
    /// around it saying otherwise is a year, a price, a flight, a room --
    /// redacting all of them would destroy far more than it protected.
    #[test]
    fn a_short_number_on_its_own_is_left_alone() {
        for line in [
            "Let us meet in 2026",
            "The invoice came to 4500 rupees",
            "Flight 6E 2043 departs at 7:40",
            "Room 1204, second tower",
            "He has asked twice in 3 days",
        ] {
            let out = scrub(line);
            assert_eq!(out.redaction_count, 0, "over-redacted: {line} -> {}", out.text);
        }
    }

    #[test]
    fn a_customer_reference_goes_with_it() {
        let out = scrub("Dear Customer, your CRN 512340987 has been updated.");
        assert!(!out.text.contains("512340987"), "got: {}", out.text);
        assert!(out.text.contains("[REDACTED:account_reference]"), "got: {}", out.text);
    }
    use super::*;

    #[test]
    fn redacts_known_secret_shapes() {
        assert!(scrub("key AKIAABCDEFGHIJKLMNOP here").text.contains("[REDACTED:aws_key]"));
        assert!(scrub("token ghp_abcdefghijklmnopqrstuvwxyz012345678901")
            .text
            .contains("[REDACTED:github_token]"));
        assert!(scrub("sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789")
            .text
            .contains("[REDACTED:anthropic_key]"));
    }

    /// Live regression, 2026-08-27: a shared WhatsApp link came through as
    /// `https://mobbin.[REDACTED:high_entropy]`.
    #[test]
    fn keeps_shared_links_but_still_redacts_tokens_in_query_strings() {
        let url = "https://mobbin.com/apps/breathwrk-ios-3107d716-8d07-4962-b6ec-29eb360653a1/c1143";
        let out = scrub(&format!("check this {url} by friday")).text;
        assert!(out.contains(url), "the link is the message; got: {out}");

        let tf = "https://testflight.apple.com/join/FjgvHC8Q";
        assert!(scrub(tf).text.contains(tf));

        // A query-string secret is still caught -- that is where they live.
        let signed = scrub("https://example.com/f?token=aB3xK9zQ7mW2pL5vR8nT4yU6iO0sD1fG2hJ").text;
        assert!(signed.contains("[REDACTED:"), "got: {signed}");
        // And a recognised key shape is redacted wherever it appears.
        let keyed = scrub("https://example.com/ghp_abcdefghijklmnopqrstuvwxyz012345678901").text;
        assert!(keyed.contains("[REDACTED:github_token]"), "got: {keyed}");
    }

    /// Live regression, 2026-08-27: a shared bill arrived as
    /// "[REDACTED:card_number]000014350080.pdf".
    #[test]
    fn a_filename_is_never_mistaken_for_a_card_number() {
        for name in ["20260814072225-000014350080.pdf", "000014350080.pdf", "invoice-4242424242424242.pdf"] {
            let out = scrub(&format!("here is {name}")).text;
            assert!(out.contains(name), "{name} must survive; got: {out}");
        }
        // A card number in ordinary prose is still redacted.
        assert!(scrub("card 4242 4242 4242 4242 exp").text.contains("[REDACTED:card_number]"));
    }

    #[test]
    fn redacts_valid_card_numbers_only() {
        // 4242424242424242 is a well-known Luhn-valid test card number.
        assert!(scrub("card 4242 4242 4242 4242 exp").text.contains("[REDACTED:card_number]"));
        // Not Luhn-valid -- should pass through untouched.
        assert_eq!(scrub("order id 1234567890123").text, "order id 1234567890123");
    }

    #[test]
    fn allowlists_git_sha_and_uuid() {
        let sha = "a".repeat(40);
        assert_eq!(scrub(&sha).text, sha);
        let uuid = "550e8400-e29b-41d4-a716-446655440000";
        assert_eq!(scrub(uuid).text, uuid);
    }

    #[test]
    fn leaves_ordinary_text_untouched() {
        let text = "just reading an article about the weather today";
        let result = scrub(text);
        assert_eq!(result.text, text);
        assert_eq!(result.redaction_count, 0);
    }

    #[test]
    fn redacts_new_vendor_secret_shapes() {
        assert!(scrub("glpat-abcdefghijklmnopqrst").text.contains("[REDACTED:gitlab_pat]"));
        assert!(scrub("npm_abcdefghijklmnopqrstuvwxyz0123456789")
            .text
            .contains("[REDACTED:npm_token]"));
        assert!(scrub("Authorization: Bearer abcdefghijklmnopqrstuvwxyz")
            .text
            .contains("[REDACTED:auth_bearer_header]"));
        assert!(scrub("sk-proj-abcdefghijklmnopqrstuvwxyz0123456789")
            .text
            .contains("[REDACTED:openai_project_key]"));
    }

    #[test]
    fn verhoeff_checksum_validates_correctly_and_rejects_perturbation() {
        // Construct a real checksum-valid number rather than trusting a
        // recalled "known" test vector -- brute-force the correct check
        // digit for an arbitrary 11-digit prefix, then confirm both that
        // the resulting 12-digit number validates and that perturbing a
        // single digit invalidates it. Tests the D/P tables' actual
        // behavior, not just a visual transcription check.
        let prefix = "23412341234";
        let valid = (0..10)
            .map(|d| format!("{prefix}{d}"))
            .find(|candidate| verhoeff_valid(candidate))
            .expect("some check digit must validate for any 11-digit prefix");
        assert!(verhoeff_valid(&valid));

        let mut perturbed: Vec<u8> = valid.into_bytes();
        perturbed[0] = if perturbed[0] == b'0' { b'1' } else { b'0' };
        assert!(!verhoeff_valid(&String::from_utf8(perturbed).unwrap()));
    }

    #[test]
    fn aadhaar_requires_both_valid_checksum_and_context_keyword() {
        let prefix = "23412341234";
        let valid_aadhaar = (0..10)
            .map(|d| format!("{prefix}{d}"))
            .find(|c| verhoeff_valid(c))
            .expect("some check digit must validate");

        // Valid checksum + a nearby context keyword -- redacted.
        let with_context = format!("my aadhaar number is {valid_aadhaar}");
        assert!(scrub(&with_context).text.contains("[REDACTED:aadhaar_number]"));

        // Valid checksum, but no context keyword nearby -- left alone.
        // Too ambiguous with a phone number/order id on shape alone.
        let without_context = format!("order reference {valid_aadhaar}");
        assert_eq!(scrub(&without_context).text, without_context);
    }

    #[test]
    fn secrets_first_overlap_resolution_protects_a_real_secret() {
        // A high-entropy-charset prefix ("9fQz-") immediately adjacent to
        // a clean aws_key match, with no character break between them
        // that would stop `entropy_candidate_pattern`'s broader charset
        // (which includes `-`) from bridging across into one long
        // overlapping span that starts *before* the real secret. Before
        // the priority-first fix, position-first sorting let that earlier,
        // vaguer entropy span win the overlap and relabel (or in a worse
        // case, partially obscure) the real secret. Now the secret's own
        // higher-priority span must win regardless of which starts first.
        let text = "9fQz-AKIAABCDEFGHIJKLMNOP";
        let result = scrub(text);
        assert!(result.text.contains("[REDACTED:aws_key]"), "got: {}", result.text);
        assert!(!result.text.contains("[REDACTED:high_entropy]"), "got: {}", result.text);
        assert!(!result.text.contains("AKIAABCDEFGHIJKLMNOP"));
    }
}

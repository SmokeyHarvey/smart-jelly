//! Phase 5.2: what may leave the machine.
//!
//! Everything else in this app is built on the promise that captures stay
//! local. An export surface -- MCP, Notion, Apple Notes -- breaks that
//! promise by design, so the question stops being "can we expose it" and
//! becomes "what exactly, and who decided".
//!
//! Two rules hold at every level:
//!
//! 1. **Raw captures never leave.** Only derived rows -- tasks, mail
//!    items, people -- are exportable. A screen capture is the most
//!    invasive thing here and has no business on a remote surface.
//! 2. **Secrets never leave.** `scrub::scrub` runs on every exported
//!    string regardless of policy, so an API key pasted into a chat cannot
//!    be exported even at the most permissive setting.
//!
//! On top of that the reader picks a policy. The default removes contact
//! identifiers -- phone numbers, emails, handles -- because they are the
//! most re-identifying part of the data and the least useful for
//! reasoning: an assistant can help with "reply to the plumber" without
//! ever holding the plumber's number.

use crate::scrub;

/// How much of an exportable row may leave the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExportPolicy {
    /// Structure only: categories, dates, counts. No free text at all.
    /// For answering "how many open tasks" without saying what they are.
    Minimal,
    /// The default. Content kept, contact identifiers removed.
    Standard,
    /// Everything as stored, secrets still scrubbed. Only for a surface
    /// the reader trusts as much as the app itself.
    Full,
}

impl ExportPolicy {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "minimal" => Self::Minimal,
            "full" => Self::Full,
            // Anything unrecognised falls to the safer middle rather than
            // the permissive end -- a typo in a setting must never widen
            // what leaves the machine.
            _ => Self::Standard,
        }
    }

    pub fn as_setting(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Standard => "standard",
            Self::Full => "full",
        }
    }
}

/// Placeholder for text withheld by policy, rather than an empty string --
/// a consumer can tell "nothing here" from "not shown to you".
pub const WITHHELD: &str = "[withheld]";

/// Applies the policy to one string.
///
/// Secrets are scrubbed first and unconditionally: the policy decides how
/// much *personal* detail leaves, never whether a credential does.
pub fn redact(text: &str, policy: ExportPolicy) -> String {
    if text.trim().is_empty() {
        return String::new();
    }
    let scrubbed = scrub::scrub(text).text;
    match policy {
        ExportPolicy::Minimal => WITHHELD.to_string(),
        ExportPolicy::Full => scrubbed,
        ExportPolicy::Standard => mask_identifiers(&scrubbed),
    }
}

/// Removes the things that identify a person outside the conversation:
/// phone numbers, email addresses, and @handles.
///
/// Deliberately not a name detector. Names are what make a task
/// intelligible ("reply to Ada about the deck"), and a name alone is
/// far weaker as an identifier than a number someone can be called on. A
/// reader who wants names gone should choose `Minimal`, which is honest
/// about what it costs, rather than trust a name-guessing heuristic that
/// would miss half of them and mangle ordinary words.
fn mask_identifiers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for token in split_keeping_separators(text) {
        if looks_like_email(&token) {
            out.push_str("[email]");
        } else if looks_like_handle(&token) {
            out.push_str("[handle]");
        } else {
            out.push_str(&token);
        }
    }
    mask_phone_numbers(&out)
}

/// Splits into runs of "wordish" characters and everything else, keeping
/// both so the text can be rebuilt exactly.
fn split_keeping_separators(text: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_word = false;
    for c in text.chars() {
        let wordish = c.is_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '+');
        if wordish != in_word && !cur.is_empty() {
            parts.push(std::mem::take(&mut cur));
        }
        in_word = wordish;
        cur.push(c);
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
}

fn looks_like_email(token: &str) -> bool {
    let Some((local, domain)) = token.split_once('@') else { return false };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-')
}

fn looks_like_handle(token: &str) -> bool {
    token.starts_with('@')
        && token.len() > 2
        && !token.contains('.')
        && token[1..].chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Masks runs of digits long enough to be a phone number, keeping the last
/// two so a human can still tell two contacts apart.
///
/// Counts digits across separators, because real numbers arrive as
/// "+91 55 51234 567", "(555) 010-9999" and "55-51234-567" -- a
/// digits-only rule misses every one of them. Directional marks are
/// stripped first: WhatsApp wraps numbers in them, and they would
/// otherwise break the run.
/// `mask_phone_numbers`, for `scrub::for_model`: the same rule at the
/// model boundary as at the export one.
pub(crate) fn mask_phone_numbers_for_model(text: &str) -> String {
    mask_numbers(text, true).replace("[number ending", "[phone ending")
}

fn mask_phone_numbers(text: &str) -> String {
    mask_numbers(text, false)
}

/// `for_model`: only what is shaped like a phone number is masked as one
/// (see below); otherwise -- exports, where an ambiguous reference is
/// masked rather than risked -- every 7+ digit run that is not a date.
fn mask_numbers(text: &str, for_model: bool) -> String {
    const MIN_DIGITS: usize = 7;
    let cleaned: String = text.chars().filter(|c| !matches!(c, '\u{202a}'..='\u{202e}' | '\u{00a0}')).collect();
    let chars: Vec<char> = cleaned.chars().collect();
    let mut out = String::with_capacity(cleaned.len());
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_ascii_digit() && chars[i] != '+' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        // Walk a candidate: digits plus the separators numbers are written with.
        let start = i;
        let mut digits: Vec<char> = Vec::new();
        // Group lengths, so a date's 4-2-2 or 2-2-4 shape can be told from
        // a phone number's. "2026-09-14" is eight digits joined by dashes
        // and matched the digit-count rule exactly.
        let mut groups: Vec<usize> = Vec::new();
        let mut this_group = 0usize;
        let mut j = i;
        while j < chars.len() {
            let c = chars[j];
            if c.is_ascii_digit() {
                digits.push(c);
                this_group += 1;
                j += 1;
            } else if matches!(c, ' ' | '-' | '(' | ')' | '+' | '.' | '/') {
                // A RUN of separators, not a single one: "(555) 010-9999"
                // puts ") " between two parts of one number, and stopping
                // at the first non-digit left the area code exposed.
                let mut k = j;
                while k < chars.len() && matches!(chars[k], ' ' | '-' | '(' | ')' | '+' | '.' | '/') {
                    k += 1;
                }
                // Only bridge it if digits genuinely resume, and the gap is
                // short enough to be punctuation rather than prose.
                if k - j <= 3 && chars.get(k).is_some_and(|n| n.is_ascii_digit()) {
                    groups.push(std::mem::take(&mut this_group));
                    j = k;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        if this_group > 0 {
            groups.push(this_group);
        }
        let n = digits.len();
        let plus = chars[start..j].contains(&'+');
        // Which runs are phone numbers (2026-10-05). Every 7+ digit run
        // used to be one: "2/10/2026", a company's registration number and
        // a receipt's 14 digits all reached the model as "[phone ending
        // NN]", which hid real facts and taught nothing true. Now:
        //   + prefix, or 10-12 digits -- every mobile format, with or
        //     without a country code: a phone, always;
        //   7-9 digits -- a phone only right after a word that says so;
        //   13 or more -- longer than any phone: an account or receipt
        //     number, still masked, but named for what it is.
        let phone = !for_model || (n >= MIN_DIGITS && ((plus && n <= 15) || (10..=12).contains(&n) || (n <= 9 && says_phone(&out))));
        if n >= MIN_DIGITS && !looks_like_a_date(&groups) && (phone || n >= 13) {
            out.push_str(if phone { "[number ending " } else { "[long number ending " });
            out.extend(digits.iter().rev().take(2).rev());
            out.push(']');
            i = j;
        } else if j > start {
            // Emit the WHOLE candidate, not just its first character.
            // Advancing by one re-scanned the tail: "2026-09-14" was
            // rejected as a date, then "026-09-14" matched on the next
            // pass and produced "2[number ending 14]".
            out.extend(&chars[start..j]);
            i = j;
        } else {
            out.push(chars[start]);
            i = start + 1;
        }
    }
    out
}

/// Whether the digit groups read as a written date rather than a number
/// someone can be called on.
///
/// Three groups shaped 4-2-2 or 2-2-4 (and the day/month halves being
/// plausible) is a date in every common written form -- 2026-09-14,
/// 14/09/2026, 11.09.2026. A phone number does not arrive in that shape.
fn looks_like_a_date(groups: &[usize]) -> bool {
    // Day and month may be one digit or two: 2/10/2026, 2026-9-4.
    let dm = |g: usize| g == 1 || g == 2;
    match groups {
        [4, a, b] | [a, b, 4] => dm(*a) && dm(*b),
        // A date with the time after it, as recorders and editors name
        // their files: "2026-12-19 20-48", "2026-12-19 20.48.08" (live
        // 2026-12-19: an export's name reached the agent as "[phone
        // ending 48]" and it could not find the file).
        [4, a, b, rest @ ..] if dm(*a) && dm(*b) && (2..=3).contains(&rest.len()) && rest.iter().all(|g| dm(*g)) => true,
        _ => false,
    }
}

/// Whether the text just before a short number calls it a phone number.
fn says_phone(before: &str) -> bool {
    let tail: String = before.chars().rev().take(28).collect::<Vec<_>>().into_iter().rev().collect::<String>().to_lowercase();
    let words: Vec<&str> = tail.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    words.iter().any(|w| matches!(*w, "phone" | "mobile" | "mob" | "tel" | "telephone" | "call" | "contact" | "whatsapp" | "cell" | "ph" | "landline"))
}

/// A task as it leaves the machine.
#[derive(Debug, serde::Serialize)]
pub struct ExportedTask {
    pub id: String,
    pub description: String,
    pub app: String,
    pub contact: Option<String>,
    pub deadline: Option<String>,
    pub status: String,
    pub kind: String,
    pub created_at: i64,
}

/// A person as they leave the machine. No aliases, no handles, no phone
/// numbers -- those are the identity, and the identity is what the export
/// has least business carrying.
#[derive(Debug, serde::Serialize)]
pub struct ExportedPerson {
    pub name: String,
    pub relation: Option<String>,
    pub facts: Vec<String>,
}

/// A mail item as it leaves the machine. `raw_excerpt` is deliberately
/// absent at every policy level: it is the nearest thing to a raw capture
/// in this table.
#[derive(Debug, serde::Serialize)]
pub struct ExportedMailItem {
    pub id: String,
    pub category: String,
    pub sender: String,
    pub summary: String,
    pub state: String,
    pub created_at: i64,
}

/// The exportable view of the memory, with the policy already applied.
///
/// A single place that decides what leaves, so a future surface -- MCP,
/// Notion, anything -- cannot accidentally read the tables directly and
/// bypass the policy. Every one of these takes the policy explicitly
/// rather than reading a setting, so a caller cannot forget to pass one.
pub struct Exporter<'a> {
    storage: &'a crate::storage::Storage,
    policy: ExportPolicy,
}

impl<'a> Exporter<'a> {
    pub fn new(storage: &'a crate::storage::Storage, policy: ExportPolicy) -> Self {
        Self { storage, policy }
    }

    pub fn policy(&self) -> ExportPolicy {
        self.policy
    }

    /// Open tasks, newest first.
    pub fn tasks(&self, limit: usize) -> Vec<ExportedTask> {
        self.storage
            .list_tasks()
            .into_iter()
            .filter(|t| t.status == "open")
            .take(limit)
            .map(|t| ExportedTask {
                id: t.id,
                description: redact(&t.description, self.policy),
                app: t.source_app_name,
                // A contact is very often a bare phone number in this
                // data, so it goes through the same masking as free text.
                contact: t.contact.as_deref().map(|c| redact(c, self.policy)),
                deadline: t.deadline_label.map(|d| redact(&d, self.policy)),
                status: t.status,
                kind: t.kind,
                created_at: t.created_at,
            })
            .collect()
    }

    /// People, with what is currently believed about them.
    pub fn people(&self, limit: usize) -> Vec<ExportedPerson> {
        // Only real people. A bare handle -- an unnamed phone contact --
        // has nothing but its number to export, so it comes out as
        // "[number ending 49]" with no relation and no facts: a row that
        // costs privacy and carries no meaning. `people.kind` (Phase 0.2)
        // is what makes this distinction available.
        let kinds = self.storage.person_kinds();
        self.storage
            .list_people_you_know()
            .into_iter()
            .filter(|p| {
                kinds.get(&p.person_id).map(String::as_str) == Some("person")
            })
            .take(limit)
            .map(|p| ExportedPerson {
                name: redact(&p.display_name, self.policy),
                // Only a settled relation leaves. A tentative or
                // contested one is something Jelly has not decided
                // either, and exporting it would state as fact what the
                // app itself withholds from its own prompts.
                relation: p
                    .relations
                    .iter()
                    .find(|r| r.confidence != "tentative")
                    .map(|r| redact(&r.value, self.policy)),
                facts: p
                    .other_facts
                    .into_iter()
                    .flat_map(|(ft, values)| {
                        values
                            .into_iter()
                            .filter(|v| v.confidence != "tentative")
                            .map(move |v| format!("{ft}: {}", v.value))
                    })
                    .map(|f| redact(&f, self.policy))
                    .collect(),
            })
            .collect()
    }

    /// Mail items still wanting attention. `raw_excerpt` is never included
    /// -- see `ExportedMailItem`.
    pub fn mail(&self, limit: usize) -> Vec<ExportedMailItem> {
        self.storage
            // Filtered in the query rather than after: an exporter should
            // never hold rows it is not allowed to emit.
            .list_mail_items(&["pending", "seen", "kept", "remind_pending"])
            .into_iter()
            .take(limit)
            .map(|m| ExportedMailItem {
                id: m.id,
                category: m.category,
                sender: redact(&m.sender, self.policy),
                summary: redact(&m.summary, self.policy),
                state: m.state,
                created_at: m.created_at,
            })
            .collect()
    }
}

#[cfg(test)]
mod model_number_tests {
    use super::mask_phone_numbers_for_model as m;

    #[test]
    fn phones_are_masked_for_the_model_and_other_numbers_are_not() {
        // Phones, every shape.
        assert_eq!(m("Phone: +919876543226"), "Phone: [phone ending 26]");
        assert_eq!(m("call me on 98765 43210"), "call me on [phone ending 10]");
        assert_eq!(m("(555) 010-9999"), "([phone ending 99]");
        assert_eq!(m("WhatsApp 2345 678"), "WhatsApp [phone ending 78]");
        // Dates, with one-digit days and months.
        assert_eq!(m("Placed At: 2/10/2026, 9:52 pm"), "Placed At: 2/10/2026, 9:52 pm");
        assert_eq!(m("due 2026-9-4"), "due 2026-9-4");
        // A company number with no phone word: read as written.
        assert_eq!(m("Your company number is 10776514."), "Your company number is 10776514.");
        // Longer than any phone: still masked, named for what it is.
        assert_eq!(m("12345678901260KKBK_ChallanReceipt.pdf"), "[long number ending 60]KKBK_ChallanReceipt.pdf");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reason this module exists: a contact identifier must not leave
    /// at the default policy. Your own task list stores contacts as phone
    /// numbers, so this is the realistic case, not a contrived one.
    #[test]
    fn a_phone_number_does_not_survive_the_default_policy() {
        for raw in [
            "Reply to +91 55 51234 567 about the deck",
            "call (555) 010-9999 tomorrow",
            "ring 55-51234-567 back",
            "\u{202a}+91\u{a0}55\u{a0}51234\u{a0}567\u{202c}",
        ] {
            let out = redact(raw, ExportPolicy::Standard);
            let digits: String = out.chars().filter(char::is_ascii_digit).collect();
            assert!(
                digits.len() <= 2,
                "a callable number leaked through {raw:?} -> {out:?}"
            );
        }
    }

    #[test]
    fn emails_and_handles_are_masked_but_the_sentence_survives() {
        let out = redact("ping ada@example.com or @adalin about Friday", ExportPolicy::Standard);
        assert!(!out.contains("ada@example.com"), "{out}");
        assert!(!out.contains("@adalin"), "{out}");
        assert!(out.contains("about Friday"), "the task must still be intelligible: {out}");
    }

    /// Names are kept on purpose -- see `mask_identifiers`. A reader who
    /// wants them gone has `Minimal`, which says so plainly.
    #[test]
    fn names_are_kept_at_the_default_policy() {
        let out = redact("Send Ada the pitch deck", ExportPolicy::Standard);
        assert_eq!(out, "Send Ada the pitch deck");
    }

    /// Ordinary numbers are not phone numbers.
    #[test]
    fn amounts_and_short_numbers_are_left_alone() {
        for raw in ["pay 650 for electricity", "order PB-44215", "the 3.5 release", "5250 per flat"] {
            assert_eq!(redact(raw, ExportPolicy::Standard), raw, "mangled {raw:?}");
        }
    }

    /// A credential must not leave at ANY policy, including the most
    /// permissive one.
    #[test]
    fn secrets_never_leave_even_at_full() {
        let raw = "the key is sk-proj-abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGH";
        for policy in [ExportPolicy::Minimal, ExportPolicy::Standard, ExportPolicy::Full] {
            let out = redact(raw, policy);
            assert!(
                !out.contains("sk-proj-abcdefghijklmnopqrstuvwxyz"),
                "a secret survived {policy:?}: {out}"
            );
        }
    }

    /// Dates must survive: deadlines are the point of half these rows,
    /// and "2026-09-14" is eight digits joined by dashes, which matched
    /// the naive phone rule exactly.
    #[test]
    fn dates_and_references_are_not_mistaken_for_numbers() {
        for raw in [
            "the window closes 2026-09-14",
            "settlement TaeIBE390BVkOz on 14/09/2026",
            "meeting at 5:00 PM on 11.09.2026",
            "the file Open Smart Jelly Reel 2026-12-19 20-48.mp4",
            "Screen Recording 2026-12-19 at 6.44.08 PM.mov",
        ] {
            let out = redact(raw, ExportPolicy::Standard);
            assert!(
                !out.contains("[number ending"),
                "mangled a date or reference: {raw:?} -> {out:?}"
            );
        }
    }

    /// Where the two failure directions are not equal, this errs toward
    /// over-redaction ON PURPOSE.
    ///
    /// "invoice 2026-0001" is genuinely ambiguous with a phone number, and
    /// no rule separates them reliably. Masking an invoice number costs a
    /// little utility and the reader can choose `Full`; leaking a number
    /// someone can be called on cannot be undone. This test exists so the
    /// asymmetry is a recorded decision rather than an accident.
    #[test]
    fn an_ambiguous_reference_is_masked_rather_than_risked() {
        let out = redact("invoice 2026-0001 for 12,000", ExportPolicy::Standard);
        assert!(out.contains("[number ending"), "ambiguity resolves toward privacy: {out}");
        assert!(out.contains("12,000"), "the amount is not ambiguous and survives: {out}");
        // And the reader has a way to get it back.
        assert_eq!(
            redact("invoice 2026-0001 for 12,000", ExportPolicy::Full),
            "invoice 2026-0001 for 12,000"
        );
    }

    #[test]
    fn minimal_withholds_content_entirely() {
        assert_eq!(redact("Send Ada the deck", ExportPolicy::Minimal), WITHHELD);
        // Empty stays empty -- "[withheld]" would imply something was there.
        assert_eq!(redact("", ExportPolicy::Minimal), "");
    }

    /// An unknown setting must not widen what leaves.
    #[test]
    fn an_unrecognised_policy_falls_back_to_standard() {
        assert_eq!(ExportPolicy::from_setting("everything"), ExportPolicy::Standard);
        assert_eq!(ExportPolicy::from_setting(""), ExportPolicy::Standard);
        assert_eq!(ExportPolicy::from_setting("full"), ExportPolicy::Full);
        assert_eq!(ExportPolicy::from_setting("minimal"), ExportPolicy::Minimal);
    }
}

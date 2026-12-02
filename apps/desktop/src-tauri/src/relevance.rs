//! Relevance -- "is this even about me?", answered before any model runs.
//!
//! This is the first of the enrichment stages. It exists because of a
//! measured failure, not a theory: on 2026-08-26 the structured extraction
//! path returned **0 tasks** for a 60-message Telegram thread four runs in
//! a row, while the raw pass turned that same team discussion into eleven
//! to-do items ("Deploy the program on mainnet", "Fund the pool"). Those
//! were real requests -- just not aimed at the reader. No amount of prompt
//! tuning fixes that, because the model has no way to know who the reader
//! is; it has to be told.
//!
//! The rule: **in a group, nothing is yours unless something says so.** A
//! one-to-one thread is addressed by construction. In a group, the message
//! must name you -- an @mention, your name, or a reply to something you
//! wrote. Everything else is people talking near you.
//!
//! Deliberately deterministic and cheap: it runs on every message, and its
//! decisions can be explained to a user ("nobody mentioned you in this
//! thread") in a way a model's opinion cannot.

use crate::conversations::ParsedMessage;
use crate::resolution::is_direct_thread;
use regex::Regex;
use std::sync::OnceLock;

/// Does `text` name the reader? Matches `@handle` and bare-name mentions
/// at a word boundary, so "Kamran, can you..." counts while "Kamrannath"
/// (a different word entirely) does not.
pub fn mentions_identity(text: &str, identities: &[String]) -> bool {
    if identities.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    for identity in identities {
        let name = identity.trim().to_lowercase();
        if name.chars().count() < 3 {
            continue;
        }
        if lower.contains(&format!("@{name}")) {
            return true;
        }
        // Bare name, but only as a whole word.
        let mut from = 0;
        while let Some(pos) = lower[from..].find(&name) {
            let start = from + pos;
            let end = start + name.len();
            let before_ok = start == 0
                || !lower[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric());
            let after_ok = end >= lower.len()
                || !lower[end..].chars().next().is_some_and(|c| c.is_alphanumeric());
            if before_ok && after_ok {
                return true;
            }
            from = end;
        }
    }
    false
}

/// Is this conversation a mailbox rather than a chat?
///
/// The distinction decides what a name means. In a chat, "Kamran, please
/// review" is somebody talking to you. In a mailbox, "Kamran, your
/// purchase is confirmed" is a merge field -- your name is on every mail
/// by construction, because mail is addressed by definition. Matching on
/// the name there produces nothing but noise: on 2026-08-27 the
/// Mentions view was 100% mail, and every entry was a form letter.
///
/// So in a mailbox the bar is raised to something a template cannot fake:
/// an explicit @handle, or a reply to something the reader wrote.
pub fn is_mailbox(app_name: &str, thread_title: &str) -> bool {
    let app = app_name.to_lowercase();
    if matches!(app.trim(), "mail" | "outlook" | "spark" | "airmail" | "thunderbird" | "superhuman") {
        return true;
    }
    let t = thread_title.to_lowercase();
    ["gmail", "outlook.com", "proton mail", "protonmail", "fastmail", "zoho mail", "yahoo mail"]
        .iter()
        .any(|m| t.contains(m))
        || t.starts_with("inbox")
        || t.contains(" - inbox")
        || is_workspace_mail_title(thread_title)
}

/// Gmail on a Google Workspace account names the product after the
/// organisation: "Subject - sam@acme.example - Acme Mail", never
/// "Gmail". Missing this, the tab is read as a group chat -- folder
/// labels and "Share in chat" become messages, the window title becomes
/// the contact, and the tasks say "Google Chrome".
/// The shape is the account's address followed by a part ending in the
/// word "Mail".
pub fn is_workspace_mail_title(title: &str) -> bool {
    let parts: Vec<&str> = title.split(" - ").map(str::trim).collect();
    parts.windows(2).any(|w| {
        let address = w[0];
        let product = w[1].to_lowercase();
        address.contains('@') && address.contains('.') && !address.contains(' ') && product.split_whitespace().last() == Some("mail")
    })
}

/// Mail triage (v9) stage 6: which of the reader's own mail accounts a
/// mailbox conversation belongs to -- populates `mail_items.account_id`.
///
/// Deliberately one general rule, not a per-provider parser. Gmail
/// (`u/0`/`u/1` in the URL) was the obvious first idea, but it only
/// indexes into whichever accounts happen to be signed into *that
/// browser profile* -- it names a slot, not an address, and Outlook/Apple
/// Mail have no URL at all to parse. What every one of these apps
/// actually does put somewhere in the window/tab title is the account's
/// own email address (confirmed for Gmail: "Inbox -
/// sam@example.com - Gmail") -- so this looks for that
/// directly, in whichever title format the app happens to use, rather
/// than hand-writing a matcher per provider. `None` when the title
/// doesn't carry one (unknown/new mail app, or a title format that omits
/// it) -- `account_id` stays nullable/unused for that row, same as before
/// this existed, rather than guessing.
pub fn extract_account_id(app_name: &str, thread_title: &str) -> Option<String> {
    if !is_mailbox(app_name, thread_title) {
        return None;
    }
    static EMAIL_RE: OnceLock<Regex> = OnceLock::new();
    let re = EMAIL_RE.get_or_init(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap());
    re.find(thread_title).map(|m| m.as_str().to_lowercase())
}

/// Re-apply the mention rule to what is already stored.
///
/// A relevance rule that only governs new messages leaves the user
/// looking at the old rule's verdicts: after `greets_but_does_not_address`
/// landed, every entry already in the Mentions view was still a
/// mail-merge greeting. Only ever clears flags -- a message that stops
/// qualifying is unflagged, but nothing is newly promoted, because the
/// text alone cannot tell us what `replying_to_me` knew at capture time.
pub fn backfill_mentions(storage: &crate::storage::Storage) {
    let identities = storage.get_self_identities();
    if identities.is_empty() {
        return;
    }
    let flagged = storage.flagged_mentions();
    if flagged.is_empty() {
        return;
    }
    let mut cleared = 0usize;
    for (id, text, app_name, title) in &flagged {
        let lower = text.to_lowercase();
        let has_handle = identities
            .iter()
            .any(|i| lower.contains(&format!("@{}", i.trim().to_lowercase())));
        let stale = if is_mailbox(app_name, title) {
            !has_handle
        } else {
            greets_but_does_not_address(text, &identities)
        };
        if stale {
            storage.clear_message_mention(*id);
            cleared += 1;
        }
    }
    println!("[mentions] recheck: {cleared}/{} cleared as not addressed to the reader", flagged.len());
}

/// Does the reader's name appear because someone is addressing them, or
/// because a form letter opened with "Hi <name>,"?
///
/// `mentions_identity` answers "is the name here", which is the right
/// question in a chat and the wrong one in a mailbox. On 2026-08-27
/// every single entry in the Mentions view was a template greeting --
/// "Hi Kamran Mehra, Your 30 Minute Meeting...", "Kamran, your purchase
/// is confirmed". Nobody in any of those was addressing the reader; a
/// mail-merge was.
///
/// The test is positional, not a keyword list: if *every* occurrence of
/// the name sits immediately after a greeting word, the name is being
/// used to open a letter rather than to get someone's attention. One
/// occurrence anywhere else -- "can you send it to Kamran", "@kamran" --
/// and it counts as a real mention again.
pub fn greets_but_does_not_address(text: &str, identities: &[String]) -> bool {
    const GREETINGS: &[&str] = &["hi", "hello", "hey", "dear", "greetings", "welcome", "hi there"];
    let lower = text.to_lowercase();
    let mut saw_any = false;
    for identity in identities {
        let name = identity.trim().to_lowercase();
        if name.chars().count() < 3 {
            continue;
        }
        // An @handle is never a greeting.
        if lower.contains(&format!("@{name}")) {
            return false;
        }
        let mut from = 0;
        while let Some(pos) = lower[from..].find(&name) {
            let start = from + pos;
            let end = start + name.len();
            let before_ok = start == 0
                || !lower[..start].chars().next_back().is_some_and(|c| c.is_alphanumeric());
            let after_ok =
                end >= lower.len() || !lower[end..].chars().next().is_some_and(|c| c.is_alphanumeric());
            if before_ok && after_ok {
                saw_any = true;
                let preceding = lower[..start]
                    .trim_end_matches(|c: char| c.is_whitespace() || c == ',' || c == ':');
                let opens_a_letter = GREETINGS.iter().any(|g| {
                    preceding.ends_with(g)
                        && preceding[..preceding.len() - g.len()]
                            .chars()
                            .next_back()
                            .is_none_or(|c| !c.is_alphanumeric())
                });
                if !opens_a_letter {
                    return false;
                }
            }
            from = end;
        }
    }
    saw_any
}

/// Is this message aimed at the reader?
///
/// - A one-to-one thread: yes, by construction.
/// - A group or channel: only if it names them (`@handle`, their name) or
///   replies to something they wrote.
/// - The reader's own messages: not "addressed to me", but they matter for
///   completion detection, so callers treat `outgoing` separately.
pub fn addressed_to_me(message: &ParsedMessage, thread_title: &str, identities: &[String]) -> bool {
    if message.direction == "outgoing" {
        return false;
    }
    // Positive evidence first, so nothing below can override it.
    if mentions_identity(&message.text, identities) || message.replying_to_me {
        return true;
    }
    // A message that names its audience has named it. A bug found
    // 2026-09-18: "Hey @Vikram Sir New Project woh server ka login and
    // Password share karna" became a task on the reader's own list. It
    // arrived as a WhatsApp notification, whose banner carries only the
    // sender's name, so the thread was recorded as "Rahul Mehta" and
    // `is_direct_thread` -- title equals sender -- returned `true` on the
    // line below before anything looked at the message at all.
    //
    // The direct-thread shortcut is right in general: in a real 1:1 every
    // incoming message is for the reader. It is wrong the moment the
    // message explicitly hands the job to a named third person, which is
    // also the one case where a misfiled group thread does real damage.
    if mentions_someone_else(&message.text, identities) {
        return false;
    }
    is_direct_thread(thread_title, message.sender.as_deref())
}

/// Broadcast mentions, which include the reader rather than excluding
/// them. `@everyone` is not somebody else.
const BROADCAST_MENTIONS: &[&str] = &["everyone", "channel", "here", "all", "team"];

/// Does this message @mention a specific person who is not the reader?
///
/// Callers must check `mentions_identity` FIRST -- a message naming both
/// the reader and someone else is addressed to the reader, and this
/// function deliberately cannot tell the difference on its own.
pub fn mentions_someone_else(text: &str, identities: &[String]) -> bool {
    let lower_identities: Vec<String> =
        identities.iter().map(|i| i.trim().to_lowercase()).filter(|i| !i.is_empty()).collect();
    for (idx, _) in text.match_indices('@') {
        let rest = text[idx + 1..].trim_start();
        // Up to three words, so "@Vikram Sir New Project" is read as one
        // name rather than stopping at "Arun".
        let mut words: Vec<String> = Vec::new();
        for raw in rest.split_whitespace().take(3) {
            let word: String = raw.chars().filter(|c| c.is_alphanumeric()).collect();
            if word.is_empty() || !word.chars().next().is_some_and(char::is_uppercase) {
                break;
            }
            words.push(word);
        }
        if words.is_empty() {
            continue;
        }
        let name = words.join(" ").to_lowercase();
        if BROADCAST_MENTIONS.contains(&words[0].to_lowercase().as_str()) {
            continue;
        }
        // Any overlap with one of the reader's own labels and this is not
        // somebody else -- "@Sam Patel" against the identity
        // "Sam". `mentions_identity` is the authority on the positive
        // case; this only has to avoid claiming the reader is a stranger.
        let is_reader = lower_identities.iter().any(|id| {
            id.split_whitespace().any(|part| part.len() > 2 && name.split_whitespace().any(|w| w == part))
        });
        if !is_reader {
            return true;
        }
    }
    false
}

/// Is there anything in this window of messages for the reader at all?
///
/// The gate in front of the extractor: a group thread where nobody
/// addressed the reader gets **no model call**, which is both the accuracy
/// fix and a CPU saving (a 60-message thread cost one full inference to
/// produce nothing useful). A direct thread always passes -- the whole
/// conversation is with them.
#[cfg(test)]
pub fn thread_has_anything_for_me(
    messages: &[crate::storage::Message],
    thread_title: &str,
    identities: &[String],
) -> bool {
    thread_has_anything_for_me_in(messages, "", thread_title, None, identities)
}

/// As above, but with the app name and stored group flag so the shared
/// group authority (`resolution::thread_is_group`) decides -- the same
/// decision the per-task gate makes, so the two never diverge.
pub fn thread_has_anything_for_me_in(
    messages: &[crate::storage::Message],
    app_name: &str,
    thread_title: &str,
    stored_group_flag: Option<bool>,
    identities: &[String],
) -> bool {
    if messages.is_empty() {
        return false;
    }
    let senders: Vec<Option<String>> = messages.iter().map(|m| m.sender.clone()).collect();
    let is_group =
        crate::resolution::thread_is_group(stored_group_flag, app_name, thread_title, &senders);
    if !is_group {
        // A real 1:1 is addressed by construction.
        return true;
    }
    // A group: the reader's own message, or an incoming one that names
    // them. With no identities known, only the reader's own messages
    // can qualify -- a channel full of strangers yields nothing until
    // Jelly learns who the reader is.
    messages.iter().any(|m| {
        m.direction == "outgoing" || mentions_identity(&m.text, identities)
    })
}

#[cfg(test)]
mod tests {

    /// A bug found 2026-09-18, in a group chat (an example).
    ///
    /// "Hey @Vikram Sir New Project woh server ka login and Password share
    /// karna" became a task on the READER's list. The message arrived as a
    /// notification, whose banner carries only the sender, so the thread
    /// was recorded as "Rahul Mehta" -- and `is_direct_thread` returned
    /// true on title-equals-sender before anything read the message.
    #[test]
    fn a_job_handed_to_someone_else_is_not_the_readers_even_in_a_direct_thread() {
        let me = vec!["Sam".to_string()];
        let asked_of_vikram = msg(
            "incoming",
            Some("Rahul Mehta"),
            "Hey @Vikram Sir New Project woh server ka login details share karna",
            false,
        );
        assert!(
            !addressed_to_me(&asked_of_vikram, "Rahul Mehta", &me),
            "the message names who it is for, and it is not the reader"
        );
        // The same thread still works normally for anything not handed
        // away -- this must not have turned into a blanket mute.
        assert!(addressed_to_me(
            &msg("incoming", Some("Rahul Mehta"), "can you send the invoice?", false),
            "Rahul Mehta",
            &me
        ));
    }

    /// A message naming BOTH the reader and someone else is still the
    /// reader's. Positive evidence wins.
    #[test]
    fn being_mentioned_alongside_someone_else_still_counts() {
        let me = vec!["Sam".to_string()];
        assert!(addressed_to_me(
            &msg("incoming", Some("Rahul Mehta"), "@Vikram and @Sam please both review this", false),
            "ORBIT DEV PROJECT",
            &me
        ));
        // And a reply to the reader outranks a mention of anyone else.
        assert!(addressed_to_me(
            &msg("incoming", Some("Rahul Mehta"), "@Vikram can you check", true),
            "ORBIT DEV PROJECT",
            &me
        ));
    }

    /// `@everyone` includes the reader -- it is not somebody else.
    #[test]
    fn a_broadcast_mention_is_not_somebody_else() {
        let me = vec!["Sam".to_string()];
        for text in ["@everyone standup in 5", "@channel please read", "@here quick one"] {
            assert!(
                !mentions_someone_else(text, &me),
                "{text:?} addresses the whole room, reader included"
            );
        }
        assert!(mentions_someone_else("@Vikram Sir New Project share the creds", &me));
        assert!(!mentions_someone_else("@Sam share the creds", &me));
        // A multi-word handle is read whole, not truncated at the first word.
        assert!(mentions_someone_else("ping @Vikram Sir New Project about it", &me));
        assert!(!mentions_someone_else("no mentions at all here", &me));
    }

    use super::*;

    fn msg(direction: &str, sender: Option<&str>, text: &str, replying_to_me: bool) -> ParsedMessage {
        ParsedMessage {
            sender: sender.map(str::to_string),
            direction: direction.into(),
            text: text.into(),
            replying_to_me,
            thread: None,
            ts_utc: None,
            reply_to_text: None,
        }
    }

    fn stored(direction: &str, sender: Option<&str>, text: &str) -> crate::storage::Message {
        crate::storage::Message {
            id: 0,
            conversation_id: "c".into(),
            sender: sender.map(str::to_string),
            direction: direction.into(),
            text: text.into(),
            ts_utc: 0,
            source_event_id: None,
            reply_to_text: None,
        }
    }

    #[test]
    fn mentions_match_handles_and_whole_names_only() {
        let me = vec!["kamranmehraa".to_string(), "Kamran".to_string()];
        assert!(mentions_identity("hey @kamranmehraa can you check this", &me));
        assert!(mentions_identity("Kamran, please review", &me));
        assert!(mentions_identity("cc kamran", &me));
        // A longer word that merely contains the name is not a mention.
        assert!(!mentions_identity("#kamrandasjayanti trending", &me));
        assert!(!mentions_identity("nothing to do with anyone", &me));
        assert!(!mentions_identity("Kamran", &[]), "no identity known = no mention");
    }

    #[test]
    fn direct_threads_are_addressed_group_chatter_is_not() {
        let me = vec!["Kamran".to_string()];
        // 1:1 -- addressed by construction.
        assert!(addressed_to_me(&msg("incoming", Some("Rahul (Boss)"), "send the PDF", false), "Rahul (Boss)", &me));
        // Group chatter about someone else's work: NOT for me.
        let group = "ArcHouse | general";
        assert!(!addressed_to_me(&msg("incoming", Some("dinhdat"), "we should deploy the program on mainnet", false), group, &me));
        // Same group, but it names me.
        assert!(addressed_to_me(&msg("incoming", Some("dinhdat"), "@Kamran can you fund the pool?", false), group, &me));
        // Same group, replying to something I wrote.
        assert!(addressed_to_me(&msg("incoming", Some("dinhdat"), "agreed, do that", true), group, &me));
        // My own message is never "addressed to me".
        assert!(!addressed_to_me(&msg("outgoing", Some("You"), "@Kamran note to self", false), group, &me));
    }

    #[test]
    fn a_mailbox_is_recognised_by_app_or_title() {
        assert!(is_mailbox("Google Chrome", "Inbox - sam@example.com - Gmail"));
        assert!(is_mailbox("Google Chrome", "Inbox (649) - sam@example.com - Gmail"));
        assert!(is_mailbox("Mail", "Rahul (Boss)"));
        // Chats are not mailboxes, whatever they are called.
        assert!(!is_mailbox("WhatsApp", "Rahul (Boss)"));
        assert!(!is_mailbox("Discord", "\u{1F4E2}\u{FE0E}announcements"));
        assert!(!is_mailbox("Google Chrome", "Family Group"));
        // Workspace Gmail, named after the organisation.
        assert!(is_mailbox("Google Chrome", "Notes from Tuesday - sam@acme.example - Acme Mail - High memory usage - 1.2 GB - Google Chrome – Sam"));
        assert!(is_mailbox("Google Chrome", "Inbox (13) - sam@acme.example - Acme Mail"));
        assert!(!is_mailbox("Google Chrome", "Mail merge tips - Docs"), "a page about mail is not a mailbox");
        assert!(!is_mailbox("Google Chrome", "Acme Mail"), "no account address, no claim");
    }

    /// Regression, 2026-08-27: every entry in the Mentions view was
    /// a mail-merge greeting.
    #[test]
    fn a_form_letter_greeting_is_not_a_mention() {
        let me = vec!["Kamran Mehra".to_string(), "Kamran".to_string(), "kamranmehraa".to_string()];
        // Examples of form-letter openings.
        for form in [
            "Hi Kamran Mehra, Your 30 Minute Meeting with Richard Jackson at 06:30pm",
            "Hello Kamran Mehra, Your FIRA for the USD 1200.0 received payment",
            "Dear Kamran, your bill has been generated",
            "Hey Kamran, thank you for your recent purchase",
        ] {
            assert!(mentions_identity(form, &me), "the name really is present");
            assert!(greets_but_does_not_address(form, &me), "{form:?} is a letter opening, not a mention");
        }

        // Someone actually addressing them still counts.
        for real in [
            "@kamranmehraa can you review this",
            "can you send the deck to Kamran before friday",
            "Hi Kamran, and could you also ping Kamran about the invoice",
        ] {
            assert!(!greets_but_does_not_address(real, &me), "{real:?} addresses them");
        }

        // No name at all: nothing to judge, so nothing is suppressed.
        assert!(!greets_but_does_not_address("hi there, quick question", &me));
    }

    #[test]
    fn extraction_gate_skips_a_group_that_never_named_me() {
        let me = vec!["Kamran".to_string()];
        let group = "ArcHouse | general";
        // The real shape of the thread that produced eleven false tasks.
        let chatter = vec![
            stored("incoming", Some("smhayyygn"), "ArcPass checkout can now display USDC"),
            stored("incoming", Some("dinhdat"), "you need to build trust first"),
            stored("incoming", Some("Chief Alpha"), "what are you building?"),
        ];
        assert!(!thread_has_anything_for_me(&chatter, group, &me), "nobody named me: no model call");

        let mut named = chatter.clone();
        named.push(stored("incoming", Some("Chief Alpha"), "@Kamran send your arc house username"));
        assert!(thread_has_anything_for_me(&named, group, &me));

        // A one-to-one thread always passes, mention or not.
        let dm = vec![stored("incoming", Some("Arnav Dhawan"), "agree but too heavy")];
        assert!(thread_has_anything_for_me(&dm, "Arnav Dhawan", &me));
        assert!(!thread_has_anything_for_me(&[], "Arnav Dhawan", &me));
    }

    /// Mail triage (v9) stage 6: one general title-based rule works
    /// across every provider tested here -- Gmail,
    /// Outlook web, and the native Apple Mail/Outlook window-title shapes
    /// -- without a parser dedicated to any one of them.
    #[test]
    fn extract_account_id_finds_the_address_in_whatever_title_format_the_app_uses() {
        assert_eq!(
            extract_account_id("Google Chrome", "Inbox - sam@example.com - Gmail"),
            Some("sam@example.com".to_string())
        );
        assert_eq!(
            extract_account_id("Google Chrome", "arnav.dhawan@outlook.com - Outlook"),
            Some("arnav.dhawan@outlook.com".to_string())
        );
        assert_eq!(
            extract_account_id("Mail", "Inbox — arnav@example.org"),
            Some("arnav@example.org".to_string())
        );
        assert_eq!(
            extract_account_id("Microsoft Outlook", "Inbox - arnav@company.com"),
            Some("arnav@company.com".to_string())
        );
        // Case-insensitive dedup key: the same address in different
        // capitalizations must resolve to the same account.
        assert_eq!(
            extract_account_id("Mail", "Inbox — Arnav@Example.org"),
            Some("arnav@example.org".to_string())
        );
    }

    #[test]
    fn extract_account_id_is_none_when_the_title_has_no_address_or_isnt_a_mailbox() {
        // A mailbox conversation whose title happens not to carry an
        // address -- unknown/never seen instead of guessed.
        assert_eq!(extract_account_id("Mail", "Inbox"), None);
        // Not a mailbox at all: gated by `is_mailbox` first, regardless
        // of what the title contains.
        assert_eq!(extract_account_id("WhatsApp", "kamran@example.com"), None);
    }
}

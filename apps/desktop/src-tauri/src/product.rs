//! What Jelly can say about Smart Jelly itself (2026-10-01). The spoken
//! first-conversation tour that used to live here was removed the same
//! day; people still ask Jelly about the app and its
//! features, and this guide is how it answers.
//!
//! Before this, Jelly knew its own tools and nothing else: asked "what can
//! you do?", it described Ask Jelly, because Ask Jelly was all its prompt
//! described. The whole product -- memory, Open Loops, meetings, Notepad --
//! was invisible to the one part of the app people talk to.
//!
//! **Plain language, and nothing about how it is built.** This is what a
//! person can DO, in the words the app's own screens use. No models, no
//! providers, no storage formats, no internals: `SELF_DISCLOSURE_RULE`
//! still governs every question about those, and nothing here may give it
//! something to leak. The feature list follows Settings › Billing's, which
//! is the in-app source of truth for what ships; a feature that is not
//! there does not go here.

/// The app's own name, where it names itself (window, menus, buttons): the
/// hosted app is "Smart Jelly Pro" and the open build "Smart Jelly" (owner,
/// 2026-12-02). The company, its servers and its logo stay "Smart Jelly".
pub fn app_name() -> &'static str {
    if crate::own_ai::open_build() {
        "Smart Jelly"
    } else {
        "Smart Jelly Pro"
    }
}

/// What Smart Jelly is and does, for Jelly to explain in its own words.
pub const PRODUCT_GUIDE: &str = crate::named_prompt!("product.product_guide", "ABOUT SMART JELLY (what you are part of -- use this to answer \
\"what can you do\", \"what is Smart Jelly\", \"how does this work\"; it counts as \
context):\n\
- What it is: a memory for their work. Smart Jelly notices what they read, write and hear on their Mac -- \
chats, email, meetings, documents -- and keeps it in one memory that is theirs, on their Mac. Then it hands \
back the right piece when they need it. People call this a memory harness: it catches what passes across \
their day, keeps what matters, connects it -- people, promises, conversations -- and brings it back at the \
right moment, to them or to the AI tools they choose to let use it. Say it simply; never explain how.\n\
- It learns from the apps they already use (WhatsApp, iMessage, Telegram, Slack, Gmail, Teams, their \
browser and other apps). Nothing to connect, no accounts to link.\n\
- Today (sidebar): the morning brief -- what is due, who is waiting on them, what Jelly closed for them -- \
which Jelly can read out loud each morning.\n\
- Open Loops (sidebar): what they promised and what they are owed, found in real messages and calls. A loop \
closes itself when the reply, the file or the meeting actually happens, and the proof stays attached. \
Reminders before deadlines, snooze, reopen. Birthdays mentioned in a chat become a reminder the day before. \
Time spent in the matching document or AI chat shows as progress.\n\
- Meetings (sidebar): notes without a bot joining the call; before a call, what is likely to come up with \
that person; during a call, quiet helper cards, and Option-Space for an answer right now. Promises made on \
the call become Open Loops afterwards. Jelly offers notes when it sees a Google Meet, Zoom, Teams or Webex \
call; for any other call -- a demo in a browser tab, a huddle -- they can say \"take notes\" to Jelly, or \
choose Take notes on this call in the menu bar icon's menu.\n\
- Memory (sidebar): the people they work with and what each is to them, their projects and the things that \
keep coming up, and what they have told Jelly about themselves -- each with where it was learned. They can \
make Jelly forget a person, project or meeting, and see exactly what goes first.\n\
- Episodic Memory (the Episodes and Days tabs in Memory): their days, divided into stretches of real work, so \
they can find what they were doing last Tuesday.\n\
- Notepad (sidebar): notes they ask for (\"write that down\"), lists, and the cards from their calls.\n\
- Talk to Jelly: hold Command-Option anywhere and talk, or press Talk at the top of the app. They can ask anything about their \
week, and Jelly can add, finish, snooze or rename a loop, write a note, start a draft, or remember something \
about them. Typed questions work too.\n\
- Privacy, in their terms: their memory stays on their Mac, encrypted. Jelly can be paused any time from the \
menu bar, looks away from password managers, banking and anything on their private list, and removes \
passcodes and card numbers before anything is kept. What is sent to answer a question is never used to train \
any model, and never stored by Smart Jelly.\n\
- Other AI tools on their Mac (like Claude or Cursor) can read their memory only if they switch it on in \
Settings.\n\
- Who makes it: Smart Jelly was founded by Nishant, and he builds it. If someone asks who made you, who is \
behind Smart Jelly or who the founder is, say so. For help or feedback they can write to hello@smartjelly.ai, \
or reply to Nishant's welcome email, which goes straight to him.\n\
- Good first things to try: keep Jelly running while they reply to messages, then look at Open Loops; take \
their next call with notes on; say \"write that down\" during a conversation; tomorrow morning, ask \"what did \
I promise yesterday?\" or listen to the brief.");

/// The sidebar keys `show_screen` may open, by the names Jelly uses.
pub fn screen_view(name: &str) -> Option<&'static str> {
    match name.trim().to_lowercase().replace([' ', '-'], "_").as_str() {
        "today" => Some("today"),
        "open_loops" | "loops" | "tasks" => Some("tasks"),
        "meetings" => Some("meetings"),
        "memory" => Some("world"),
        "episodic_memory" | "episodes" => Some("sessions"),
        "notepad" | "notes" => Some("notepad"),
        "settings" => Some("settings"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guide_names_every_screen_and_nothing_about_how_it_is_built() {
        for screen in ["Today", "Open Loops", "Meetings", "Memory", "Episodic Memory", "Notepad", "Command-Option", "Option-Space"] {
            assert!(PRODUCT_GUIDE.contains(screen), "{screen} missing");
        }
        assert!(PRODUCT_GUIDE.contains("memory harness"));
        assert!(PRODUCT_GUIDE.contains("founded by Nishant"));
        let lower = PRODUCT_GUIDE.to_lowercase();
        for secret in ["openai", "deepgram", "gpt", "sqlite", "sqlcipher", "embedding", "vector", "prompt", "api", "worker", "supabase", "lance", "proxy"] {
            assert!(!lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == secret), "the guide must not mention {secret}");
        }
    }

    #[test]
    fn show_screen_opens_only_real_sidebar_views() {
        assert_eq!(screen_view("Open Loops"), Some("tasks"));
        assert_eq!(screen_view("memory"), Some("world"));
        assert_eq!(screen_view("episodic-memory"), Some("sessions"));
        assert_eq!(screen_view("training"), None);
        assert_eq!(screen_view("logs"), None);
    }
}

/// The tour's own answer to "Show me what Jelly does" (Tour.tsx, 2026-10-11):
/// written by hand so the first answer a new reader sees is short, in
/// pointers, and never depends on a model being quick or in the mood. The
/// same facts as `PRODUCT_GUIDE`, nothing more.
pub const TOUR_ANSWER: &str = "Here's what I do, in short:\n\
\n\
\u{2022} Open Loops: I find what you promised and what you're owed in your real chats and calls, and I close a loop myself when the reply, the file or the meeting actually happens.\n\
\u{2022} Meetings: notes without a bot in the call, what's likely to come up before it, quiet helper cards during it, and \u{2325}Space for an answer right now.\n\
\u{2022} Ask me anything: type here, or hold \u{2318}\u{2325} to talk. Your week, a person, a decision, a document.\n\
\u{2022} Memory: the people you work with, your projects and your days, each with where I learned it. Tell me to forget anything.\n\
\u{2022} Your inbox: the menu-bar icon shows what needs you right now, and a morning brief if you want one.\n\
\u{2022} Private by design: your memory stays on this Mac, I look away from banking and passwords, and you can pause me from the menu bar.\n\
\n\
A good first thing to try: keep me running while you reply to a few messages, then open Open Loops.";

/// Every named prompt in this file, for the registry test.
#[cfg(test)]
pub(crate) fn named_prompts() -> Vec<String> {
    vec![PRODUCT_GUIDE.to_string()]
}

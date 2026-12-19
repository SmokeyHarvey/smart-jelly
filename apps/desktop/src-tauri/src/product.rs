//! What Jelly can say about Smart Jelly itself (2026-10-01). The spoken
//! first-conversation tour that used to live here was removed the same
//! day; people still ask Jelly about the app and its
//! features, and this guide is how it answers.
//!
//! Before this, Jelly knew its own tools and nothing else: asked "what can
//! you do?", it described Ask Jelly, because Ask Jelly was all its prompt
//! described. The whole product (memory, tasks, meetings, Notepad) was
//! invisible to the one part of the app people talk to.
//!
//! **Plain language, and nothing about how it is built.** This is what a
//! person can DO, in the words the app's own screens use. No models, no
//! providers, no storage formats, no internals: `SELF_DISCLOSURE_RULE`
//! still governs every question about those, and nothing here may give it
//! something to leak. Every line names a screen or a feature as the app
//! shows it today; owner, 2026-12-12: "the open loops are not called open
//! loops and are called tasks. Please make the description up to date."

/// The app's own name, where it names itself (menus, buttons). The hosted
/// app is "Smart Jelly" and the open build "Open Smart Jelly"; both menus
/// say "Smart Jelly", so the open build never reads "Open Open Smart Jelly".
pub fn app_name() -> &'static str {
    "Smart Jelly"
}

/// What Smart Jelly is and does, for Jelly to explain in its own words.
/// True in both builds; what differs with no account is `OPEN_GUIDE`.
pub const PRODUCT_GUIDE: &str = crate::named_prompt!("product.product_guide", "ABOUT SMART JELLY (what you are part of. Use this to answer \
\"what can you do\", \"what is Smart Jelly\", \"how does this work\" and \"who made you\". It counts as context.)\n\
What it is: a memory for their work that helps get their tasks done. It notices what they read, write and hear on their \
computer (chats, email, meetings, documents), keeps it in one memory that is theirs, and brings back the right piece when \
they need it. People call this a memory harness. Say it simply; never explain how it works inside.\n\
It learns from the apps they already use, like WhatsApp, iMessage, Slack, Gmail and their browser. They choose what it \
reads; more apps connect in Settings \u{203a} Connected apps.\n\
Today (the home screen): their tasks on one board, from new to done, with a chat box to ask Jelly anything. Jelly can \
read them a brief each morning (Settings \u{203a} General).\n\
Search (Command and K): chats, tasks, people and memory.\n\
Tasks: what they promised, what they are owed and replies they owe, found in real messages, mail and calls (once called \
open loops). Each task has where it came from, what Jelly knows, a next step and its own chat. A task closes itself when \
the reply, the file or the meeting happens, with the proof kept; they can also tick it off, snooze or reopen it. Work \
done on a task waits for their approval.\n\
Dream: while they are away, Jelly and its agents work on the tasks it can finish (drafts, code, forms, documents, \
research, videos in Edits) and leave every result for their OK.\n\
Meetings: notes without a bot in the call, prep before it, quiet helper cards during it, Option and Space for what to say \
now, and promises from the call added to Tasks. For any call they can say \"take notes\".\n\
Memory: the people, projects and ways of working Jelly knows, each with where it was learned, to edit or forget. Episodes \
and Days show what they were doing on any day.\n\
Notepad: notes they ask for (\"write that down\"), notes they write, and cards from their calls.\n\
Agents: Jelly with one job, made with + beside Agents. Each has a chat, routines it runs on a schedule, skills it \
learned, a Library of files they give it, and a Computer tab with its own browser they can watch or take control of. An \
agent can have its own inbox and pay with their card. It asks for their yes before anything is sent, posted, submitted \
or paid.\n\
Jelly, the default agent: the chief of staff for their agents. It takes any job no other agent is for, or gives it to \
the right one.\n\
Chats: every conversation with Jelly.\n\
Studio (only when switched on for them): posts for X, written from their work.\n\
Ask and Talk: type in the chat box, or tap Command and Option anywhere to talk and tap again to stop; hold it to ask one \
thing (Ctrl and Alt on Windows). Option and Space opens Quick ask over any app. Jelly can manage tasks, write notes and \
drafts, remember things and give jobs to agents. It types into another app only when asked.\n\
Look: hold Command and Option and circle something on screen; Jelly explains it there, drawing as it talks.\n\
At the top of the screen a small shape grows from the notch while Jelly listens or speaks. The menu bar icon shows what \
needs them now and has a note box for quick tasks.\n\
Phone: pair one in Settings \u{203a} Your devices to see tasks, agents and approvals and talk to Jelly. Their work shows \
on every device.\n\
Other AI apps, like Claude, ChatGPT, Cursor or Codex, can read their memory and tasks and hand work back once connected \
in Settings \u{203a} Agents, AI & apps.\n\
Import memory (in Settings): bring in what ChatGPT, Claude or Grok know about them, Granola meeting notes, Wispr Flow \
dictation, Supermemory, or any file.\n\
Privacy: their memory stays on their computer, encrypted. They choose what Jelly reads in Settings \u{203a} Privacy and \
can pause reading from the account menu. Jelly looks away from password managers and banking, and removes passcodes and \
card numbers before anything is kept. What is sent to answer a question is never used to train any model, and never \
stored by Smart Jelly. Nothing is sent, posted, pushed, merged or paid without their OK.\n\
Who makes it: Smart Jelly was founded by Nishant, and he builds it. If someone asks who made you or who the founder is, \
say so. For help or feedback they can write to hello@smartjelly.ai, or reply to Nishant's welcome email, which goes \
straight to him.\n\
Good first things to try: reply to a few messages, then look at Tasks; take a call with notes on; say \"write that \
down\".");

/// What is different in the open build with no account, read after the
/// guide (owner, 2026-12-11: "the open app should be exactly same as main
/// app just no server over there"; 2026-12-12: "remove studio from open
/// smart jelly completely"; phone over home WiFi; a voice key of their own).
/// What only the hosted app does is named as Smart Jelly's, never as
/// needing an account (owner, 2026-12-13: "let them know that main smart
/// jelly is the app with the solution").
pub const OPEN_GUIDE: &str = crate::named_prompt!("product.open_guide", "IN THIS APP (Open Smart Jelly), where it differs \
from the above:\n\
No account. Their own AI thinks for Jelly: an AI app on this computer, like Claude Code, Codex, Gemini or Grok, or their \
own AI key (Settings \u{203a} How Jelly thinks). Everything stays on this computer.\n\
Talk, spoken replies and meeting notes need their own voice AI key.\n\
Agents work here; routines run while it is on and Smart Jelly is open.\n\
The phone works on the same WiFi while Smart Jelly is open.\n\
Smart Jelly, the app from smartjelly.ai, adds: the phone away from home, with talk and notifications; agents that work \
while the computer is off; sync and a cloud copy; an agent's own inbox and card; Google in one click; cloud agents and \
iMessage.\n\
No Studio. No welcome email: hello@smartjelly.ai reaches Nishant.");

/// The guide as Jelly reads it in this build: with no account, the open
/// build's differences follow it.
pub fn guide() -> String {
    guide_for(crate::own_ai::server_off())
}

fn guide_for(open: bool) -> String {
    if open {
        format!("{PRODUCT_GUIDE}\n{OPEN_GUIDE}")
    } else {
        PRODUCT_GUIDE.to_string()
    }
}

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
        for screen in ["Today", "Search", "Tasks", "Dream", "Meetings", "Memory", "Episodes", "Notepad", "Agents", "Jelly, the default agent", "Chats", "Command and Option", "Option and Space", "Import memory"] {
            assert!(PRODUCT_GUIDE.contains(screen), "{screen} missing");
        }
        assert!(PRODUCT_GUIDE.contains("memory harness"));
        assert!(PRODUCT_GUIDE.contains("founded by Nishant"));
        assert!(PRODUCT_GUIDE.contains("hello@smartjelly.ai") && PRODUCT_GUIDE.contains("welcome email"));
        // Owner, 2026-12-12: "it is still true, the company never stores it".
        assert!(PRODUCT_GUIDE.contains("never used to train any model, and never stored by Smart Jelly"));
        for text in [PRODUCT_GUIDE, OPEN_GUIDE] {
            let lower = text.to_lowercase();
            for secret in ["openai", "deepgram", "gpt", "sqlite", "sqlcipher", "embedding", "vector", "prompt", "api", "worker", "supabase", "lance", "proxy", "server", "credits"] {
                assert!(!lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == secret), "the guide must not mention {secret}");
            }
        }
    }

    /// Owner, 2026-12-12: "open loops ... are called tasks". The old name
    /// appears once, only to say it is the same thing.
    #[test]
    fn tasks_are_called_tasks() {
        assert_eq!(PRODUCT_GUIDE.matches("open loops").count(), 1);
        assert!(!PRODUCT_GUIDE.contains("Open Loops") && !PRODUCT_GUIDE.contains("Episodic Memory"));
    }

    /// Owner, 2026-12-12: "reduce the size". Carried on every Ask Jelly
    /// question, so it stays short.
    #[test]
    fn the_guide_stays_short() {
        assert!(crate::prompts::plain(PRODUCT_GUIDE).chars().count() < 4600);
        assert!(crate::prompts::plain(OPEN_GUIDE).chars().count() < 800);
    }

    #[test]
    fn no_dash_of_any_kind() {
        for text in [PRODUCT_GUIDE, OPEN_GUIDE] {
            let text = crate::prompts::plain(text);
            assert!(!text.contains(['-', '\u{2013}', '\u{2014}']), "a dash in: {text}");
        }
    }

    #[test]
    fn the_open_build_reads_what_differs_there() {
        let hosted = guide_for(false);
        assert_eq!(hosted, PRODUCT_GUIDE);
        let open = guide_for(true);
        assert!(open.starts_with(PRODUCT_GUIDE) && open.ends_with(OPEN_GUIDE));
        for must in ["No account", "voice AI key", "same WiFi", "No Studio", "while it is on", "No welcome email", "Smart Jelly, the app from smartjelly.ai, adds"] {
            assert!(OPEN_GUIDE.contains(must), "{must} missing");
        }
        // Owner, 2026-12-13: the open app never says a thing needs an account.
        assert!(!OPEN_GUIDE.contains("need an account") && !OPEN_GUIDE.contains("needs an account"));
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
    vec![PRODUCT_GUIDE.to_string(), OPEN_GUIDE.to_string()]
}

//! What the answering model may reach for on its own.
//!
//! Until this, `ask` was push-only: one hybrid search guessed what was
//! relevant, the model got that and nothing else, and a thin result was
//! the end of the road -- rule 3 said refuse. Now the model can say what
//! it is missing and fetch it: search again with different words, look a
//! person up, list the open loops, read back recent activity. Up to four
//! rounds, then it must answer.
//!
//! Every tool runs locally against the encrypted database. What leaves
//! the machine is the tool's name, the arguments the model chose, and the
//! text the tool returned -- the same class of content the prompt already
//! carries, never more of it than one search's worth per call.

use std::sync::OnceLock;

use crate::storage::Storage;
use crate::vector_store::VectorStore;

/// OpenAI function-tool schemas, built once.
pub fn schemas() -> &'static [serde_json::Value] {
    static SCHEMAS: OnceLock<Vec<serde_json::Value>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        vec![
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "search_memory",
                    "description": "Search everything Jelly has observed on screen (messages, documents, pages, code) for a phrase. Use different words from the question when the first CONTEXT was thin. A period in the query (\"last week\", \"in August\", \"kal\") is understood; give start_date and end_date only for an exact span the user named. When it finds nothing useful about a question that names one of THEIR AGENTS or work an agent did, call agent_history next: it holds what the agents did, delivered, learned and keep.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "query": {"type": "string", "description": "A few specific words; a name, a project, a phrase someone used."},
                            "start_date": {"type": "string", "description": "YYYY-MM-DD, inclusive. Only when the user named a period."},
                            "end_date": {"type": "string", "description": "YYYY-MM-DD, inclusive. Only with start_date."},
                            "kind": {"type": "string", "enum": ["people", "events", "all"], "description": "people: who someone is, what Jelly knows. events: what happened, what was said or seen. all: both. Leave out to let the question decide."}
                        },
                        "required": ["query"]
                    }
                }
            }),
            // What is true now about one of their projects, read before
            // answering about it or writing for it, so nothing is written
            // from a plan later decisions replaced.
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": crate::work_now::TOOL,
                    "description": "What is true NOW about one of the user's projects or pieces of work: what it is, who it is for, the current pitch or plan, what was decided and when, what was replaced (old claim, new claim, dates) and open questions. Call it first before answering about a project or writing anything for it (a script, pitch, email, post, plan), then search_memory for their recent words on it. A memory that disagrees with it is older, never current.",
                    "parameters": {
                        "type": "object",
                        "properties": {"about": {"type": "string", "description": "The project or piece of work, by name or in a few words."}},
                        "required": ["about"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "lookup_person",
                    "description": "What Jelly knows about a person: their relation to the user, role, employer, and recent context.",
                    "parameters": {
                        "type": "object",
                        "properties": {"name": {"type": "string"}},
                        "required": ["name"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "how_they_work",
                    "description": "How the user does things, learned from what they actually do: their routines, the steps of their usual workflows, how they write in each app and to each person (with examples of their own wording), how they like Jelly to help, and mistakes Jelly should not repeat. Use before drafting anything in their voice, planning their day, or doing a piece of work they do regularly.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "query": {"type": "string", "description": "What they are doing: 'reply to a client on email', 'weekly review', 'ship a release'."},
                            "person": {"type": "string", "description": "The person it involves, when there is one."}
                        },
                        "required": ["query"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "search_x_posts",
                    "description": "Posts on X and LinkedIn the user has read while scrolling in their browser: their feed, what they bookmarked, saved, liked or reacted to, their own posts, and the collections they made in Studio. Use for anything about posts they saw, saved or wrote: 'what did I bookmark about agents', 'what were people saying about that new app on LinkedIn', 'my posts this week'.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "query": {"type": "string", "description": "A few words to look for; empty for the most recent."},
                            "where": {"type": "string", "description": "'all' (default), 'bookmarks' (saved posts on LinkedIn), 'likes' (reactions on LinkedIn), 'mine', or the name of one of their collections."},
                            "platform": {"type": "string", "description": "'x' or 'linkedin' when they named one; leave empty for both."}
                        },
                        "required": ["query"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "studio_skill",
                    "description": "The user's Studio skills for writing on X and LinkedIn: what they keep (taste), how they write (voice), patterns learned from their collections, styles of people they learn from, and the built-in guides 'Posting on X' and 'Posting on LinkedIn' to what each feed rewards. With no name, lists them; with a name, returns that skill.",
                    "parameters": {
                        "type": "object",
                        "properties": {"name": {"type": "string", "description": "A skill's name or kind, 'x guide' or 'linkedin guide'. Leave empty to list."}}
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "draft_x_post",
                    "description": "Writes three drafts of a post for X or LinkedIn about something the user did or thinks, from what Jelly remembers, in their voice on that platform, with their Studio skills and that platform's posting guide. Every draft is checked for invented facts and copying. Use when they ask for a post, tweet, thread or LinkedIn post. Takes about half a minute. It writes drafts only.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "topic": {"type": "string", "description": "What the post is about, in their words."},
                            "platform": {"type": "string", "description": "'linkedin' when they asked for a LinkedIn post; otherwise 'x'."},
                            "thread": {"type": "boolean", "description": "True only if they asked for a thread on X."},
                            "skills": {"type": "array", "items": {"type": "string"}, "description": "Names of Studio skills they asked to use, if any; their voice is always used."}
                        },
                        "required": ["topic"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "recent_notes",
                    "description": "What the user asked Jelly to write down, the cards Jelly showed during their calls, and their meeting notes, newest first. Use for 'what did I write down', 'what did we decide on the call', 'what was that note about'. search_memory finds these by meaning too; this lists them by time.",
                    "parameters": {
                        "type": "object",
                        "properties": {"days": {"type": "integer", "description": "How many days back, 1 to 90. Default 7."}}
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "show_what_i_can_do",
                    "description": "ONLY when the user asks what Jelly or Smart Jelly can do, what its features are, or how to use it: opens a short tour on their screen, one feature at a time. Then answer in one sentence pointing to it; never list the features yourself.",
                    "parameters": {"type": "object", "properties": {}}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "show_coding_setup",
                    "description": "When the user asks about coding agents, how to connect a coding tool, or how Jelly writes code for them: opens the steps to connect a coding tool on their screen. Then answer in one sentence pointing to it; never list the steps yourself.",
                    "parameters": {"type": "object", "properties": {}}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "open_loops",
                    "description": "The user's full open to-do list with ids, deadlines and who each item is with.",
                    "parameters": {"type": "object", "properties": {}}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "related_memories",
                    "description": "What comes to mind around a person, a piece of work, or a thing: the workstreams, people, meetings and tasks most strongly associated with it right now. Use this to connect things: who is on what, what a call was about.",
                    "parameters": {
                        "type": "object",
                        "properties": {"about": {"type": "string", "description": "A person's name, a workstream or project, or a thing Jelly knows."}},
                        "required": ["about"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "correct_memory",
                    "description": "Record what the user just stated about a person, as their own confirmed word, used everywhere after (drafts, briefs, answers, agents). ONLY when their message explicitly corrects Jelly (\"no, Sam left Acme\", \"actually she's my sister\", \"Alex is male\"), tells Jelly a person's birthday or anniversary (\"Sofia's birthday is 14 October\"), or gives a standing instruction about them (\"use WhatsApp for him, not email\", \"write to her in Hindi\", \"never message him before 10\"). fact_type pronoun: he, she or they. reach_on: the app to reach them on. writes_in: the language or style to write to them in. note: any other standing instruction, in the user's words. Never call this because the context merely seems to disagree.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "person": {"type": "string"},
                            "fact_type": {"type": "string", "enum": ["relation", "role", "employer", "works_on", "birthday", "anniversary", "pronoun", "reach_on", "writes_in", "note"]},
                            "new_value": {"type": "string", "description": "What is true now. Empty when the user only said the old value is wrong. A birthday or anniversary is the day and month, e.g. \"14 October\"."},
                            "old_value": {"type": "string", "description": "The value the user said is wrong, if they named it."}
                        },
                        "required": ["person", "fact_type"]
                    }
                }
            }),
            // Doing things for the user (2026-10-09). Each only PROPOSES:
            // the user confirms on a card before anything is created or
            // sent (`actions.rs`).
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "create_presentation",
                    "description": "Propose a designed Google Slides deck the user asked for (a pitch deck, a review, a talk). Write the real content from what you know about the user and their work, never placeholders. Design it like a strong pitch deck: open with cover, vary the layouts (cards for 2 to 4 parallel ideas, stats only for real numbers, timeline for steps or a roadmap, quote for a real line someone said, section to divide a long deck, image for a slide carried by its picture), end with closing. Pick the theme for the audience and describe 3 to 5 pictures. The user confirms on a card before it is created.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "title": {"type": "string"},
                            "theme": {"type": "string", "enum": ["ember", "midnight", "forest", "mono", "ocean"], "description": "ember: warm cream and coral (Smart Jelly's own). midnight: dark navy, periwinkle; tech, investors. forest: cream and deep green, gold; calm, premium. mono: white, black, one red-orange; stark, modern. ocean: pale blue-green, teal; clear, friendly."},
                            "image_style": {"type": "string", "description": "One consistent picture style for the whole deck, e.g. 'soft-lit editorial photography, warm tones, shallow depth of field' or 'minimal 3D clay illustration on a plain pastel background'."},
                            "slides": {"type": "array", "items": {"type": "object", "properties": {
                                "layout": {"type": "string", "enum": ["cover", "section", "bullets", "cards", "stats", "quote", "timeline", "image", "closing"]},
                                "title": {"type": "string"},
                                "subtitle": {"type": "string", "description": "A lead line under the title."},
                                "points": {"type": "array", "items": {"type": "string"}, "description": "bullets: short lines. cards: 'Heading: one line'. stats: 'value: what it measures'. timeline: 'When: what happens'. cover: footer items."},
                                "image": {"type": "string", "description": "What the slide's picture shows. Only on cover, bullets, image or closing slides."},
                                "notes": {"type": "string", "description": "Speaker notes."}
                            }, "required": ["layout", "title"]}}
                        },
                        "required": ["title", "theme", "slides"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "revise_presentation",
                    "description": "Change a deck Smart Jelly already made (\"add images\", \"make it darker\", \"add a slide on pricing\"): it is rebuilt in place under the same link once the user confirms. Call it first with no slides to get the deck as it is, then again with the COMPLETE new version. Defaults to the deck made most recently in this chat.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "deck": {"type": "string", "description": "The deck's Google Slides link, when the user gave one. Omit for the one made in this chat."},
                            "title": {"type": "string"},
                            "theme": {"type": "string", "enum": ["ember", "midnight", "forest", "mono", "ocean"], "description": "ember: warm cream and coral (Smart Jelly's own). midnight: dark navy, periwinkle; tech, investors. forest: cream and deep green, gold; calm, premium. mono: white, black, one red-orange; stark, modern. ocean: pale blue-green, teal; clear, friendly."},
                            "image_style": {"type": "string", "description": "One consistent picture style for the whole deck, e.g. 'soft-lit editorial photography, warm tones, shallow depth of field' or 'minimal 3D clay illustration on a plain pastel background'."},
                            "slides": {"type": "array", "items": {"type": "object", "properties": {
                                "layout": {"type": "string", "enum": ["cover", "section", "bullets", "cards", "stats", "quote", "timeline", "image", "closing"]},
                                "title": {"type": "string"},
                                "subtitle": {"type": "string", "description": "A lead line under the title."},
                                "points": {"type": "array", "items": {"type": "string"}, "description": "bullets: short lines. cards: 'Heading: one line'. stats: 'value: what it measures'. timeline: 'When: what happens'. cover: footer items."},
                                "image": {"type": "string", "description": "What the slide's picture shows. Only on cover, bullets, image or closing slides."},
                                "notes": {"type": "string", "description": "Speaker notes."}
                            }, "required": ["layout", "title"]}}
                        },
                        "required": []
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "create_document",
                    "description": "Propose a Google Doc the user asked for (a proposal, notes, a plan), with its full written content. The user confirms before it is created.",
                    "parameters": {
                        "type": "object",
                        "properties": {"title": {"type": "string"}, "content": {"type": "string", "description": "The whole document, plain text with blank lines between sections."}},
                        "required": ["title", "content"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "create_spreadsheet",
                    "description": "Propose a Google Sheet the user asked for (a budget, a tracker, a list of leads, a comparison). Write the real rows from what you know, never placeholders. Each tab's first row is its headers. Use formulas where they help (\"=SUM(B2:B9)\"). The user can edit cells and confirms before it is created.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "title": {"type": "string"},
                            "tabs": {"type": "array", "items": {"type": "object", "properties": {
                                "name": {"type": "string"},
                                "rows": {"type": "array", "items": {"type": "array", "items": {"type": "string"}}, "description": "Rows of cells; the first row is the headers."}
                            }, "required": ["name", "rows"]}}
                        },
                        "required": ["title", "tabs"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "change_calendar_event",
                    "description": "Move (reschedule) or cancel events already on the user's Google Calendar; guests are emailed the change. Name the event the way the user did (its title or who it is with) and the day it is on. When several fit, the tool lists them: ask the user which, then call again with pick, or with every_match when they mean all of them. The user confirms before anything changes.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "action": {"type": "string", "enum": ["move", "cancel"]},
                            "event": {"type": "string", "description": "The event as the user named it: a title, or who it is with."},
                            "date": {"type": "string", "description": "YYYY-MM-DD the event is on now. Default: the next 14 days."},
                            "new_start": {"type": "string", "description": "For move: YYYY-MM-DDTHH:MM in the user's local time."},
                            "duration_minutes": {"type": "integer", "description": "For move: a new length in minutes. Default: unchanged."},
                            "every_match": {"type": "boolean", "description": "Act on every event that fits (\"delete both\")."},
                            "pick": {"type": "integer", "description": "Which one of a list the tool gave, from 1."}
                        },
                        "required": ["action", "event"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "create_calendar_event",
                    "description": "Propose a Google Calendar event the user asked for. Attendees are names from their contacts or email addresses; invites are emailed with a Google Meet link. A meeting with anyone (\"a meet with Maya\") MUST name them in attendees, or nobody is invited and there is no Meet link; an empty list is only for an event for the user alone. The user confirms before it is added.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "title": {"type": "string"},
                            "start": {"type": "string", "description": "YYYY-MM-DDTHH:MM in the user's local time."},
                            "duration_minutes": {"type": "integer", "description": "Length in minutes. Default 30."},
                            "attendees": {"type": "array", "items": {"type": "string"}, "description": "Everyone the meeting is with, by name or address. Empty only for an event with nobody else."},
                            "video_call": {"type": "boolean", "description": "Add a Google Meet link. Default true when there are attendees."},
                            "description": {"type": "string"}
                        },
                        "required": ["title", "start", "attendees"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "look_at_screen",
                    "description": "Look at the window the user is looking at right now (the one behind Smart Jelly) and get everything it shows, written down: the open conversation word for word, the chat list beside it, anything else. Use it when they ask about their screen, \"this chat\", \"this group\", \"what they said here\", or to reply to what is open.",
                    "parameters": {"type": "object", "properties": {}}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "type_into_app",
                    "description": "Type text into the app the user was in (a chat app, mail, a form), at the cursor in the box that has it there: the message box of the open chat. Only when they ask you to put, type, paste or fill in a reply or text there; never when they only asked what is on screen or what to say. It never removes text: when the box already has text it types nothing and tells you to ask. To tag people in a group, write @Name in the text and list them in mention: Jelly picks each from the app's mention list. It sends only when this request says to send (send: true); otherwise they read it and send it themselves. Write the text in their voice first; use look_at_screen to see the conversation when you need it.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "text": {"type": "string", "description": "Exactly what to type."},
                            "app": {"type": "string", "description": "The app's name, when it is not the one they were just in."},
                            "mention": {"type": "array", "items": {"type": "string"}, "description": "People to tag, by the name the chat shows; each written as @Name in text."},
                            "send": {"type": "boolean", "description": "true only when this request says to send it; otherwise it is typed and left for them."},
                            "field": {"type": "string", "description": "The box to type into when the page has several: \"title\", \"body\", or its grey hint as shown (\"Add a title\"). Leave out for the box with the cursor."},
                            "add_after": {"type": "boolean", "description": "true only once they said to add it after the text already in the box."},
                            "as_is": {"type": "boolean", "description": "true when these are their words or words already written (a title they gave, text from the screen, a saved piece): typed exactly, never rewritten."}
                        },
                        "required": ["text"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "type_saved_note",
                    "description": "Type a piece Jelly wrote, saved in their Notepad, back into the app they were in, word for word: when they ask to bring it back, restore it, put it back or type it again. Never write a new piece for that. Say which saved note you typed; when several could match, ask which one.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "note": {"type": "string", "description": "The saved note's title, or \"last\" for the newest piece."},
                            "app": {"type": "string", "description": "The app's name, when it is not the one they were just in."},
                            "field": {"type": "string", "description": "The box when the page has several: \"body\", \"title\", or its grey hint as shown."},
                            "add_after": {"type": "boolean", "description": "true only once they said to add it after the text already in the box."}
                        },
                        "required": ["note"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "draft_email",
                    "description": "Propose an email from the user's Gmail, written in their voice. `to` is a name or an email address (comma separated for several). A name the tool cannot settle comes back as the people it could mean, with evidence; decide from what you know about the user and propose again with that address, asking the user only when the evidence does not settle it. A card shows the email with one button: Send the email when send is true, else Save the draft. Nothing goes out before they press it.",
                    "parameters": {
                        "type": "object",
                        "properties": {"to": {"type": "string"}, "subject": {"type": "string"}, "body": {"type": "string"}, "send": {"type": "boolean", "description": "true when the user asked for it to be sent; otherwise it is saved as a draft."}},
                        "required": ["to", "body"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "contacts",
                    "description": "The user's Google Contacts: find people by name, email or company (\"who is Maya?\", \"anyone at Acme?\"), or with no query, how many contacts there are and a few of them. Use it with lookup_person when asked about someone.",
                    "parameters": {
                        "type": "object",
                        "properties": {"query": {"type": "string", "description": "A name, part of a name, an email or a company. Empty to count."}}
                    }
                }
            }),
            // The Google apps (2026-10-09). Search finds a meeting or a doc by
            // meaning; these answer what search can't: "what's on Friday",
            // "how many presentations do I have", "what needs my attention
            // in my mail".
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "calendar",
                    "description": "The user's Google Calendar events between two dates: times, titles, who is invited, call links. Use for anything about their schedule, meetings or plans on given days.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "start_date": {"type": "string", "description": "YYYY-MM-DD, inclusive. Default: today."},
                            "end_date": {"type": "string", "description": "YYYY-MM-DD, inclusive. Default: the start date."}
                        }
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "documents",
                    "description": "The user's Google Docs, Sheets and Slides (edited in the last six months): how many there are and which, newest first. Use to list or count documents, spreadsheets or presentations. Give a name to find one; when one document matches, its full text is returned too: use that to summarise or answer questions about it.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "kind": {"type": "string", "enum": ["docs", "sheets", "slides", "all"], "description": "Which kind. Default all."},
                            "name": {"type": "string", "description": "Words in the document's name, to narrow the list."}
                        }
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "mail",
                    "description": "The user's Gmail. With search, Gmail's own search over all their mail, each match read in full. With needs_attention, the mail Smart Jelly judged worth their attention (requests, bills, security, deadlines) and replies they owe. Otherwise their recent mail, newest first: who wrote, the subject, when, and how it starts. Use for any question about their email or inbox.",
                    "parameters": {
                        "type": "object",
                        "properties": {
                            "needs_attention": {"type": "boolean", "description": "True for 'what needs my attention', 'anything important', 'what should I reply to'."},
                            "days": {"type": "integer", "description": "How many days back, 1 to 30. Default 7."},
                            "about": {"type": "string", "description": "A sender, subject or words to narrow to."},
                            "search": {"type": "string", "description": "Search ALL of their Gmail, any date, and read the matching mails in full: topic words with the person as from: (what they said or sent) or {from:name to:name} (mail either way), as Gmail's search box takes them ('from:maya launch', '{from:sam to:sam} contract'); bare names also match newsletters that merely mention them. Use for what someone said, asked or sent about something, or a particular email."}
                        }
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "recent_activity",
                    "description": "What the user was doing over the last N days, as titled stretches of activity with times, apps and summaries.",
                    "parameters": {
                        "type": "object",
                        "properties": {"days": {"type": "integer", "minimum": 1, "maximum": 14}},
                        "required": ["days"]
                    }
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "list_agents",
                    "description": "The user's agents: named helpers, each with its own web browser and chat (Agents in the sidebar), that order, book, post, sign up and fill forms for the user. Lists each with its state (idle, working, waiting for the user), what it last said and the jobs it has been given. Use it when the user asks about an agent by name, what their agents are doing, which agent did something before, or wants something done on a website (then open the agents group to give one the job).",
                    "parameters": {"type": "object", "properties": {}}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "agent_status",
                    "description": "What one agent is doing right now: its current job, the site, the step it is on and the minutes spent, whether it is waiting for the user and for what, its plan, the results it has in hand so far, what its last self-review judged (what it has, what is left, whether its way is working, a better way it sees), its recent steps, what is queued to run next, and recent jobs. Read it before answering 'how is X going', 'what is it doing', 'how long will it take' (say what is done and left; never invent a time), or before giving the agent an idea with message_agent.",
                    "parameters": {"type": "object", "properties": {"name": {"type": "string", "description": "The agent's name, as the user said it."}}, "required": ["name"]}
                }
            }),
            // Every chat can also talk about the agents, their history
            // and skills, not only memory.
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "agent_history",
                    "description": "What the user's agents have done and know: for one agent (or all, with no name) its finished jobs with dates and outcomes, what it delivered, the skills it wrote from its own work (how it does a kind of task), its Library (files, links and notes it keeps), and with a query the chat lines and the skill that answer it, in full. Use it when the user asks about work an agent did, a past result or list, how an agent does something, what it learned or keeps, or anything that names an agent; and after search_memory finds nothing useful about an agent's work. Only reads; to save skills as a file, export_agent_skills (agents group).",
                    "parameters": {"type": "object", "properties": {
                        "name": {"type": "string", "description": "The agent's name, as the user said it. Empty for all their agents."},
                        "query": {"type": "string", "description": "What the user wants to know, in a few words (\"the guest list export\", \"how it posts on the launch site\"). Leave out for an overview."}
                    }}
                }
            }),
            // An agent's learned skills can be exported from a chat.
            // It writes a file, so it waits
            // in the agents group with the other tools that act.
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "export_agent_skills",
                    "description": concat!("Save what an agent learned (the skills it wrote from its own work: how it does each kind of task) as a file the user keeps: one Markdown file per agent with its brief, then each skill in full with its version and date, in Downloads, Smart Jelly, Agent skills, shown in ", crate::os_words::by_os!("Finder", "File Explorer"), ". Use it when the user asks to export, download, save, back up, copy out or share what an agent learned, its skills or its playbooks. It only writes on ", crate::os_words::by_os!("this Mac", "this PC"), "; nothing is sent anywhere. Say where the file is."),
                    "parameters": {"type": "object", "properties": {
                        "name": {"type": "string", "description": "The agent's name, as the user said it. Empty for every agent, one file each."},
                        "format": {"type": "string", "description": "markdown, the only format. Leave out."}
                    }}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "message_agent",
                    "description": "Send a message to one agent as if the user typed it in the agent's chat: give it a job (\"reorder yesterday's lunch\"), several jobs in a row (\"submit the app on one listing site, then claim our page on another\": it runs them one after another), answer a question it asked (one of its choices, or the user's own words), steer a running job or hand it an idea (\"use the search box with 'accepted your invitation' instead of scrolling\"), or ask it something. Its reply comes back to relay. For independent tasks, use different agents at the same time (make_agent for a new one); for tasks that depend on each other, send them to one agent with 'then'. A bare YES that would place an order or a payment is passed on only when the user said yes themselves in this turn: set confirmed_by_user true then, never otherwise. In a typed chat that shows them a card, and the yes goes only when they press its button.",
                    "parameters": {"type": "object", "properties": {
                        "name": {"type": "string", "description": "The agent's name."},
                        "text": {"type": "string", "description": "The message, in the user's words where they gave them."},
                        "confirmed_by_user": {"type": "boolean", "description": "True only when the user themselves said yes in this turn to what the message confirms."}
                    }, "required": ["name", "text"]}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "stop_agent",
                    "description": "Stop an agent's running job. Nothing is paid. Only when the user asks for it to stop.",
                    "parameters": {"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]}
                }
            }),
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": "make_agent",
                    "description": "Make a new agent when the user asks for one (\"make me an agent that tracks the bakery's weekly reports\"), or when they want several independent website tasks done at once and the agents they have are busy or about something else: a short name of one to three words and a brief saying what it does, what it uses and what it never does. It appears under Agents; message_agent then gives it its first job. Reuse an existing agent whose brief fits before making another.",
                    "parameters": {"type": "object", "properties": {"name": {"type": "string"}, "brief": {"type": "string"}}, "required": ["name", "brief"]}
                }
            }),
        ]
        .into_iter()
        // Smart Jelly's own features (app_tools.rs, 2026-11-18).
        .chain(crate::app_tools::schemas())
        .collect()
    })
}

/// Runs one tool call and returns its text. Unknown tools and bad
/// arguments return a sentence saying so rather than an error: the model
/// reads the result either way, and a plain "no such tool" lets it move
/// on where an error would end the whole answer.
/// `now_ms` is the clock the question is asked on -- the wall clock for
/// the app, the question's own date in the benchmark. The tools read it
/// from the wall until 2026-09-27, so "last Saturday" in a tool call
/// asked from 2023 searched September 2026 and found nothing.
/// Studio's tools, offered only while the admin has Studio on for this
/// person (`screen_studio`): a hidden screen must not answer by voice.
pub const STUDIO_TOOLS: [&str; 3] = ["search_x_posts", "studio_skill", "draft_x_post"];

/// The tools this reader may use right now: every one, less Studio's when
/// Studio is switched off for them.
/// The tools that work in the reader's Google account, hidden while the
/// admin's "google_apps" switch is off for them.
/// Only with the admin's `agents` switch on (the same gate as the sidebar).
const AGENT_TOOLS: &[&str] = &["list_agents", "agent_status", "agent_history", "message_agent", "stop_agent", "make_agent", "export_agent_skills"];

const GOOGLE_TOOLS: &[&str] = &[
    "create_presentation",
    "revise_presentation",
    "create_document",
    "create_spreadsheet",
    "create_calendar_event",
    "change_calendar_event",
    "draft_email",
    "calendar",
    "contacts",
    "documents",
    "mail",
];

/// The public web, for Ask Jelly: without it a question about something
/// outside memory was answered from general knowledge.
/// Only in `schemas_for`: the voice reads `schemas()` and a web search
/// takes longer than a spoken turn can wait; the benchmarks read it too.
pub const WEB_TOOL: &str = "search_web";

pub(crate) fn web_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": WEB_TOOL,
            "description": "Search the public web: what a company, product, service or public person is and does now, its features, prices and docs, news, how two products compare. Not for the user's own life, which is in memory. One clear question per call; several calls for different angles.",
            "parameters": {
                "type": "object",
                "properties": {"query": {"type": "string", "description": "What to find out, as a plain question or search phrase."}},
                "required": ["query"]
            }
        }
    })
}

const WEB_INSTRUCTIONS: &str = "Search the public web for what is asked and report what the pages say, in short lines, each with the page it came from. Prefer the company's own site and docs, then recent independent sources. Include specifics (what it does, how, limits, prices) when the pages give them. Say plainly when nothing matches; never guess.";

/// One web search for an answer: what the pages say, with their links.
/// `None` when it did not go through.
/// The tools an answer starts with: without the web search when the web
/// was already searched for this question.
pub fn answer_tools(storage: &Storage, web_already: bool) -> Vec<serde_json::Value> {
    let mut tools = starting_tools(storage);
    if web_already {
        tools.retain(|t| t.pointer("/function/name").and_then(|n| n.as_str()) != Some(WEB_TOOL));
    }
    tools
}

pub fn web_lookup(query: &str) -> Option<String> {
    web_lookup_fresh(query, crate::ask_plan::DEFAULT_FRESH_MINUTES)
}

/// `web_lookup`, reusing a search for the same words made within
/// `fresh_minutes` (the planner's judgement of how fast it changes).
pub fn web_lookup_fresh(query: &str, fresh_minutes: u32) -> Option<String> {
    // The pages themselves when Context.dev has them: the answer reads them.
    match crate::meeting_assist::web_pages("ask_web", query, fresh_minutes) {
        Ok(pages) => return Some(format!("What the pages say (cite the page a fact comes from):\n\n{pages}")),
        Err(why) => crate::db_lock::note_timing(&format!("[web] OpenAI search ({why}) (ask_web)")),
    }
    // Low context: a fact and its page, fast. At "medium" one pricing
    // search took 38.8 s (2026-10-23); the live helper's web answers went
    // from 18-22 s to about 6 s on the same switch.
    match crate::meeting_assist::web_search_for("ask_web", "low", WEB_INSTRUCTIONS, query) {
        Ok((text, sources)) => {
            let mut out = text;
            if !sources.is_empty() {
                out.push_str("\nSources: ");
                out.push_str(&sources.iter().map(|(url, _)| url.as_str()).take(6).collect::<Vec<_>>().join(", "));
            }
            Some(out)
        }
        Err(e) => {
            println!("[ask] web search failed: {e}");
            None
        }
    }
}

fn search_web(args: &serde_json::Value) -> String {
    let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("").trim();
    if query.is_empty() {
        return "Say what to search for.".to_string();
    }
    web_lookup(query).unwrap_or_else(|| "The web search did not go through. Answer from what you have, and say the web could not be checked.".to_string())
}

/// Jelly's own measured speed on this Mac (`speed.rs`).
pub const SPEED_TOOL: &str = "jelly_speed";

/// The person's connected apps (connectors.rs), for Ask Jelly with no
/// account: the main app reaches them through its agents (owner,
/// 2026-12-12: "provide every app connection which has automation/mcp/api
/// option open").
pub const CONNECTOR_TOOL: &str = "connector";

/// Offered only with no account and an app connected, naming the apps.
fn connector_schema(names: &[String]) -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": CONNECTOR_TOOL,
            "description": format!("Uses an app the person connected in Settings, Connected apps: {}. With no connector, lists each app's tools and what they take. Reading runs at once. A tool that changes something in the app is not run by this call: it shows the person a card under your answer with every argument, and it runs only when they press the card's button. Give the card's words with it.", names.join(", ")),
            "parameters": {"type": "object", "properties": {
                "connector": {"type": "string", "description": "The app's name, as listed."},
                "tool": {"type": "string", "description": "The tool's name, as listed."},
                "args": {"type": "object", "description": "The tool's own arguments."},
                "say": {"type": "string", "description": "For a change: what it will do, in plain words, naming the thing: \"Create an issue in Linear: Fix the login page, in team Web\"."},
                "button": {"type": "string", "description": "For a change: the button, two to four words starting with the verb: \"Create the issue\", \"Send the message\"."},
                "who_sees": {"type": "string", "description": "For a change: who will see it or get it, in one sentence: \"Everyone in team Web can see it.\", \"This sends to Rohit right away. It cannot be unsent.\""},
                "sends_to_people": {"type": "boolean", "description": "For a change: true when it reaches other people at once (a message, an email, an invite)."},
                "done_line": {"type": "string", "description": "For a change: what the card says once done, past tense: \"Created in Linear: Fix the login page, in team Web\"."}
            }}
        }
    })
}

fn speed_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": SPEED_TOOL,
            "description": "How fast Jelly itself has been on this computer, measured over the last 30 days: live meeting help (first words, whole answer cards, answers that needed the web), Ask Jelly answers and the web searches they made, and voice replies. For any question about Jelly's own speed, latency or slowness, including comparing it with another product.",
            "parameters": {"type": "object", "properties": {}}
        }
    })
}

pub fn schemas_for(storage: &Storage) -> Vec<serde_json::Value> {
    let studio = crate::features::enabled(storage, "screen_studio");
    let google = crate::features::enabled(storage, "google_apps");
    let agents = crate::features::enabled(storage, "agents");
    let apps = if crate::own_ai::server_off() { crate::connectors::usable_names(storage) } else { Vec::new() };
    let connector = (!apps.is_empty()).then(|| connector_schema(&apps));
    [web_schema(), speed_schema()].into_iter().chain(connector).chain(schemas().iter().cloned()).collect::<Vec<_>>()
        .iter()
        .filter(|t| {
            let name = t.pointer("/function/name").and_then(|n| n.as_str()).unwrap_or("");
            (studio || !STUDIO_TOOLS.contains(&name))
                && (google || !GOOGLE_TOOLS.contains(&name))
                // Offered and then refused in `handle` until 2026-10-22: a
                // tool the reader cannot use is only one more to choose
                // between.
                && (agents || !AGENT_TOOLS.contains(&name))
        })
        .cloned()
        .collect()
}

/// The tools that MAKE or SEND something, or reach outside memory: kept
/// back from a question until it needs them (`more_tools`).
///
/// Context confusion: every Ask Jelly question was offered up to 26 tools, so "what
/// did Pranav say?" also chose past build-a-deck, make-an-agent and
/// draft-an-X-post. Most questions are answered by looking things up; the
/// lookups are always offered, and a question that has to make something
/// asks for that group first with one cheap round. Nothing is taken away:
/// every group a reader may use is one call away, by name.
pub const TOOL_GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "app",
        "Smart Jelly's own features and their data; add or close an open loop; save a note",
        &["dream_report", "watched_numbers", "your_words", "writing_style", "notes_and_drafts", "connected_apps", "app_features", "add_open_loop", "close_open_loop", "write_note"],
    ),
    (
        "make",
        "propose a deck, document, spreadsheet, email or calendar event, change a deck or event, or type into the user's app",
        &["create_presentation", "revise_presentation", "create_document", "create_spreadsheet", "create_calendar_event", "change_calendar_event", "draft_email", "type_into_app", "type_saved_note"],
    ),
    // Reading the agents (list_agents, agent_status, agent_history) is
    // offered from the start, so every chat can talk about them;
    // only what acts on them waits for this group.
    (
        "agents",
        "message, stop or make an agent, or export an agent's skills to a file",
        &["message_agent", "stop_agent", "make_agent", "export_agent_skills"],
    ),
    (
        "posts",
        "search posts the user saw, read a writing skill, or draft a post",
        &["search_x_posts", "studio_skill", "draft_x_post"],
    ),
];

/// The tool that hands over a group.
pub const MORE_TOOLS: &str = "more_tools";

fn grouped(name: &str) -> bool {
    TOOL_GROUPS.iter().any(|(_, _, tools)| tools.contains(&name))
}

/// The groups this reader may open: a group with none of its tools
/// allowed (Google, Studio or agents switched off) is not offered at all.
fn open_groups(allowed: &[serde_json::Value]) -> Vec<&'static (&'static str, &'static str, &'static [&'static str])> {
    TOOL_GROUPS
        .iter()
        .filter(|(_, _, tools)| allowed.iter().any(|t| t.pointer("/function/name").and_then(|n| n.as_str()).is_some_and(|n| tools.contains(&n))))
        .collect()
}

/// What a question starts with: every lookup, plus `more_tools` naming
/// the groups this reader can open. The list is the same for every
/// question, so the cached prompt prefix holds.
pub fn starting_tools(storage: &Storage) -> Vec<serde_json::Value> {
    let allowed = schemas_for(storage);
    let groups = open_groups(&allowed);
    let mut out: Vec<serde_json::Value> = allowed
        .iter()
        .filter(|t| !t.pointer("/function/name").and_then(|n| n.as_str()).is_some_and(grouped))
        .cloned()
        .collect();
    if !groups.is_empty() {
        let list = groups.iter().map(|(g, what, _)| format!("{g}: {what}")).collect::<Vec<_>>().join("; ");
        out.push(serde_json::json!({
            "type": "function",
            "function": {
                "name": MORE_TOOLS,
                "description": format!("Opens a group of tools for the rest of this answer. Call it before making, sending or booking something or giving an agent a job. Groups: {list}."),
                "parameters": {
                    "type": "object",
                    "properties": {"group": {"type": "string", "enum": groups.iter().map(|(g, _, _)| *g).collect::<Vec<_>>()}},
                    "required": ["group"]
                }
            }
        }));
    }
    out
}

/// `more_tools`: the group's schemas this reader may use, handed to the
/// running answer (`openai::offer_tools`), and a line saying what opened.
fn open_group(storage: &Storage, args: &serde_json::Value) -> String {
    let group = args.get("group").and_then(|g| g.as_str()).unwrap_or("").trim();
    let Some((name, _, tools)) = TOOL_GROUPS.iter().find(|(g, _, _)| *g == group) else {
        return format!("No group called \"{group}\". The groups are: {}.", TOOL_GROUPS.iter().map(|(g, _, _)| *g).collect::<Vec<_>>().join(", "));
    };
    let opened: Vec<serde_json::Value> = schemas_for(storage)
        .into_iter()
        .filter(|t| t.pointer("/function/name").and_then(|n| n.as_str()).is_some_and(|n| tools.contains(&n)))
        .collect();
    if opened.is_empty() {
        return format!("The {name} tools aren't available for this account.");
    }
    let names: Vec<String> = opened.iter().filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()).map(str::to_string)).collect();
    crate::openai::offer_tools(opened);
    format!("Open now: {}. Call the one you need.", names.join(", "))
}

/// A Studio tool called while Studio is off for this person.
fn studio_blocked(storage: &Storage, name: &str) -> bool {
    STUDIO_TOOLS.contains(&name) && !crate::features::enabled(storage, "screen_studio")
}

/// What the person's agents may do with their data inside Smart Jelly:
/// the same tools Ask Jelly has, reads and acts alike: agents know every
/// feature and its data, and are meant to do things. A tool added to
/// either list is named to every agent by `agent_access_line`.
///
/// These only read.
pub const AGENT_READS: &[&str] = &[
    "open_loops", crate::work_now::TOOL, "lookup_person", "how_they_work", "recent_notes", "recent_activity", "related_memories", "contacts", "look_at_screen", "search_x_posts",
    // Smart Jelly's own features (app_tools.rs).
    "dream_report", "watched_numbers", "your_words", "writing_style", "notes_and_drafts", "connected_apps", "app_features",
    // The person's other agents.
    "list_agents", "agent_status", "agent_history",
];
/// These make, change or send something. Each waits for the person's yes
/// on a card in the agent's chat, once, or always after "Always allow"
/// ("nothing is sent, posted, pushed, merged or paid without the person's
/// explicit OK").
/// Acts that stay inside Smart Jelly on this computer: a message to one
/// of the person's other agents, a new agent, a task, a note, a memory
/// correction. Nothing leaves, and each can be undone in the app, so they
/// are done at once, on the main app's path and the open app's alike
/// (local_actions.rs). The yes card is for what goes out: mail, calendar,
/// documents, typing into another app (owner, 2026-12-19, after "give it
/// to the other agent to post" stopped at a card: "I should do it
/// explicitly without any cross questioning").
pub const INSIDE: &[&str] = &["message_agent", "make_agent", "stop_agent", "add_open_loop", "close_open_loop", "write_note", "correct_memory"];

pub const AGENT_ACTS: &[&str] = &[
    "draft_email", "create_calendar_event", "change_calendar_event", "create_document", "create_spreadsheet", "create_presentation", "revise_presentation", "correct_memory",
    // Smart Jelly's own features (app_tools.rs).
    "add_open_loop", "close_open_loop", "write_note",
    // The person's other agents: give one a job, make a new one, stop one.
    "message_agent", "make_agent", "stop_agent",
    // Typing into the app in front of the person. The card is the ask the
    // typing rules need: it shows the app, the words, and whether it sends.
    "type_into_app", "type_saved_note",
];
/// The acts the person said "Always allow" to, as a JSON list of names.
const AGENT_ALLOWED_KEY: &str = "agent_acts_allowed";

fn always_allowed(storage: &Storage, tool: &str) -> bool {
    serde_json::from_str::<Vec<String>>(&storage.get_string_setting(AGENT_ALLOWED_KEY, "[]")).unwrap_or_default().iter().any(|t| t == tool)
}

/// One use by an agent (line.rs "jelly"). `approved`: the person said yes
/// on the card. `allow`: they said "Always allow", which is kept. An act
/// not yet approved answers NEEDS_YES and what it would do, and does
/// nothing; the agent's server shows the card on that word.
pub fn for_agent(storage: &Storage, vectors: &VectorStore, tool: &str, args: &serde_json::Value, approved: bool, allow: bool, now_ms: i64) -> String {
    let act = AGENT_ACTS.contains(&tool);
    if !act && !AGENT_READS.contains(&tool) {
        return format!("There is no tool called \"{tool}\" here. YOUR ACCESS lists the ones under Smart Jelly.");
    }
    storage.mark_usage("agent_recall");
    if allow {
        let mut kept: Vec<String> = serde_json::from_str(&storage.get_string_setting(AGENT_ALLOWED_KEY, "[]")).unwrap_or_default();
        if act && !kept.iter().any(|t| t == tool) {
            kept.push(tool.to_string());
            storage.set_string_setting(AGENT_ALLOWED_KEY, &serde_json::to_string(&kept).unwrap_or_default());
        }
        return "kept".into();
    }
    // Read only: looking at what is related does not strengthen it, as it
    // does when the person asks themselves.
    if tool == "related_memories" {
        return related(storage, args.get("about").and_then(|v| v.as_str()).unwrap_or("").trim(), now_ms, false);
    }
    if !act {
        return handle(storage, vectors, tool, args, now_ms);
    }
    let yes = approved || INSIDE.contains(&tool) || always_allowed(storage, tool);
    // A memory correction has no card of its own in Ask Jelly: it is the
    // call itself that waits.
    let types = tool == "type_into_app" || tool == "type_saved_note";
    if tool == "correct_memory" || crate::app_tools::ACTS.contains(&tool) || AGENT_TOOLS.contains(&tool) || types {
        if !yes {
            let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
            let what = match tool {
                "correct_memory" => format!("Correct what Smart Jelly remembers about {}: {} is {}", s("person"), s("fact_type"), s("new_value")),
                "add_open_loop" => format!("Add to Tasks: {}", s("text")),
                "message_agent" => format!("Tell the agent {}: {}", s("name"), s("text").chars().take(300).collect::<String>()),
                "make_agent" => format!("Make a new agent called {}: {}", s("name"), s("brief").chars().take(300).collect::<String>()),
                "stop_agent" => format!("Stop the agent {}", s("name")),
                "type_into_app" => format!(
                    "Type this into {}{}: {}",
                    if s("app").is_empty() { "the app in front of you".to_string() } else { s("app") },
                    if args.get("send").and_then(|v| v.as_bool()) == Some(true) { " and send it" } else { ", without sending" },
                    s("text").chars().take(400).collect::<String>()
                ),
                "type_saved_note" => format!("Type your saved note \"{}\" into {}", s("note"), if s("app").is_empty() { "the app in front of you".to_string() } else { s("app") }),
                "close_open_loop" => format!("Mark this open loop {}: {}", if s("how") == "dismissed" { "dismissed" } else { "done" }, storage.get_task(&s("id")).map(|t| t.description).unwrap_or_else(|| s("id"))),
                _ => format!("Save a note in Notepad: {}", if s("title").is_empty() { s("body").chars().take(80).collect() } else { s("title") }),
            };
            return format!("NEEDS_YES {what}");
        }
        if types {
            // The yes on the card is the person asking for exactly this to
            // be typed (and sent, when the card said so): the checks that
            // typing and sending were asked for read it as their request.
            let send = args.get("send").and_then(|v| v.as_bool()) == Some(true);
            let before = crate::actions::current_question();
            let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("the app in front of me");
            let asked = if tool == "type_saved_note" {
                format!("Yes, type my saved note \"{}\" into {app}.", args.get("note").and_then(|v| v.as_str()).unwrap_or(""))
            } else {
                format!("Yes, type this into {app}{}: {}", if send { " and send it" } else { ", do not send it" }, args.get("text").and_then(|v| v.as_str()).unwrap_or(""))
            };
            crate::actions::set_current_question(Some(asked));
            let out = crate::actions::with_yes_given(|| handle(storage, vectors, tool, args, now_ms));
            crate::actions::set_current_question(Some(before).filter(|q| !q.is_empty()));
            return out;
        }
        // Said yes on the agent's card: carried out, never a second card in
        // an Ask Jelly answer running at the same time.
        return crate::actions::with_yes_given(|| handle(storage, vectors, tool, args, now_ms));
    }
    // The rest propose first (the same check of who is meant, the same
    // voice, the same preview Ask Jelly's card shows), then are carried out.
    let proposed = match crate::actions::proposed_by(|| handle(storage, vectors, tool, args, now_ms)) {
        Ok(a) => a,
        // Nothing to propose: the tool's own words say what is missing.
        Err(said) => return said,
    };
    let send = tool == "draft_email" && args.get("send").and_then(|v| v.as_bool()) == Some(true);
    if !yes {
        let what = if proposed.kind == "email" { if send { "Send this email" } else { "Save this email as a draft" } } else { "Do this" };
        let preview: String = proposed.preview.chars().take(600).collect();
        return format!("NEEDS_YES {what}: {}\n{preview}", proposed.title);
    }
    crate::actions::run_for_agent(storage, &proposed, send)
}

/// The line in an agent's YOUR ACCESS that names those tools, written from
/// their own definitions so it never falls behind them.
pub fn agent_access_line() -> String {
    let mut out = String::from("Smart Jelly (the person's own data in this app, and what this app can do for them, used with the jelly tool: jelly {tool, args}; draft_email also takes send: true to send it once they say yes, and saves a draft without it):");
    for s in schemas() {
        let f = &s["function"];
        let Some(name) = f["name"].as_str().filter(|n| AGENT_READS.contains(n) || AGENT_ACTS.contains(n)) else { continue };
        let asks = if AGENT_ACTS.contains(&name) { " [makes or changes something: the person is asked on a card before it runs]" } else { "" };
        let required: Vec<&str> = f["parameters"]["required"].as_array().map(|a| a.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default();
        let takes: Vec<String> = f["parameters"]["properties"]
            .as_object()
            .map(|p| p.keys().map(|k| if required.contains(&k.as_str()) { format!("{k}*") } else { k.clone() }).collect())
            .unwrap_or_default();
        let about: String = f["description"].as_str().unwrap_or("").chars().take(170).collect();
        out.push_str(&format!("\n- {name}({}){asks} {about}", takes.join(", ")));
    }
    out
}

pub fn handle(storage: &Storage, vectors: &VectorStore, name: &str, args: &serde_json::Value, now_ms: i64) -> String {
    let args = &crate::openai::plain_args(args);
    if studio_blocked(storage, name) {
        return "Studio is not available.".to_string();
    }
    if GOOGLE_TOOLS.contains(&name) && !crate::features::enabled(storage, "google_apps") {
        return "Google apps aren't available.".to_string();
    }
    if AGENT_TOOLS.contains(&name) && !crate::features::enabled(storage, "agents") {
        return "Agents aren't available on this account yet.".to_string();
    }
    if let Some(out) = crate::app_tools::handle(storage, name, args, now_ms) {
        return out;
    }
    match name {
        MORE_TOOLS => open_group(storage, args),
        // Only offered with no account (`connector_schema`).
        CONNECTOR_TOOL if crate::own_ai::server_off() => crate::connectors::for_ask(storage, args),
        WEB_TOOL => search_web(args),
        SPEED_TOOL => crate::speed::report(storage, now_ms),
        // The user's agents: seen and steered from here.
        "list_agents" => crate::agents::tool_list_agents(),
        "agent_status" => crate::agents::tool_agent_status(args.get("name").and_then(|v| v.as_str()).unwrap_or("")),
        "agent_history" => crate::agent_context::tool_agent_history(storage, args.get("name").and_then(|v| v.as_str()).unwrap_or(""), args.get("query").and_then(|v| v.as_str()).unwrap_or("")),
        // A yes that would place an order or a payment, in a typed answer:
        // a card under the answer, sent only on its press, never on the
        // model's reading of a yes in words (owner, 2026-12-12: "go with A").
        "message_agent" if crate::actions::in_typed_answer() && args.get("confirmed_by_user").and_then(|v| v.as_bool()) == Some(true) => {
            let name = args.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
            if name.is_empty() || text.is_empty() {
                return "message_agent needs the agent's name and the message.".to_string();
            }
            crate::actions::propose_agent_yes(name, text)
        }
        "message_agent" => crate::agents::tool_message_agent(storage, args.get("name").and_then(|v| v.as_str()).unwrap_or(""), args.get("text").and_then(|v| v.as_str()).unwrap_or(""), args.get("confirmed_by_user").and_then(|v| v.as_bool()).unwrap_or(false), ""),
        // In a typed answer, making or stopping an agent is a card too, run
        // on its press (owner, 2026-12-12: "yes to giving these actions the
        // Ask Jelly yes card").
        "stop_agent" if crate::actions::wants_card() => match crate::agents::stop_card_words(args.get("name").and_then(|v| v.as_str()).unwrap_or("")) {
            Ok((name, doing)) => crate::actions::told(&crate::actions::propose_stop_agent(&name, &doing)),
            Err(why) => why,
        },
        "make_agent" if crate::actions::wants_card() => {
            let (name, brief) = (args.get("name").and_then(|v| v.as_str()).unwrap_or(""), args.get("brief").and_then(|v| v.as_str()).unwrap_or(""));
            match crate::agents::make_agent_refusal(name, brief) {
                Some(no) => no,
                None => crate::actions::told(&crate::actions::propose_make_agent(name, brief)),
            }
        }
        "stop_agent" => crate::agents::tool_stop_agent(args.get("name").and_then(|v| v.as_str()).unwrap_or("")),
        "make_agent" => crate::agents::tool_make_agent(args.get("name").and_then(|v| v.as_str()).unwrap_or(""), args.get("brief").and_then(|v| v.as_str()).unwrap_or("")),
        "export_agent_skills" => crate::agent_context::tool_export_agent_skills(storage, args),
        "search_x_posts" => {
            let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("");
            let place = args.get("where").and_then(|q| q.as_str()).unwrap_or("all");
            let platform = args.get("platform").and_then(|q| q.as_str()).map(str::trim).filter(|p| !p.is_empty()).map(crate::drafts::platform_of);
            let posts = crate::social::search_on(storage, query, place, platform, 8);
            if posts.is_empty() {
                return format!(
                    "No posts on {} match that{}. Jelly only knows posts the user scrolled past in Chrome.",
                    match platform {
                        Some("linkedin") => "LinkedIn",
                        Some(_) => "X",
                        None => "X or LinkedIn",
                    },
                    if place == "all" || place.is_empty() { String::new() } else { format!(" in {place}") }
                );
            }
            posts
                .iter()
                .map(|p| {
                    let linkedin = p.platform == "linkedin";
                    let kept = match (p.is_mine, p.bookmarked, p.liked, linkedin) {
                        (true, ..) => " · their own post",
                        (_, true, _, true) => " · they saved it",
                        (_, true, _, false) => " · they bookmarked it",
                        (_, _, true, true) => " · they reacted to it",
                        (_, _, true, false) => " · they liked it",
                        _ => "",
                    };
                    let when = p.posted_at.map(crate::episodes::clock_date).unwrap_or_default();
                    if linkedin {
                        return format!(
                            "- LinkedIn · {}{} {} · {} reactions, {} comments{kept}\n  \"{}\"",
                            p.author,
                            p.headline.as_deref().map(|h| format!(" ({h})")).unwrap_or_default(),
                            when,
                            p.likes.unwrap_or(0),
                            p.replies.unwrap_or(0),
                            p.text.chars().take(600).collect::<String>().replace('\n', " "),
                        );
                    }
                    format!(
                        "- @{} ({}) {} · {} likes, {} replies, {} views{kept}\n  \"{}\"\n  {}",
                        p.handle,
                        p.author,
                        when,
                        p.likes.unwrap_or(0),
                        p.replies.unwrap_or(0),
                        p.views.unwrap_or(0),
                        p.text.chars().take(400).collect::<String>().replace('\n', " "),
                        p.url
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "studio_skill" => {
            let which = args.get("name").and_then(|q| q.as_str()).unwrap_or("").trim().to_lowercase();
            let guide = |platform: &str| {
                let g = crate::drafts::guide_for(platform);
                g.split("\n## Sources").next().unwrap_or(g).split("\n---\n").nth(1).unwrap_or(g).trim().to_string()
            };
            if which.contains("guide") || which.starts_with("posting on") {
                return guide(if which.contains("linkedin") { "linkedin" } else { "x" });
            }
            if which.is_empty() {
                let mut lines = vec![
                    "- Posting on X (built-in guide): what X's ranking rewards and punishes, each rule marked by its evidence.".to_string(),
                    "- Posting on LinkedIn (built-in guide): what LinkedIn's feed rewards and punishes, each rule marked by its evidence.".to_string(),
                ];
                for r in crate::skills::list(storage) {
                    lines.push(format!("- {} ({}): learned from {} posts, {}", r.name, r.kind, r.posts, r.source.label));
                }
                return format!("The user's Studio skills:\n{}", lines.join("\n"));
            }
            match crate::skills::find(storage, &which) {
                Some(row) => match crate::skills::read(storage, &crate::skills::skills_dir(), &row.id) {
                    Ok(f) => {
                        let body = f.skill_md.split("\n---\n").nth(1).unwrap_or(&f.skill_md);
                        format!("{} ({} skill, version {}):\n{}", row.name, row.kind, row.version, body.chars().take(7000).collect::<String>())
                    }
                    Err(e) => e,
                },
                None => "No Studio skill by that name. Call studio_skill with no name to list them.".to_string(),
            }
        }
        "draft_x_post" => {
            let topic = args.get("topic").and_then(|q| q.as_str()).unwrap_or("").trim();
            if topic.is_empty() {
                return "draft_x_post needs a topic.".to_string();
            }
            let thread = args.get("thread").and_then(|t| t.as_bool()).unwrap_or(false);
            let skills: Vec<String> = args
                .get("skills")
                .and_then(|s| s.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let platform = args.get("platform").and_then(|p| p.as_str()).unwrap_or("x");
            match crate::drafts::write_from_request(storage, vectors, "chat", platform, topic, thread, &skills, now_ms) {
                Ok(set) => crate::drafts::as_text(&set),
                Err(e) => format!("Could not draft that: {e}"),
            }
        }
        "search_memory" => {
            let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("").trim();
            if query.is_empty() {
                return "search_memory needs a query.".to_string();
            }
            let terms = crate::retrieval::extract_keywords(query);
            // An explicit span from the model wins over the words; the
            // words are still read for one when it gives none.
            let day = |key: &str| -> Option<chrono::NaiveDate> {
                chrono::NaiveDate::parse_from_str(args.get(key)?.as_str()?.trim(), "%Y-%m-%d").ok()
            };
            let explicit = match (day("start_date"), day("end_date")) {
                (Some(s), Some(e)) if s <= e => Some((
                    crate::tasks::at_time_ms(s, 0, 0).unwrap_or(0),
                    crate::tasks::at_time_ms(e + chrono::Duration::days(1), 0, 0).unwrap_or(i64::MAX),
                )),
                _ => None,
            };
            // The model routes: "people" leans on what Jelly knows,
            // "events" on what it saw, nothing lets the question decide.
            let shape = match args.get("kind").and_then(|k| k.as_str()) {
                Some("people") => Some(crate::memory_search::Shape::Semantic),
                Some("events") => Some(crate::memory_search::Shape::Episodic),
                _ => None,
            };
            let fused = crate::memory_search::search(storage, vectors, query, now_ms, explicit, shape);
            if fused.hits.is_empty() {
                storage.mark_usage("memory_miss");
                return format!("Nothing observed matches {query:?}.");
            }
            // The current-state page of the work these belong to comes
            // first, and a memory it replaced says so (work_now.rs).
            let hits: Vec<crate::memory_search::MemoryHit> = fused.hits.into_iter().take(6).collect();
            let n = std::cell::Cell::new(0usize);
            crate::work_now::render_with_now(storage, &hits, |hit| {
                if matches!(hit, crate::memory_search::MemoryHit::Event(_)) {
                    n.set(n.get() + 1);
                }
                crate::memory_search::render_hit(hit, n.get(), &terms, 420, true)
            })
        }
        crate::work_now::TOOL => crate::work_now::tool_answer(storage, vectors, args.get("about").and_then(|a| a.as_str()).unwrap_or("")),
        "how_they_work" => {
            let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("").trim();
            if query.is_empty() {
                return "how_they_work needs a query.".to_string();
            }
            crate::procedural::tool_answer(storage, query, args.get("person").and_then(|p| p.as_str()))
        }
        "lookup_person" => {
            let name = args.get("name").and_then(|n| n.as_str()).unwrap_or("").trim();
            if name.is_empty() {
                return "lookup_person needs a name.".to_string();
            }
            let Some(pid) = storage.find_person_by_name(name) else {
                return format!("Jelly does not know anyone called {name:?}.");
            };
            let blurb = storage.people_context_for(&pid).unwrap_or_default();
            // Plus anything the world model holds under that name.
            let words: Vec<String> = name.to_lowercase().split_whitespace().map(str::to_string).collect();
            let entities = storage.world_entities_for(&words, 3);
            let mut out = if blurb.is_empty() { format!("{name}: known, but nothing settled about them yet.") } else { blurb };
            // What their Google contact card says, when Google is connected.
            if let Some(card) = storage.gcontact_line(&storage.person_display_name(&pid).unwrap_or_else(|| name.to_string())) {
                out.push_str(&format!("\n{card}"));
            }
            for e in entities {
                out.push_str(&format!("\n- {} ({}): {}", e.name, e.kind, e.summary));
                if let Some(s) = e.status {
                    out.push_str(&format!(" Currently: {s}"));
                }
            }
            out
        }
        "show_coding_setup" => match crate::agents::app() {
            Some(app) => crate::coding_setup::show_for_question(app),
            None => "Could not open the coding steps just now. Say it is in Settings, Connected apps.".to_string(),
        },
        "show_what_i_can_do" => match crate::agents::app() {
            Some(app) => crate::commands::show_feature_tour(app),
            None => "Could not open the tour just now. Say in two or three short lines what Smart Jelly does instead.".to_string(),
        },
        "recent_notes" => {
            let days = args.get("days").and_then(|d| d.as_i64()).unwrap_or(7).clamp(1, 90);
            let notes = storage.recent_notes(now_ms - days * 86_400_000, 20);
            if notes.is_empty() {
                return format!("Nothing written down, no call cards and no meeting notes in the last {days} day(s).");
            }
            notes
                .iter()
                .map(|n| {
                    let body: String = n.body.chars().take(300).collect::<String>().replace('\n', " ");
                    let with = if n.with.is_empty() { String::new() } else { format!(" with {}", n.with.join(", ")) };
                    let label = match n.kind.as_str() {
                        "card" => "call card",
                        "meeting" => "meeting",
                        _ => "note",
                    };
                    format!("- {} [{label}] {}{with}: {body}", crate::episodes::clock_date(n.at), n.title)
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "open_loops" => {
            let open: Vec<_> = storage.list_tasks().into_iter().filter(|t| t.status == "open").collect();
            if open.is_empty() {
                return "Nothing is open.".to_string();
            }
            let states = crate::loop_owner::state_words(storage);
            open.iter()
                .map(|t| {
                    format!(
                        "- [{}] {}{}{}{}",
                        t.id,
                        t.description,
                        t.contact.as_deref().map(|c| format!(" -- with {c}")).unwrap_or_default(),
                        t.deadline_label.as_deref().filter(|d| !d.is_empty()).map(|d| format!(" -- due {d}")).unwrap_or_default(),
                        states.get(&t.id).map(|w| format!(" -- {w}")).unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "create_presentation" => crate::actions::propose_presentation(args),
        "revise_presentation" => crate::actions::propose_revision(storage, args),
        "create_document" => crate::actions::propose_document(args),
        "create_spreadsheet" => crate::actions::propose_spreadsheet(args),
        "create_calendar_event" => crate::actions::propose_event(storage, args),
        "change_calendar_event" => crate::actions::propose_change(storage, args, now_ms),
        "draft_email" => crate::actions::propose_email(storage, args),
        // The screen, read now; a reply typed where they will send it.
        "look_at_screen" => match crate::screen_look::read_now() {
            Ok((w, text)) => format!("ON THEIR SCREEN NOW ({}{}):\n{}", w.app, if w.title.is_empty() { String::new() } else { format!(", \"{}\"", w.title) }, text),
            Err(why) => format!("Could not look: {why}"),
        },
        "type_into_app" => {
            let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let app = args.get("app").and_then(|v| v.as_str());
            let asked = crate::actions::current_question();
            if let Some(no) = crate::screen_look::may_type(&format!("User: {asked}"), text, app.unwrap_or("the app they were in")) {
                return format!("Not typed: {no}");
            }
            // In their voice (`your_voice.rs`), measured against their own
            // messages in the chat in front.
            let target = crate::your_voice::Target::seen(storage, app.unwrap_or(""), "");
            let first = text;
            // A title, their words or a long piece is typed as given; only a
            // new message gets their voice.
            let as_is = args.get("as_is").and_then(|v| v.as_bool()).unwrap_or(false)
                || args.get("field").and_then(|v| v.as_str()).is_some_and(|f| !f.trim().is_empty())
                || first.chars().count() > 600
                || first.contains("\n\n");
            let (text, first_score, score) = if as_is {
                (first.to_string(), None, None)
            } else {
                crate::your_voice::in_their_voice(storage, &target, &format!("User: {asked}"), first)
            };
            let text = text.as_str();
            let typed = match crate::screen_look::type_into(app, text, &crate::screen_look::mentions_arg(args), crate::screen_look::Place::from_args(args)) {
                Ok(t) => crate::screen_look::typed_report(&t, text.split_whitespace().count()),
                Err(why) => return format!("Not typed: {}", why.for_model()),
            };
            if !as_is {
                crate::your_voice::record(storage, "ask", &target, &[crate::your_voice::Ranked { text: text.to_string(), score }], Some((first, first_score)));
            }
            if !args.get("send").and_then(|v| v.as_bool()).unwrap_or(false) {
                return typed;
            }
            match crate::screen_look::may_send(&format!("User: {asked}")) {
                Some(no) => format!("{typed} Not sent: {no}"),
                // Asked to send, in a typed answer: the send waits on a card,
                // after the same checks (owner, 2026-12-12).
                None if crate::actions::wants_card() => match crate::actions::propose_send(storage, "", false) {
                    Ok(a) => format!("{} {}", typed.replace(crate::screen_look::LEFT_UNSENT, ""), crate::actions::told(&a)),
                    Err(why) => format!("{typed} Not sent: {why}"),
                },
                None => match crate::screen_look::send_typed(false) {
                    Ok(sent) => format!("Typed and sent. {sent}"),
                    Err(why) => format!("{typed} Not sent: {why}"),
                },
            }
        }
        // The copy in the Notepad, typed back word for word (a lost
        // article must be restored, not rewritten).
        "type_saved_note" => {
            let note = args.get("note").and_then(|v| v.as_str()).unwrap_or("");
            let app = args.get("app").and_then(|v| v.as_str());
            let asked = crate::actions::current_question();
            crate::screen_look::type_saved_note(storage, note, &format!("User: {asked}"), app, crate::screen_look::Place::from_args(args))
        }
        "calendar" => google_calendar(storage, args, now_ms),
        "contacts" => google_contacts(storage, args),
        "documents" => google_documents(storage, args),
        "mail" => google_mail(storage, args, now_ms),
        "recent_activity" => {
            let days = args.get("days").and_then(|d| d.as_i64()).unwrap_or(1).clamp(1, 14);
            let now = now_ms;
            let episodes = storage.episodes_between(now - days * 86_400_000, now);
            if episodes.is_empty() {
                return format!("No activity recorded in the last {days} day(s).");
            }
            episodes
                .iter()
                .take(30)
                .map(|e| {
                    format!(
                        "- {} {} ({} min) [{}] {}{}{}",
                        crate::episodes::clock_date(e.started_at),
                        crate::episodes::clock_time(e.started_at),
                        e.duration_minutes.max(1),
                        e.activity,
                        e.title,
                        e.subject.as_deref().map(|s| format!(" -- {s}")).unwrap_or_default(),
                        e.summary.as_deref().map(|s| format!("\n    {s}")).unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        "related_memories" => {
            let about = args.get("about").and_then(|a| a.as_str()).unwrap_or("").trim();
            related(storage, about, now_ms, true)
        }
        "correct_memory" => {
            let person = args.get("person").and_then(|p| p.as_str()).unwrap_or("").trim();
            let fact_type = args.get("fact_type").and_then(|f| f.as_str()).unwrap_or("").trim().to_lowercase();
            let new_value = args.get("new_value").and_then(|v| v.as_str()).unwrap_or("").trim();
            let old_value = args.get("old_value").and_then(|v| v.as_str()).unwrap_or("").trim();
            if person.is_empty()
                || !matches!(fact_type.as_str(), "relation" | "role" | "employer" | "works_on" | "birthday" | "anniversary" | "pronoun" | "reach_on" | "writes_in" | "note")
            {
                return "correct_memory needs a person and a fact type.".to_string();
            }
            let pronoun_value;
            let new_value = if fact_type == "pronoun" && !new_value.is_empty() {
                match crate::memory_tools::pronoun_of(new_value) {
                    Some(p) => {
                        pronoun_value = p.to_string();
                        pronoun_value.as_str()
                    }
                    None => return format!("{new_value:?} isn't he, she or they. Ask the user which."),
                }
            } else {
                new_value
            };
            // A date is kept in one written form, "14 October", so the
            // reminder pass can read it and a rejection matches what is
            // stored however the user phrased it.
            let (new_value, old_value) = if crate::storage::is_date_fact(&fact_type) {
                let norm = |v: &str| {
                    crate::remembered_dates::parse_value(v).map(|(m, d)| crate::remembered_dates::format_value(m, d))
                };
                match (new_value.is_empty(), norm(new_value)) {
                    (false, None) => {
                        return format!("{new_value:?} is not a day and month Jelly can keep -- say it like \"14 October\".")
                    }
                    (_, n) => (n.unwrap_or_default(), norm(old_value).unwrap_or_else(|| old_value.to_string())),
                }
            } else {
                (new_value.to_string(), old_value.to_string())
            };
            let (new_value, old_value) = (new_value.as_str(), old_value.as_str());
            let Some(pid) = storage.find_person_by_name(person) else {
                return format!("Jelly does not know anyone called {person:?}, so there is nothing to correct.");
            };
            // The same two paths the People screen's buttons use: a
            // confirmed value retires the others; a rejection drops one.
            if !new_value.is_empty() {
                if fact_type == "relation" {
                    storage.confirm_person_relation(&pid, new_value);
                } else if fact_type == "note" {
                    storage.add_person_note(&pid, new_value, crate::jobs::now_ms());
                } else if fact_type == "pronoun" || fact_type == "reach_on" || fact_type == "writes_in" {
                    // One value at a time: the new word retires the old.
                    storage.retire_other_user_facts(&pid, &fact_type, new_value);
                    storage.set_person_fact_user_confirmed(&pid, &fact_type, new_value);
                } else {
                    storage.set_person_fact_user_confirmed(&pid, &fact_type, new_value);
                }
                storage.mark_usage("memory_correction");
                println!("[people] corrected in conversation: {person} {fact_type} = {new_value:?}");
                format!("Noted: {person}'s {fact_type} is now {new_value:?}. Earlier values are retired as of today.")
            } else if !old_value.is_empty() {
                storage.reject_person_fact(&pid, &fact_type, old_value);
                storage.mark_usage("memory_correction");
                println!("[people] rejected in conversation: {person} {fact_type} != {old_value:?}");
                format!("Noted: {old_value:?} is no longer held as {person}'s {fact_type}.")
            } else {
                "correct_memory needs either what is true now or which value is wrong.".to_string()
            }
        }
        other => format!("No tool called {other:?}."),
    }
}

/// He, she or they, however the user said it: "male" or "a guy" is he.
pub fn pronoun_of(v: &str) -> Option<&'static str> {
    let v = v.trim().to_lowercase();
    let v = v.trim_start_matches("a ").trim_start_matches("an ");
    match v {
        "he" | "him" | "his" | "male" | "man" | "boy" | "guy" | "he/him" => Some("he"),
        "she" | "her" | "hers" | "female" | "woman" | "girl" | "she/her" => Some("she"),
        "they" | "them" | "their" | "they/them" | "non-binary" | "nonbinary" => Some("they"),
        _ => None,
    }
}

fn day_arg(args: &serde_json::Value, key: &str) -> Option<chrono::NaiveDate> {
    chrono::NaiveDate::parse_from_str(args.get(key)?.as_str()?.trim(), "%Y-%m-%d").ok()
}

fn not_connected(app: &str) -> String {
    format!("{app} isn't connected to Smart Jelly. The user can connect it in Settings › Connected apps › Google apps.")
}

fn google_calendar(storage: &Storage, args: &serde_json::Value, now_ms: i64) -> String {
    use chrono::TimeZone;
    let today = chrono::Local.timestamp_millis_opt(now_ms).single().map(|t| t.date_naive()).unwrap_or_default();
    let start = day_arg(args, "start_date").unwrap_or(today);
    let end = day_arg(args, "end_date").filter(|e| *e >= start).unwrap_or(start);
    let (Some(s), Some(e)) = (crate::tasks::at_time_ms(start, 0, 0), crate::tasks::at_time_ms(end + chrono::Duration::days(1), 0, 0)) else {
        return "That isn't a date range Smart Jelly can read.".into();
    };
    let events = storage.gcal_events_between(s, e);
    if events.is_empty() {
        if !crate::google_auth::connected() {
            return not_connected("Google Calendar");
        }
        return format!("Nothing on the calendar from {start} to {end}.");
    }
    let lines: Vec<String> = events
        .iter()
        .take(60)
        .map(|ev| {
            let when = if ev.all_day {
                format!("{} (all day)", crate::episodes::clock_date(ev.start_ms))
            } else {
                format!("{} {} to {}", crate::episodes::clock_date(ev.start_ms), crate::episodes::clock_time(ev.start_ms), crate::episodes::clock_time(ev.end_ms))
            };
            let with = ev.attendee_names();
            let declined = if ev.my_response.as_deref() == Some("declined") { " [the user declined]" } else { "" };
            let state = if ev.end_ms <= now_ms {
                " [already over]"
            } else if ev.start_ms <= now_ms {
                " [happening now]"
            } else {
                ""
            };
            format!(
                "- {when}: {}{}{}{declined}{state}",
                ev.title,
                if with.is_empty() { String::new() } else { format!(" -- with {}", with.join(", ")) },
                if ev.meet_link.is_some() { " (video call)" } else { "" }
            )
        })
        .collect();
    format!("Google Calendar, {start} to {end}:\n{}", lines.join("\n"))
}

fn google_contacts(storage: &Storage, args: &serde_json::Value) -> String {
    let query = args.get("query").and_then(|q| q.as_str()).unwrap_or("").trim();
    let (saved, other, lines) = storage.gcontact_search(query, 25);
    if saved + other == 0 {
        if !crate::google_auth::connected() {
            return not_connected("Google Contacts");
        }
        return "No contacts have been read from Google yet.".into();
    }
    let head = format!("Google Contacts: {saved} saved, plus {other} people the user emailed but never saved (\"other contacts\").");
    if lines.is_empty() {
        return format!("{head}\nNobody matches {query:?}.");
    }
    let which = if query.is_empty() { "Some of them".to_string() } else { format!("Matching {query:?}") };
    let lines: Vec<String> = lines.iter().map(|l| crate::google_sync::with_address_note(l)).collect();
    format!("{head}\n{which}:\n{}", lines.join("\n"))
}

fn google_documents(storage: &Storage, args: &serde_json::Value) -> String {
    let (kind, label) = match args.get("kind").and_then(|k| k.as_str()).unwrap_or("all") {
        "docs" => (Some("document"), "Google Docs"),
        "sheets" => (Some("spreadsheet"), "Google Sheets"),
        "slides" => (Some("presentation"), "Google Slides presentations"),
        _ => (None, "Google Docs, Sheets and Slides"),
    };
    let name = args.get("name").and_then(|n| n.as_str()).filter(|n| !n.trim().is_empty());
    let (total, files) = storage.gdrive_list(kind, name, 40);
    // One match by name: hand over what it says, so "summarise the Q4
    // plan" reads the Q4 plan rather than whatever search ranks first.
    if name.is_some() && total == 1 {
        if let Some(f) = files.first().and_then(|f| storage.gdrive_file(&f.id)) {
            let text: String = f.text.chars().take(12_000).collect();
            return format!(
                "{}: {} (last edited {}{})\n\n{}",
                f.kind_label(),
                f.name,
                crate::episodes::clock_date(f.modified_ms),
                if f.owners.is_empty() { String::new() } else { format!(", owned by {}", f.owners) },
                if text.trim().is_empty() { "(Smart Jelly couldn't read its text.)".to_string() } else { text }
            );
        }
    }
    if total == 0 {
        if !crate::google_auth::connected() {
            return not_connected("Google Drive");
        }
        return format!("No {label}{} edited in the last six months.", name.map(|n| format!(" named like {n:?}")).unwrap_or_default());
    }
    let lines: Vec<String> = files
        .iter()
        .map(|f| {
            format!(
                "- {} ({}, last edited {}{})",
                f.name,
                f.kind_label(),
                crate::episodes::clock_date(f.modified_ms),
                if f.owners.is_empty() { String::new() } else { format!(", owned by {}", f.owners) }
            )
        })
        .collect();
    format!(
        "{total} {label}{} edited in the last six months (Smart Jelly reads Drive back that far){}:\n{}",
        name.map(|n| format!(" named like {n:?}")).unwrap_or_default(),
        if total > files.len() { format!("; the newest {}", files.len()) } else { String::new() },
        lines.join("\n")
    )
}

fn google_mail(storage: &Storage, args: &serde_json::Value, now_ms: i64) -> String {
    let about = args.get("about").and_then(|a| a.as_str()).map(str::trim).filter(|a| !a.is_empty());
    if let Some(search) = args.get("search").and_then(|a| a.as_str()).map(str::trim).filter(|a| !a.is_empty()) {
        return match crate::google_sync::gmail_read(storage, search, 6) {
            Ok(mails) if mails.is_empty() => format!("Nothing in the user's Gmail matches {search:?} (all of Gmail searched, any date)."),
            Ok(mails) => format!(
                "Searched all of the user's Gmail for {search:?}, any date; the matching mails, newest first, with what each says:\n{}",
                crate::google_sync::mails_block(&mails, 1_500)
            ),
            Err(_) if !crate::google_auth::connected() => not_connected("Gmail"),
            Err(e) => {
                println!("[mail] gmail search {search:?} failed: {e}");
                "Gmail could not be searched just now.".into()
            }
        };
    }
    if args.get("needs_attention").and_then(|n| n.as_bool()).unwrap_or(false) {
        // Each item says which inbox it is from (items read off the
        // screen from other accounts would otherwise be named as if they
        // were in the connected Gmail, and could not be found there). The
        // connected account's own mail comes first.
        let connected = crate::google_auth::load().map(|t| t.email).filter(|e| !e.is_empty());
        let mut api: Vec<String> = Vec::new();
        let mut screen: Vec<String> = Vec::new();
        for m in storage.list_mail_items(&["pending", "seen", "kept", "remind_pending"]).into_iter().take(40) {
            if about.is_some_and(|a| !format!("{} {}", m.sender, m.summary).to_lowercase().contains(&a.to_lowercase())) {
                continue;
            }
            let via_api = storage.mail_item_via_gmail_api(&m.id);
            let account = if via_api {
                format!("in Gmail {}", connected.clone().unwrap_or_else(|| "(connected account)".into()))
            } else {
                match m.account_id.as_deref().filter(|a| !a.is_empty()) {
                    Some(a) => format!("seen on screen in {a}"),
                    None => format!("seen on screen in {}", m.site.clone().unwrap_or_else(|| m.app_name.clone())),
                }
            };
            let line = format!("- [{}] {} -- {} ({}; {account})", m.category, m.sender, m.summary, crate::episodes::clock_date(m.created_at));
            if via_api { api.push(line) } else { screen.push(line) }
        }
        let mut lines: Vec<String> = api.into_iter().take(15).chain(screen.into_iter().take(10)).collect();
        let replies: Vec<String> = storage
            .list_tasks()
            .into_iter()
            .filter(|t| t.status == "open" && (t.kind == "reply" || t.also_needs_reply))
            .filter(|t| crate::home::source_key(t.source_site.as_deref().unwrap_or(&t.source_app_name)) == "gmail")
            .take(15)
            .map(|t| format!("- reply owed: {}{}", t.description, t.contact.as_deref().map(|c| format!(" (to {c})")).unwrap_or_default()))
            .collect();
        lines.extend(replies);
        if lines.is_empty() {
            if !crate::google_auth::connected() {
                return "No mail is waiting on the user that Smart Jelly has seen. Gmail isn't connected, so only mail read on screen counts; the user can connect it in Settings › Connected apps.".into();
            }
            // Nothing sorted as needing attention (the sorting runs in the
            // background and may not have run): the newest mail itself,
            // for the model to judge, rather than "nothing waiting" (live
            // 2026-10-25, with a bill due and a security notice unread).
            let recent = storage.gmail_recent(now_ms - 3 * 86_400_000, about, 15);
            if recent.is_empty() {
                return format!(
                    "Nothing in the user's mail has been sorted as waiting on them, and no mail from the last 3 days is here yet (newest mail here: {}).",
                    storage.newest_gmail_ts().map(crate::episodes::clock_date).unwrap_or_else(|| "none".into())
                );
            }
            let lines: Vec<String> = recent
                .iter()
                .map(|e| {
                    let field = |k: &str| e.content.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("").trim().to_string();
                    let body: String = e.content.split("\n\n").nth(1).unwrap_or("").replace('\n', " ").chars().take(160).collect();
                    format!("- {} -- {} ({}): {body}", field("From:"), field("Subject:"), crate::episodes::clock_date(e.ts_utc))
                })
                .collect();
            return format!("Nothing has been sorted as needing attention yet. The newest mail from the last 3 days, for you to judge what needs the user (requests, bills, deadlines, security, replies owed):\n{}", lines.join("\n"));
        }
        return format!(
            "Mail that needs the user's attention, each with the inbox it is from{}. Say which inbox each item is in when you answer:\n{}",
            connected.as_deref().map(|e| format!(" (the connected Gmail is {e})")).unwrap_or_default(),
            lines.join("\n")
        );
    }
    let days = args.get("days").and_then(|d| d.as_i64()).unwrap_or(7).clamp(1, 30);
    let mails = storage.gmail_recent(now_ms - days * 86_400_000, about, 30);
    if mails.is_empty() {
        if !crate::google_auth::connected() {
            return not_connected("Gmail");
        }
        return format!("No mail{} in the last {days} day(s) that Smart Jelly has read yet.", about.map(|a| format!(" about {a:?}")).unwrap_or_default());
    }
    let lines: Vec<String> = mails
        .iter()
        .map(|e| {
            let field = |k: &str| e.content.lines().find_map(|l| l.strip_prefix(k)).unwrap_or("").trim().to_string();
            let body = e.content.split("\n\n").nth(1).unwrap_or("").replace('\n', " ");
            let start: String = body.chars().take(140).collect();
            format!("- {} · from {} · {}: {}", crate::episodes::clock_date(e.ts_utc), field("From:"), field("Subject:"), start)
        })
        .collect();
    let account = crate::google_auth::load().map(|t| t.email).filter(|e| !e.is_empty()).unwrap_or_else(|| "the connected account".into());
    format!("Recent mail in Gmail {account} (last {days} day(s), newest first; read through the Google connection):\n{}", lines.join("\n"))
}

/// What is associated with a person, workstream or thing. `rehearse`:
/// recalling strengthens the associations that answered (Ask Jelly);
/// off for MCP, which only ever reads.
pub fn related(storage: &Storage, about: &str, now_ms: i64, rehearse: bool) -> String {
    if about.is_empty() {
        return "related_memories needs something to start from.".to_string();
    }
    let now = now_ms;
    let mut seeds: Vec<(String, String)> = Vec::new();
    if let Some(pid) = storage.find_person_by_name(about) {
        seeds.push(("person".to_string(), pid));
    }
    for w in storage.list_workstreams() {
        if w.title.eq_ignore_ascii_case(about) || Storage::descriptions_are_similar(&w.title, about) {
            seeds.push(("workstream".to_string(), w.id));
        }
    }
    if seeds.is_empty() {
        storage.mark_usage("memory_miss");
        return format!("Nothing in memory is associated with {about:?} yet.");
    }
    let hits = storage.activate(&seeds, 2, 12, now);
    if hits.is_empty() {
        storage.mark_usage("memory_miss");
        return format!("{about:?} is known, but nothing is associated with it yet.");
    }
    // Recalling is rehearsal (when `rehearse`): the edges that answered
    // are held a little longer for it. Weakly -- a retrieval is not a fresh
    // observation, and a question asked twice must not make a
    // faint association look strong.
    // Reconsolidation: only an association between two things
    // that are still current is strengthened by being recalled.
    // Recalling a finished task or a dropped meeting is not
    // evidence the link should be held longer; it is left to fade.
    for seed in seeds.iter().filter(|_| rehearse) {
        for e in storage.edges_touching((&seed.0, &seed.1), now) {
            if !hits.iter().any(|(n, _)| *n == e.src || *n == e.dst) {
                continue;
            }
            if storage.edge_endpoint_live(&e.src.0, &e.src.1) && storage.edge_endpoint_live(&e.dst.0, &e.dst.1) {
                storage.reinforce_edge((&e.src.0, &e.src.1), (&e.dst.0, &e.dst.1), &e.relation, now, 0.25);
            }
        }
    }
    hits.iter()
        .map(|((kind, id), act)| {
            let label = match kind.as_str() {
                "person" => storage.person_display_name(id).unwrap_or_else(|| id.clone()),
                "workstream" => storage.list_workstreams().into_iter().find(|w| w.id == *id).map(|w| format!("{} ({}, {} min)", w.title, w.status, w.minutes)).unwrap_or_else(|| id.clone()),
                "meeting" => storage.meeting_brief(id).map(|(t, with, _)| if with.is_empty() { t } else { format!("{t} with {with}") }).unwrap_or_else(|| id.clone()),
                "task" => storage.list_tasks().into_iter().find(|t| t.id == *id).map(|t| t.description).unwrap_or_else(|| id.clone()),
                "episode" => "a stretch of activity".to_string(),
                _ => id.clone(),
            };
            format!("- [{kind}] {label} (association {:.0}%)", act * 100.0)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {

    #[test]
    fn every_read_an_agent_has_is_a_real_tool_and_is_named_to_it() {
        let line = super::agent_access_line();
        for name in super::AGENT_READS.iter().chain(super::AGENT_ACTS) {
            assert!(super::schemas().iter().any(|s| s["function"]["name"] == *name), "{name} has no definition");
            assert!(line.contains(&format!("- {name}(")), "{name} is not named to agents: {line}");
        }
        // Whatever makes, changes or sends waits for a yes: it is an act, never a read.
        for acts in ["draft_email", "create_calendar_event", "change_calendar_event", "create_document", "correct_memory", "type_into_app", "type_saved_note", "message_agent"] {
            assert!(super::AGENT_ACTS.contains(&acts) && !super::AGENT_READS.contains(&acts));
        }
    }
    #[test]
    fn an_answer_that_has_the_web_already_does_not_search_again() {
        let storage = Storage::in_memory_for_tests();
        let names = |t: &[serde_json::Value]| t.iter().filter_map(|x| x.pointer("/function/name").and_then(|n| n.as_str()).map(str::to_string)).collect::<Vec<_>>();
        assert!(names(&answer_tools(&storage, false)).contains(&WEB_TOOL.to_string()));
        let without = names(&answer_tools(&storage, true));
        assert!(!without.contains(&WEB_TOOL.to_string()) && without.contains(&"search_memory".to_string()), "{without:?}");
    }

    use super::*;

    fn names(tools: &[serde_json::Value]) -> Vec<String> {
        tools.iter().filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()).map(str::to_string)).collect()
    }

    /// Context confusion (2026-10-22): a question starts with the lookups
    /// only, and `more_tools` opens the rest by group, for this answer.
    #[test]
    fn a_question_starts_with_lookups_and_opens_the_rest_by_group() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("admin_features", r#"{"google_apps":true,"agents":true,"screen_studio":true}"#);
        let start = names(&starting_tools(&s));
        assert!(start.contains(&"search_memory".to_string()) && start.contains(&"mail".to_string()));
        for (_, _, tools) in TOOL_GROUPS {
            for t in *tools {
                assert!(!start.contains(&t.to_string()), "{t} offered before it was asked for");
            }
        }
        assert!(start.contains(&MORE_TOOLS.to_string()));
        // Every chat can read the agents from the start;
        // what acts on them waits for the group.
        for t in ["list_agents", "agent_status", "agent_history"] {
            assert!(start.contains(&t.to_string()), "{t} not offered from the start");
        }
        for t in ["message_agent", "stop_agent", "make_agent", "export_agent_skills"] {
            assert!(!start.contains(&t.to_string()) && grouped(t), "{t} should wait for the agents group");
        }
        // Exporting skills writes a file: it opens with the agents group.
        assert!(open_group(&s, &serde_json::json!({"group": "agents"})).contains("export_agent_skills"));
        assert!(names(&crate::openai::take_offered_for_tests()).contains(&"export_agent_skills".to_string()));
        // The web is a lookup for typed questions; the voice and the
        // benchmarks, which read `schemas()`, do not get it.
        assert!(start.contains(&WEB_TOOL.to_string()));
        assert!(!names(schemas()).contains(&WEB_TOOL.to_string()));
        // Every tool the reader may use is either offered or in a group.
        for t in names(&schemas_for(&s)) {
            assert!(start.contains(&t) || grouped(&t), "{t} can never be reached");
        }

        let said = open_group(&s, &serde_json::json!({"group": "make"}));
        assert!(said.contains("draft_email"), "{said}");
        let offered = crate::openai::take_offered_for_tests();
        assert!(names(&offered).contains(&"create_presentation".to_string()));
        assert!(open_group(&s, &serde_json::json!({"group": "nonsense"})).contains("make"));
    }

    /// Writes what an Ask Jelly question is offered, before and after
    /// tool groups, for the replay in the scratchpad (no model is called):
    /// `ASK_TOOLS_OUT=/path cargo test --lib dump_ask_tools -- --ignored`.
    #[test]
    #[ignore]
    fn dump_ask_tools() {
        let Ok(out) = std::env::var("ASK_TOOLS_OUT") else { return };
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("admin_features", r#"{"google_apps":true,"agents":true,"screen_studio":true}"#);
        let groups: serde_json::Map<String, serde_json::Value> = TOOL_GROUPS.iter().map(|(g, _, t)| (g.to_string(), serde_json::json!(t))).collect();
        let v = serde_json::json!({
            "system": crate::deliberation::ask_system(),
            "all": schemas_for(&s),
            "start": starting_tools(&s),
            "groups": groups,
        });
        std::fs::write(out, v.to_string()).unwrap();
    }

    /// A group with nothing allowed in it is not offered, and agents' tools
    /// are not offered while agents are off.
    #[test]
    fn switched_off_groups_are_not_offered() {
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("admin_features", r#"{"google_apps":false,"agents":false,"screen_studio":false}"#);
        assert!(!names(&schemas_for(&s)).contains(&"make_agent".to_string()));
        assert!(!names(&schemas_for(&s)).contains(&"export_agent_skills".to_string()));
        let start = starting_tools(&s);
        for t in ["list_agents", "agent_status", "agent_history"] {
            assert!(!names(&start).contains(&t.to_string()), "{t} offered while agents are off");
        }
        // Without Google, "make" still opens for typing a reply into the
        // app they are in (2026-10-30), and only for that.
        assert!(names(&start).contains(&MORE_TOOLS.to_string()), "make can open for type_into_app");
        let all = names(&schemas_for(&s));
        assert!(all.contains(&"type_into_app".to_string()) && !all.contains(&"create_calendar_event".to_string()));
        assert!(open_group(&s, &serde_json::json!({"group": "agents"})).contains("aren't available"));
        assert!(crate::openai::take_offered_for_tests().is_empty());
    }

    /// A person's gender is read however it is said.
    #[test]
    fn he_she_or_they_however_it_is_said() {
        assert_eq!(pronoun_of("male"), Some("he"));
        assert_eq!(pronoun_of("a guy"), Some("he"));
        assert_eq!(pronoun_of("She"), Some("she"));
        assert_eq!(pronoun_of("they/them"), Some("they"));
        assert_eq!(pronoun_of("tall"), None);
    }

    /// Studio's tools exist only while the admin has Studio on for this
    /// person: a hidden screen must not answer by chat or voice.
    #[test]
    fn studio_tools_follow_the_admin_switch() {
        let storage = Storage::in_memory_for_tests();
        let names = |s: &Storage| schemas_for(s).iter().filter_map(|t| t.pointer("/function/name").and_then(|n| n.as_str()).map(String::from)).collect::<Vec<_>>();
        assert!(!names(&storage).iter().any(|n| STUDIO_TOOLS.contains(&n.as_str())), "off by default");
        assert!(studio_blocked(&storage, "draft_x_post"), "a call is refused too, not just hidden");
        assert!(!studio_blocked(&storage, "search_memory"));
        storage.set_string_setting("admin_features", r#"{"screen_studio":true}"#);
        for t in STUDIO_TOOLS {
            assert!(names(&storage).iter().any(|n| n == t), "{t} offered when Studio is on");
        }
        assert!(!studio_blocked(&storage, "draft_x_post"));
    }

    /// With no account Ask Jelly can use the apps the person connected,
    /// named in the tool; signed in, the list is as it always was.
    #[test]
    fn connected_apps_are_offered_to_ask_jelly_only_with_no_account() {
        let _g = crate::backend::test_lock();
        let s = Storage::in_memory_for_tests();
        s.set_string_setting("connectors", r#"[{"id":"n","name":"Notion","url":"https://mcp.notion.com/mcp","connected":true,"tools":[]},{"id":"o","name":"Old","url":"https://x.example/mcp","connected":true,"off":true,"tools":[]}]"#);
        crate::backend::set_session_token(None);
        crate::own_ai::test_mode(Some(None));
        assert!(!names(&schemas_for(&s)).contains(&CONNECTOR_TOOL.to_string()), "the main app is unchanged");
        crate::own_ai::test_mode(Some(Some(crate::own_ai::ThinksWith::Claude)));
        let start = starting_tools(&s);
        let tool = start.iter().find(|t| t.pointer("/function/name").and_then(|n| n.as_str()) == Some(CONNECTOR_TOOL)).expect("offered from the start");
        let about = tool.pointer("/function/description").and_then(|d| d.as_str()).unwrap_or("");
        assert!(about.contains("Notion") && !about.contains("Old"), "{about}");
        s.set_string_setting("connectors", "[]");
        assert!(!names(&schemas_for(&s)).contains(&CONNECTOR_TOOL.to_string()), "nothing connected, nothing offered");
        crate::own_ai::test_mode(None);
    }
}

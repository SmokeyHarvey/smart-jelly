//! The person's recent Notion pages, read for "Find my to-dos".
//!
//! Read through the Notion connection the person already made
//! (`connectors.rs`), straight from this computer to Notion. Only when
//! they press the button: nothing here runs by itself, and nothing in
//! Notion is changed. No page text is printed.
//!
//! The tools are chosen from the list Notion gives at run time. The two
//! names below are the ones in Notion's own documentation (read
//! 2026-12-02); a list that names them differently is matched by what
//! each tool takes.

use serde_json::Value;

/// How far back a page's last edit may be.
pub(crate) const RECENT_MS: i64 = 14 * 24 * 60 * 60_000;
/// Pages read in one run, newest first.
pub(crate) const MAX_PAGES: usize = 10;
/// How much of one page is read.
pub(crate) const PAGE_CHARS: usize = 6_000;
/// Pages opened in one run to find the recent ones.
const MAX_OPENED: usize = 20;

pub(crate) const NOT_READ: &str = "Jelly could not read your pages. Try again later.";
pub(crate) const NONE_RECENT: &str = "Jelly found no pages edited in the last two weeks.";

/// The search and the read tool as Notion's documentation names them,
/// and as they are named for some clients.
const SEARCH_NAMES: [&str; 2] = ["notion-search", "search"];
const FETCH_NAMES: [&str; 2] = ["notion-fetch", "fetch"];
/// What a read tool calls the page it is given.
const PAGE_KEYS: [&str; 4] = ["id", "url", "page_id", "page_url"];
/// What the search is asked for. The order asked for is by last edit.
const QUERY: &str = "notes, plans and things to do";

/// One page read.
#[derive(Debug, PartialEq)]
pub(crate) struct Page {
    pub title: String,
    pub text: String,
    pub when: i64,
}

/// What the reader asks of the connection. A test gives its own.
pub(crate) trait Tools {
    /// The tools as the service lists them.
    fn list(&self) -> Option<Vec<Value>>;
    /// One tool's whole answer.
    fn call(&self, tool: &str, args: Value) -> Option<Value>;
}

/// The saved Notion connection.
pub(crate) struct Connection(pub crate::connectors::Connector);

impl Tools for Connection {
    fn list(&self) -> Option<Vec<Value>> {
        crate::rt::block_on(crate::connectors::tools_as_listed(&self.0))
    }

    fn call(&self, tool: &str, args: Value) -> Option<Value> {
        crate::rt::block_on(crate::connectors::call_whole(&self.0, tool, args))
    }
}

fn name_of(tool: &Value) -> &str {
    tool.get("name").and_then(|n| n.as_str()).unwrap_or("")
}

fn takes<'a>(tool: &'a Value, key: &str) -> Option<&'a Value> {
    tool.pointer("/inputSchema/properties").and_then(|p| p.get(key))
}

/// Whether what a tool takes under `key` is text.
fn takes_text(tool: &Value, key: &str) -> bool {
    takes(tool, key).is_some_and(|p| match p.get("type") {
        Some(Value::String(t)) => t == "string",
        Some(Value::Array(a)) => a.iter().any(|t| t == "string"),
        _ => p.get("properties").is_none() && p.get("items").is_none(),
    })
}

/// The service marks the tool as one that only reads.
fn only_reads(tool: &Value) -> bool {
    tool.pointer("/annotations/readOnlyHint").and_then(|v| v.as_bool()).unwrap_or(false)
}

fn required(tool: &Value) -> Vec<&str> {
    tool.pointer("/inputSchema/required").and_then(|r| r.as_array()).map(|r| r.iter().filter_map(|v| v.as_str()).collect()).unwrap_or_default()
}

/// The search tool: the documented name when it takes a `query`, else a
/// tool that only reads and takes a `query`, one with filters first.
fn choose_search(tools: &[Value]) -> Option<&Value> {
    SEARCH_NAMES
        .iter()
        .find_map(|n| tools.iter().find(|t| name_of(t) == *n && takes_text(t, "query")))
        .or_else(|| {
            let mut fits: Vec<&Value> = tools.iter().filter(|t| only_reads(t) && takes_text(t, "query") && required(t).iter().all(|r| *r == "query")).collect();
            fits.sort_by_key(|t| takes(t, "filters").is_none());
            fits.first().copied()
        })
}

/// The read tool and what it calls the page: the documented name, else a
/// tool that only reads and needs one thing, a page's id or address.
fn choose_fetch(tools: &[Value]) -> Option<(&Value, &'static str)> {
    let key_of = |t: &Value| PAGE_KEYS.iter().copied().find(|k| takes_text(t, k));
    FETCH_NAMES
        .iter()
        .find_map(|n| tools.iter().find(|t| name_of(t) == *n).and_then(|t| key_of(t).map(|k| (t, k))))
        .or_else(|| {
            tools.iter().find_map(|t| {
                let key = key_of(t)?;
                (only_reads(t) && required(t) == [key]).then_some((t, key))
            })
        })
}

/// What the search is asked, with only what the tool says it takes: the
/// person's own edits, newest first, where the tool has those.
fn search_args(tool: &Value) -> Value {
    let mut args = serde_json::json!({ "query": QUERY });
    if tool.pointer("/inputSchema/properties/filters/properties/edited_by_user_ids").is_some() {
        args["filters"] = serde_json::json!({ "edited_by_user_ids": ["me"] });
    }
    let sort = takes(tool, "sort");
    let named = sort.and_then(|s| s.get("enum")).and_then(|e| e.as_array()).is_some_and(|e| e.iter().any(|v| v == "last_edited"));
    if named || (takes_text(tool, "sort") && sort.is_some_and(|s| s.get("enum").is_none())) {
        args["sort"] = "last_edited".into();
    }
    args
}

/// An answer's own data: its structured part, else its text read as
/// JSON, else the text. None when the service says it did not work.
fn data(answer: &Value) -> Option<Value> {
    if answer.get("isError").and_then(|e| e.as_bool()).unwrap_or(false) {
        return None;
    }
    if let Some(s) = answer.get("structuredContent").filter(|s| s.is_object() || s.is_array()) {
        return Some(s.clone());
    }
    let text: Vec<&str> = answer.get("content").and_then(|c| c.as_array()).map(|items| items.iter().filter_map(|i| i.get("text").and_then(|t| t.as_str())).collect()).unwrap_or_default();
    if text.is_empty() {
        return None;
    }
    let text = text.join("\n");
    Some(serde_json::from_str(text.trim()).unwrap_or(Value::String(text)))
}

fn text_of(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| v.get(k).and_then(|x| x.as_str())).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string)
}

/// A date as the service writes it.
fn when_of(v: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| match v.get(k) {
        Some(Value::String(s)) => chrono::DateTime::parse_from_rfc3339(s.trim()).map(|t| t.timestamp_millis()).ok().or_else(|| crate::import::when_ms(s)),
        _ => None,
    })
}

/// One thing a search found.
#[derive(Debug, PartialEq)]
struct Hit {
    /// Its id, else its address: what the read tool is given.
    at: String,
    title: Option<String>,
    /// "page", "database" and so on, when the service says.
    kind: Option<String>,
    when: Option<i64>,
}

/// What a search found, in the service's order. None when the answer is
/// not a list of things with an id or an address.
fn hits(found: &Value) -> Option<Vec<Hit>> {
    let list = match found {
        Value::Array(a) => a,
        Value::Object(o) => o.get("results").and_then(|r| r.as_array()).or_else(|| o.values().find_map(|v| v.as_array().filter(|a| a.iter().any(|i| i.is_object()))))?,
        _ => return None,
    };
    Some(
        list.iter()
            .filter_map(|h| {
                Some(Hit {
                    at: text_of(h, &["id", "url"])?,
                    title: text_of(h, &["title"]),
                    kind: text_of(h, &["type"]).map(|k| k.to_lowercase()),
                    when: when_of(h, &["timestamp", "last_edited_time", "page_last_edited_at"]),
                })
            })
            .collect(),
    )
}

/// The pages the person edited in the last two weeks, newest first: at
/// most `MAX_PAGES`, each cut to `PAGE_CHARS`. Databases and pages with
/// no text are left out. Err is the sentence the person reads.
pub(crate) fn recent_pages(tools: &dyn Tools, now: i64) -> Result<Vec<Page>, &'static str> {
    let listed = tools.list().ok_or(NOT_READ)?;
    let (Some(search), Some((fetch, key))) = (choose_search(&listed), choose_fetch(&listed)) else {
        println!("[notion] the tool list has no search or no read tool ({} listed)", listed.len());
        return Err(NOT_READ);
    };
    let found = tools.call(name_of(search), search_args(search)).as_ref().and_then(data).as_ref().and_then(hits).ok_or(NOT_READ)?;
    let since = now - RECENT_MS;
    // A database is not a page, and one whose edit is known to be old is not opened.
    let wanted: Vec<&Hit> = found.iter().filter(|h| h.kind.as_deref().map_or(true, |k| k == "page") && h.when.map_or(true, |w| w >= since)).take(MAX_OPENED).collect();
    let (mut pages, mut failed) = (Vec::new(), 0);
    for h in &wanted {
        let Some(got) = tools.call(name_of(fetch), serde_json::json!({ (key): h.at })).as_ref().and_then(data) else {
            failed += 1;
            continue;
        };
        if got.pointer("/metadata/type").and_then(|t| t.as_str()).is_some_and(|t| t != "page") {
            continue;
        }
        let text = match &got {
            Value::String(s) => s.clone(),
            other => text_of(other, &["text"]).unwrap_or_default(),
        };
        // A page whose last edit is not known is not taken for a recent one.
        let Some(when) = when_of(&got, &["page_last_edited_at"]).or(h.when).filter(|w| *w >= since) else { continue };
        if crate::google_sync::strip_html(&text).trim().is_empty() {
            continue;
        }
        let title = text_of(&got, &["title"]).or_else(|| h.title.clone()).unwrap_or_else(|| "Untitled".into());
        pages.push(Page { title, text: text.trim().chars().take(PAGE_CHARS).collect(), when });
    }
    println!("[notion] {} found, {} opened, {} recent, {} not read", found.len(), wanted.len(), pages.len(), failed);
    if pages.is_empty() && failed > 0 {
        return Err(NOT_READ);
    }
    pages.sort_by_key(|p| std::cmp::Reverse(p.when));
    pages.truncate(MAX_PAGES);
    Ok(pages)
}

/// The recent pages through the saved connection. Blocks on the network:
/// called from a thread of its own, with no lock held.
pub(crate) fn read(storage: &crate::storage::Storage, now: i64) -> Result<Vec<Page>, &'static str> {
    let c = crate::connectors::connected_hosted(storage, "notion").ok_or(NOT_READ)?;
    recent_pages(&Connection(c), now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    const DAY: i64 = 24 * 60 * 60_000;

    fn iso(ms: i64) -> String {
        chrono::DateTime::from_timestamp_millis(ms).unwrap().to_rfc3339()
    }

    /// A stand-in for the connection: a tool list, and an answer per call.
    struct Fake {
        tools: Option<Vec<Value>>,
        search: Option<Value>,
        /// By what the read tool was given.
        pages: Vec<(String, Value)>,
        calls: RefCell<Vec<(String, Value)>>,
    }

    impl Tools for Fake {
        fn list(&self) -> Option<Vec<Value>> {
            self.tools.clone()
        }

        fn call(&self, tool: &str, args: Value) -> Option<Value> {
            self.calls.borrow_mut().push((tool.to_string(), args.clone()));
            if args.get("query").is_some() {
                return self.search.clone();
            }
            let at = args.as_object()?.values().next()?.as_str()?.to_string();
            self.pages.iter().find(|(k, _)| *k == at).map(|(_, v)| v.clone())
        }
    }

    /// The list as the documentation names it, among tools that change things.
    fn documented() -> Vec<Value> {
        vec![
            json!({ "name": "notion-update-page", "inputSchema": { "properties": { "page_id": { "type": "string" } }, "required": ["page_id"] } }),
            json!({ "name": "notion-ai-search", "annotations": { "readOnlyHint": true }, "inputSchema": { "properties": { "query": { "type": "string" } }, "required": ["query"] } }),
            json!({ "name": "notion-search", "annotations": { "readOnlyHint": true }, "inputSchema": { "properties": { "query": { "type": "string" }, "sort": { "type": "string", "enum": ["relevance", "last_edited"] }, "filters": { "type": "object", "properties": { "edited_by_user_ids": { "type": "array" }, "title_only": { "type": "boolean" } } } }, "required": ["query"] } }),
            json!({ "name": "notion-fetch", "annotations": { "readOnlyHint": true }, "inputSchema": { "properties": { "id": { "type": "string" }, "include_file_urls": { "type": "boolean" } }, "required": ["id"] } }),
        ]
    }

    /// An answer whose text is JSON, as a service that sends no structured part gives it.
    fn as_text(v: Value) -> Value {
        json!({ "content": [{ "type": "text", "text": v.to_string() }] })
    }

    fn page(title: &str, text: &str, edited: i64) -> Value {
        as_text(json!({ "metadata": { "type": "page" }, "title": title, "url": "https://example.test/p", "text": text, "page_last_edited_at": iso(edited) }))
    }

    #[test]
    fn the_tools_are_chosen_from_the_list_by_name_then_by_what_they_take() {
        let listed = documented();
        assert_eq!(name_of(choose_search(&listed).unwrap()), "notion-search");
        let (fetch, key) = choose_fetch(&listed).unwrap();
        assert_eq!((name_of(fetch), key), ("notion-fetch", "id"));
        // The person's own edits, newest first, because this list says it takes them.
        assert_eq!(search_args(choose_search(&listed).unwrap()), json!({ "query": QUERY, "filters": { "edited_by_user_ids": ["me"] }, "sort": "last_edited" }));

        // The names some clients are given.
        let short = vec![
            json!({ "name": "search", "inputSchema": { "properties": { "query": { "type": "string" } } } }),
            json!({ "name": "fetch", "inputSchema": { "properties": { "id": { "type": "string" } } } }),
        ];
        assert_eq!((name_of(choose_search(&short).unwrap()), choose_fetch(&short).unwrap().1), ("search", "id"));
        // A tool that takes no filters or order is asked for neither.
        assert_eq!(search_args(&short[0]), json!({ "query": QUERY }));

        // Other names: matched by what each takes, and only tools marked as reading.
        let renamed = vec![
            json!({ "name": "pages-archive", "inputSchema": { "properties": { "url": { "type": "string" } }, "required": ["url"] } }),
            json!({ "name": "people-find", "annotations": { "readOnlyHint": true }, "inputSchema": { "properties": { "query": { "type": "string" }, "team": { "type": "string" } }, "required": ["query", "team"] } }),
            json!({ "name": "workspace-find", "annotations": { "readOnlyHint": true }, "inputSchema": { "properties": { "query": { "type": "string" }, "filters": { "type": "object" } }, "required": ["query"] } }),
            json!({ "name": "page-open", "annotations": { "readOnlyHint": true }, "inputSchema": { "properties": { "url": { "type": "string" }, "raw": { "type": "boolean" } }, "required": ["url"] } }),
        ];
        assert_eq!(name_of(choose_search(&renamed).unwrap()), "workspace-find");
        let (fetch, key) = choose_fetch(&renamed).unwrap();
        assert_eq!((name_of(fetch), key), ("page-open", "url"));
        // An order that is not a plain word is not guessed at.
        let odd = json!({ "name": "notion-search", "inputSchema": { "properties": { "query": { "type": "string" }, "sort": { "type": "object", "properties": { "by": {} } } } } });
        assert_eq!(search_args(&odd), json!({ "query": QUERY }));
    }

    #[test]
    fn recent_pages_are_read_newest_first_within_the_window_and_the_caps() {
        let now = crate::jobs::now_ms();
        let long = "Send Asha the venue list. ".repeat(600);
        let mut results = vec![
            json!({ "id": "old", "title": "Old plan", "type": "page", "timestamp": iso(now - 30 * DAY) }),
            json!({ "id": "db", "title": "Tracker", "type": "database" }),
            json!({ "id": "a", "title": "Launch plan", "type": "page" }),
            json!({ "id": "b", "title": "Offsite", "type": "page" }),
            json!({ "id": "stale", "title": "Last quarter", "type": "page" }),
            json!({ "id": "blank", "title": "Empty", "type": "page" }),
            json!({ "id": "source", "title": "A file", "type": "page" }),
        ];
        let mut pages = vec![
            ("a".to_string(), page("Launch plan", &long, now - 3 * DAY)),
            ("b".to_string(), page("Offsite", "Book the bus for the offsite by Friday.", now - DAY)),
            ("stale".to_string(), page("Last quarter", "Review the numbers.", now - 20 * DAY)),
            ("blank".to_string(), page("Empty", "<page>\n<content>\n</content>\n</page>", now - DAY)),
            ("source".to_string(), as_text(json!({ "metadata": { "type": "connector" }, "title": "A file", "text": "From another app.", "page_last_edited_at": iso(now) }))),
        ];
        for i in 0..14 {
            results.push(json!({ "id": format!("n{i}"), "title": format!("Note {i}"), "type": "page" }));
            pages.push((format!("n{i}"), page(&format!("Note {i}"), "Call the landlord about the lease.", now - 5 * DAY - i as i64 * 60_000)));
        }
        let fake = Fake { tools: Some(documented()), search: Some(as_text(json!({ "results": results, "type": "workspace_search" }))), pages, calls: RefCell::new(Vec::new()) };
        let got = recent_pages(&fake, now).unwrap();
        assert_eq!(got.len(), MAX_PAGES);
        assert_eq!((got[0].title.as_str(), got[1].title.as_str()), ("Offsite", "Launch plan"), "newest first");
        assert_eq!(got[1].text.chars().count(), PAGE_CHARS);
        assert!(got.windows(2).all(|w| w[0].when >= w[1].when));
        assert!(got.iter().all(|p| !["Old plan", "Tracker", "Last quarter", "Empty", "A file"].contains(&p.title.as_str())));
        let calls = fake.calls.borrow();
        assert_eq!(calls[0].0, "notion-search");
        assert!(calls[1..].iter().all(|(tool, args)| tool == "notion-fetch" && args.get("id").is_some()));
        assert!(!calls.iter().any(|(_, a)| a["id"] == "old" || a["id"] == "db"), "a database and a page known to be old are not opened");
        assert_eq!(calls.len(), 1 + 19, "every page left is opened, up to the cap");

        // More found than are opened.
        let many: Vec<Value> = (0..40).map(|i| json!({ "id": format!("m{i}"), "title": "T" })).collect();
        let fake = Fake { tools: Some(documented()), search: Some(json!({ "structuredContent": { "results": many } })), pages: Vec::new(), calls: RefCell::new(Vec::new()) };
        assert_eq!(recent_pages(&fake, now), Err(NOT_READ), "none of them could be opened");
        assert_eq!(fake.calls.borrow().len(), 1 + MAX_OPENED);
    }

    #[test]
    fn a_failing_search_and_a_list_without_what_is_needed_say_so() {
        let now = crate::jobs::now_ms();
        let with = |tools: Option<Vec<Value>>, search: Option<Value>| Fake { tools, search, pages: Vec::new(), calls: RefCell::new(Vec::new()) };
        // The search did not answer, or said it did not work, or answered with something else.
        assert_eq!(recent_pages(&with(Some(documented()), None), now), Err(NOT_READ));
        assert_eq!(recent_pages(&with(Some(documented()), Some(json!({ "isError": true, "content": [{ "type": "text", "text": "rate limited" }] }))), now), Err(NOT_READ));
        assert_eq!(recent_pages(&with(Some(documented()), Some(json!({ "content": [{ "type": "text", "text": "Nothing to show." }] }))), now), Err(NOT_READ));
        // No read tool in the list: nothing is called.
        let no_fetch: Vec<Value> = documented().into_iter().filter(|t| name_of(t) != "notion-fetch").collect();
        let fake = with(Some(no_fetch), Some(json!({ "structuredContent": { "results": [] } })));
        assert_eq!(recent_pages(&fake, now), Err(NOT_READ));
        assert!(fake.calls.borrow().is_empty());
        // No search tool, and no list at all.
        let no_search: Vec<Value> = documented().into_iter().filter(|t| !name_of(t).contains("search")).collect();
        assert_eq!(recent_pages(&with(Some(no_search), None), now), Err(NOT_READ));
        assert_eq!(recent_pages(&with(None, None), now), Err(NOT_READ));
        // A search that finds nothing is not a failure.
        assert_eq!(recent_pages(&with(Some(documented()), Some(json!({ "structuredContent": { "results": [] } }))), now), Ok(Vec::new()));
    }

    #[test]
    fn a_page_with_no_text_or_no_known_edit_day_is_left_out() {
        let now = crate::jobs::now_ms();
        let results = json!({ "results": [
            { "url": "https://example.test/one", "title": "One" },
            { "url": "https://example.test/two", "title": "Two", "timestamp": iso(now - 2 * DAY) },
            { "url": "https://example.test/three", "title": "Three" },
            { "url": "https://example.test/four", "title": "Four" }
        ] });
        let pages = vec![
            ("https://example.test/one".to_string(), page("One", "   ", now - DAY)),
            // Plain text, no edit day of its own: the day the search gave stands.
            ("https://example.test/two".to_string(), json!({ "content": [{ "type": "text", "text": "Email Rowan the contract on Monday." }] })),
            ("https://example.test/three".to_string(), as_text(json!({ "title": "Three", "text": "Nobody knows when this was edited." }))),
        ];
        let fake = Fake { tools: Some(documented()), search: Some(as_text(results)), pages, calls: RefCell::new(Vec::new()) };
        let got = recent_pages(&fake, now).unwrap();
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!((got[0].title.as_str(), got[0].text.as_str()), ("Two", "Email Rowan the contract on Monday."));
    }
}

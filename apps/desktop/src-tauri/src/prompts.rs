//! Named prompts.
//!
//! Every instruction Jelly sends to a model has a name. The text in this
//! repository is the general version, and it is what runs when you use
//! your own AI. Smart Jelly's cloud may send its own version of a named
//! prompt in place of the general one, which is why the name travels with
//! the text: `<<jelly:NAME>>general text<</jelly>>`.
//!
//! Anything that is not going to the cloud has the marks taken off first
//! (`plain`), so a model never sees them.

use std::sync::OnceLock;

/// A prompt with its name: `named_prompt!("dream_system", "You decide…")`.
/// Works in a `const`.
#[macro_export]
macro_rules! named_prompt {
    ($name:literal, $text:expr) => {
        concat!("<<jelly:", $name, ">>", $text, "<</jelly>>")
    };
}

/// The same for a prompt put together while the app runs. `values` are the
/// pieces filled into the text (a name, a date), sent with the name so the
/// cloud's version can fill in the same pieces.
pub fn named(name: &str, values: &[(&str, &str)], text: &str) -> String {
    let mut mark = format!("<<jelly:{name}");
    for (key, value) in values {
        mark.push('|');
        mark.push_str(key);
        mark.push('=');
        mark.push_str(&escape(value));
    }
    format!("{mark}>>{text}<</jelly>>")
}

/// A value inside a mark may not hold the characters the mark is made of.
fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '%' | '|' | '=' | '<' | '>' | '\n' | '\r' => out.push_str(&format!("%{:02X}", c as u32)),
            _ => out.push(c),
        }
    }
    out
}

fn marks() -> &'static regex::Regex {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"<<jelly:[^>]*>>|<</jelly>>").expect("a fixed pattern"))
}

/// The text with every mark taken off: what a model reads when the request
/// does not go through the cloud.
pub fn plain(text: &str) -> std::borrow::Cow<'_, str> {
    marks().replace_all(text, "")
}

/// A request body as it goes on the wire. The cloud gets the names; anyone
/// else gets plain text. The marks hold no character JSON escapes, so they
/// read the same inside the serialised body.
pub fn wire<T: serde::Serialize>(body: &T, hosted: bool) -> Vec<u8> {
    let json = serde_json::to_string(body).unwrap_or_default();
    if hosted { json.into_bytes() } else { plain(&json).into_owned().into_bytes() }
}

/// Each named block in `text`: (name, the text inside).
#[cfg(test)]
pub(crate) fn blocks(text: &str) -> Vec<(String, String)> {
    let open = regex::Regex::new(r"<<jelly:([^>|]*)[^>]*>>").unwrap();
    let mut out = Vec::new();
    for found in open.captures_iter(text) {
        let whole = found.get(0).unwrap();
        let rest = &text[whole.end()..];
        if let Some(end) = rest.find("<</jelly>>") {
            out.push((found[1].to_string(), rest[..end].to_string()));
        }
    }
    out
}

/// Every named prompt in the app, as (name, text). A prompt built while
/// the app runs is listed as its template, with `{key}` where a value goes.
#[cfg(test)]
pub(crate) fn all() -> Vec<(String, String)> {
    let files: Vec<Vec<String>> = vec![
        crate::agent::named_prompts(),
        crate::agent_context::named_prompts(),
        crate::agent_tools::named_prompts(),
        crate::ask_plan::named_prompts(),
        crate::agents::named_prompts(),
        crate::checkin::named_prompts(),
        crate::brought::named_prompts(),
        crate::ask_route::named_prompts(),
        crate::coding::named_prompts(),
        crate::drafts::named_prompts(),
        crate::commands::named_prompts(),
        crate::coding_memory::named_prompts(),
        crate::dream::named_prompts(),
        crate::job_trust::named_prompts(),
        crate::deliberation::named_prompts(),
        crate::google_sync::named_prompts(),
        crate::initiative::named_prompts(),
        crate::look::named_prompts(),
        crate::meeting_assist::named_prompts(),
        crate::meeting_helper::named_prompts(),
        crate::git_watch::named_prompts(),
        crate::job_care::named_prompts(),
        crate::local_agents::named_prompts(),
        crate::local_routines::named_prompts(),
        crate::local_runner::named_prompts(),
        crate::key_agent::named_prompts(),
        crate::local_browser::named_prompts(),
        crate::local_edits::named_prompts(),
        crate::local_images::named_prompts(),
        crate::local_coding::named_prompts(),
        crate::local_skills::named_prompts(),
        crate::next_step::named_prompts(),
        crate::job_context::named_prompts(),
        crate::phone::named_prompts(),
        crate::prep_research::named_prompts(),
        crate::meeting_brief::named_prompts(),
        crate::note_change::named_prompts(),
        crate::person_card::named_prompts(),
        crate::picker::named_prompts(),
        crate::procedural::named_prompts(),
        crate::skills::named_prompts(),
        crate::quick_note::named_prompts(),
        crate::persona::named_prompts(),
        crate::portrait::named_prompts(),
        crate::product::named_prompts(),
        crate::second_search::named_prompts(),
        crate::screen_look::named_prompts(),
        crate::situation::named_prompts(),
        crate::tasks::named_prompts(),
        crate::vocab::named_prompts(),
        crate::task_help::named_prompts(),
        crate::typesafe::named_prompts(),
        crate::your_voice::named_prompts(),
        crate::watches::named_prompts(),
        crate::work_lessons::named_prompts(),
        crate::work_briefs::named_prompts(),
    ];
    files.iter().flatten().flat_map(|text| blocks(text)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = named_prompt!("one", "Say hello.");

    #[test]
    fn a_named_prompt_reads_plain_without_its_marks() {
        assert_eq!(ONE, "<<jelly:one>>Say hello.<</jelly>>");
        assert_eq!(plain(ONE), "Say hello.");
        let two = format!("{ONE}\n\n{}", named("two", &[("who", "A|B <x>")], "Hello A|B <x>."));
        assert_eq!(plain(&two), "Say hello.\n\nHello A|B <x>.");
        assert_eq!(blocks(&two), vec![("one".to_string(), "Say hello.".to_string()), ("two".to_string(), "Hello A|B <x>.".to_string())]);
    }

    #[test]
    fn the_wire_keeps_names_only_for_the_cloud() {
        let body = serde_json::json!({ "messages": [{ "role": "system", "content": ONE }] });
        assert!(String::from_utf8(wire(&body, true)).unwrap().contains("<<jelly:one>>"));
        let direct = String::from_utf8(wire(&body, false)).unwrap();
        assert!(!direct.contains("jelly:") && direct.contains("Say hello."));
    }

    #[test]
    fn every_prompt_has_one_name_and_some_text() {
        let all = all();
        assert!(all.len() > 150, "the registry lost prompts: {}", all.len());
        let mut seen = std::collections::HashMap::new();
        for (name, text) in &all {
            assert!(name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.'), "bad name {name}");
            assert!(!text.trim().is_empty(), "{name} is empty");
            assert!(!text.contains("<<jelly:"), "{name} has a name inside a name");
            if let Some(other) = seen.insert(name.clone(), text.clone()) {
                assert_eq!(&other, text, "two different prompts are both called {name}");
            }
        }
    }

    /// Writes every named prompt to the file in JELLY_PROMPTS_OUT, as JSON.
    #[test]
    #[ignore]
    fn write_named_prompts() {
        let out = std::env::var("JELLY_PROMPTS_OUT").expect("set JELLY_PROMPTS_OUT");
        let map: std::collections::BTreeMap<String, String> = all().into_iter().collect();
        std::fs::write(&out, serde_json::to_string_pretty(&map).unwrap()).unwrap();
        println!("{} prompts written to {out}", map.len());
    }

    /// Writes every tool description the app can send a model to the file in
    /// JELLY_TOOLS_OUT, as `{name: {description, params: {name: description}}}`.
    /// The cloud replaces descriptions by tool name, so they carry no marks.
    /// A name whose text differs in a second list is keyed `name@list`
    /// (`@voice`, `@phone`, `@meeting_prep`). JELLY_TOOLS_KEYS may name an
    /// earlier output: its `name@list` keys are written again even where the
    /// two texts are now the same, so both files hold the same keys.
    #[test]
    #[ignore]
    fn write_tool_descriptions() {
        use serde_json::{json, Map, Value};
        let out = std::env::var("JELLY_TOOLS_OUT").expect("set JELLY_TOOLS_OUT");
        let keep: Vec<String> = std::env::var("JELLY_TOOLS_KEYS")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| serde_json::from_str::<Map<String, Value>>(&t).ok())
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        let flags = |studio: bool, google: bool, agents: bool| {
            let s = crate::storage::Storage::in_memory_for_tests();
            s.set_string_setting("admin_features", &json!({ "screen_studio": studio, "google_apps": google, "agents": agents }).to_string());
            s
        };
        let typed = |s: &crate::storage::Storage| -> Vec<Value> {
            let mut all = crate::memory_tools::schemas_for(s);
            all.extend(crate::memory_tools::starting_tools(s));
            all.extend(crate::memory_tools::answer_tools(s, false));
            all.extend(crate::memory_tools::answer_tools(s, true));
            all
        };
        let on = flags(true, true, true);
        let mut lists: Vec<(&str, Vec<Value>)> = vec![("", typed(&on)), ("", crate::memory_tools::schemas().to_vec()), ("meeting_prep", crate::prep_research::tool_schemas_for_tests())];
        lists.extend(crate::agent::tool_lists_for_tests(&on));
        // With a switch off the lists only lose tools (and `more_tools`
        // names fewer groups): anything new there is written, nothing else.
        let mut reduced: Vec<Value> = Vec::new();
        for (studio, google, agents) in [(false, true, true), (true, false, true), (true, true, false), (false, false, false)] {
            let s = flags(studio, google, agents);
            reduced.extend(typed(&s));
            reduced.extend(crate::agent::tool_lists_for_tests(&s).into_iter().flat_map(|(_, l)| l));
        }
        reduced.extend(typed(&crate::storage::Storage::in_memory_for_tests()));

        let entry = |tool: &Value| -> Option<(String, Value)> {
            let f = tool.get("function").unwrap_or(tool);
            let name = f.get("name")?.as_str()?.to_string();
            let params: Map<String, Value> = f
                .pointer("/parameters/properties")
                .and_then(|p| p.as_object())
                .map(|p| p.iter().filter_map(|(k, v)| Some((k.clone(), json!(v.get("description")?.as_str()?)))).collect())
                .unwrap_or_default();
            Some((name, json!({ "description": f.get("description").and_then(|d| d.as_str()).unwrap_or(""), "params": params })))
        };
        let mut map: std::collections::BTreeMap<String, Value> = Default::default();
        for (list, tools) in &lists {
            for (name, e) in tools.iter().filter_map(entry) {
                let own = format!("{name}@{list}");
                let same = [name.clone(), format!("{name}@voice")].iter().any(|k| map.get(k) == Some(&e));
                if !map.contains_key(&name) {
                    map.insert(name, e);
                } else if !same || (keep.contains(&own) && !map.contains_key(&own)) {
                    assert!(!list.is_empty(), "{name} has two texts in the typed lists");
                    if let Some(other) = map.insert(own.clone(), e.clone()) {
                        assert_eq!(other, e, "{own} has two texts");
                    }
                }
            }
        }
        for (name, e) in reduced.iter().filter_map(entry) {
            map.entry(name).or_insert(e);
        }
        let chars: usize = map
            .values()
            .map(|e| e["description"].as_str().map_or(0, |d| d.chars().count()) + e["params"].as_object().map_or(0, |p| p.values().map(|d| d.as_str().map_or(0, |d| d.chars().count())).sum()))
            .sum();
        std::fs::write(&out, serde_json::to_string_pretty(&map).unwrap()).unwrap();
        println!("{} tools, {chars} characters of descriptions written to {out}", map.len());
    }
}

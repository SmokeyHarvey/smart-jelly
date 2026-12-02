//! The context pack: what goes with every piece of work Jelly hands over,
//! so every hand-over has the shared memory and nobody has to explain
//! themselves again.
//!
//! One pack, built the same way for every hand-over (an agent asked from
//! Ask Jelly, Talk or the phone, Dream handing a loop to an agent, an
//! agent's job asking what memory knows): who they are, the task as it came
//! and their own words, the people in it, what they know of how the work is
//! done (picked by the model from the whole library), and what earlier
//! attempts on it came to. Most important first, cut to its cap.

use crate::storage::Storage;

/// The most a pack adds to a hand-over.
pub const CAP: usize = 6_000;

/// What is being handed over.
#[derive(Clone, Debug, Default)]
pub struct Handover {
    /// The work, as it is being handed over.
    pub work: String,
    /// The person's own words that asked for it, when there are any.
    pub said: String,
    /// The open loop it is for.
    pub loop_id: Option<String>,
    /// The agent it goes to.
    pub agent_id: Option<String>,
}

/// The parts, before they are cut to fit. Pure inputs for `render`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parts {
    pub about: String,
    pub task: String,
    pub said: String,
    pub people: Vec<String>,
    pub picked: String,
    pub earlier: Vec<String>,
}

fn clip(s: &str, n: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut out: String = s.chars().take(n).collect();
    out.push('…');
    out
}

/// The pack's text, at most `cap` characters, whole parts first. Pure.
pub fn render(p: &Parts, cap: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !p.task.trim().is_empty() {
        parts.push(format!("THE TASK, AS IT CAME:\n{}", p.task.trim()));
    }
    if !p.said.trim().is_empty() {
        parts.push(format!("WHAT THEY SAID WHEN THEY ASKED (their own words; the request above is a reading of them):\n{}", clip(&p.said, 2_000)));
    }
    if !p.picked.trim().is_empty() {
        parts.push(p.picked.trim().to_string());
    }
    if !p.people.is_empty() {
        parts.push(format!("THE PEOPLE IN IT:\n{}", p.people.join("\n")));
    }
    if !p.earlier.is_empty() {
        parts.push(format!("EARLIER WORK ON THIS (build on it; don't redo what they turned down):\n{}", p.earlier.join("\n")));
    }
    if !p.about.trim().is_empty() {
        parts.push(format!("WHO THEY ARE:\n{}", clip(&p.about, 1_500)));
    }
    if parts.is_empty() {
        return String::new();
    }
    let mut out = String::from("WHAT JELLY KNOWS FOR THIS (from the person's memory: use it, so they never have to explain it again; never recite it):");
    for part in parts {
        let room = cap.saturating_sub(out.chars().count() + 2);
        if room < 120 {
            break;
        }
        out.push_str("\n\n");
        // The cut mark counts too.
        out.push_str(&clip(&part, room.saturating_sub(1)));
    }
    crate::scrub::for_model(&out)
}

/// The task's own line: what it is, who with, where it came from, and how
/// it was said.
pub fn task_line(t: &crate::storage::Task) -> String {
    let mut line = format!("\"{}\"", t.description.trim());
    if let Some(c) = t.contact.as_deref().filter(|c| !c.trim().is_empty()) {
        line.push_str(&format!(", with {}", c.trim()));
    }
    if !t.source_app_name.trim().is_empty() {
        line.push_str(&format!(", from {}", t.source_app_name.trim()));
    }
    if let Some(d) = t.deadline_label.as_deref().filter(|d| !d.trim().is_empty()) {
        line.push_str(&format!(", due {}", d.trim()));
    }
    let said = t.source_line.clone().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| t.source_snippet.clone());
    if !said.trim().is_empty() && said.trim() != t.description.trim() {
        line.push_str(&format!(". As it was said: \"{}\"", clip(&said, 800)));
    }
    line
}

/// People the work names, by the names Jelly knows them by, with their
/// card. The task's contact first.
pub(crate) fn people(storage: &Storage, work: &str, contact: Option<&str>) -> Vec<String> {
    let mut ids: Vec<(String, String)> = Vec::new();
    if let Some(c) = contact.filter(|c| !c.trim().is_empty()) {
        if let Some(id) = storage.find_person_by_name(c.trim()) {
            ids.push((id, c.trim().to_string()));
        }
    }
    let lower = work.to_lowercase();
    for p in storage.list_people_you_know() {
        let name = p.display_name.trim();
        if ids.len() >= 4 || name.chars().count() < 3 || ids.iter().any(|(id, _)| *id == p.person_id) {
            continue;
        }
        let first = name.split_whitespace().next().unwrap_or(name).to_lowercase();
        let named = lower.contains(&name.to_lowercase())
            || (first.chars().count() >= 4 && lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == first));
        if named {
            ids.push((p.person_id.clone(), name.to_string()));
        }
    }
    ids.into_iter()
        .filter_map(|(id, name)| storage.person_card(&id).map(|(card, _)| format!("- {name}: {}", clip(&card, 600))))
        .collect()
}

/// The pack for one hand-over. Reads storage, asks the picker (no lock is
/// held while it thinks), and renders. Run off the UI's thread.
pub fn build(storage: &Storage, h: &Handover, cap: usize) -> String {
    let started = std::time::Instant::now();
    let task = h.loop_id.as_deref().and_then(|id| storage.get_task(id));
    let mut p = Parts { about: crate::profile::about_block(storage), said: h.said.clone(), ..Default::default() };
    if let Some(t) = &task {
        p.task = task_line(t);
    }
    p.people = people(storage, &format!("{}\n{}", h.work, h.said), task.as_ref().and_then(|t| t.contact.as_deref()));
    let work = format!("{}{}", h.work.trim(), task.as_ref().map(|t| format!("\nFor the to-do: {}", t.description)).unwrap_or_default());
    p.picked = crate::picker::pick(storage, &work, cap / 2, "handover").block;
    p.earlier = crate::coding::history_for(h.loop_id.as_deref(), h.agent_id.as_deref().unwrap_or(""), &h.work, "");
    let out = render(&p, cap);
    println!("[pack] {} chars for \"{}\" in {} ms", out.chars().count(), clip(&h.work, 60), started.elapsed().as_millis());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pack_leads_with_the_task_and_their_words_and_fits_its_cap() {
        let p = Parts {
            about: "Nishant builds Smart Jelly. ".repeat(200),
            task: "\"Reply to Rowan about pricing\", with Rowan, from Gmail. As it was said: \"can you send the new prices by Friday?\"".into(),
            said: "Rowan needs the pricing, send him the 2.0 plans".into(),
            people: vec!["- Rowan: Runs growth at a partner studio; writes short.".into()],
            picked: "WHAT JELLY KNOWS THAT BEARS ON THIS (...):\n\nHow they work:\n- Short replies, no greeting".into(),
            earlier: vec!["- 26 Nov: a draft was turned down (too long).".into()],
        };
        let out = render(&p, 6_000);
        let at = |s: &str| out.find(s).unwrap_or_else(|| panic!("{s} missing"));
        assert!(at("THE TASK, AS IT CAME") < at("WHAT THEY SAID WHEN THEY ASKED"));
        assert!(at("WHAT THEY SAID WHEN THEY ASKED") < at("Short replies, no greeting"));
        assert!(at("THE PEOPLE IN IT") < at("EARLIER WORK ON THIS"));
        assert!(at("EARLIER WORK ON THIS") < at("WHO THEY ARE"));
        assert!(out.chars().count() <= 6_000);
        let small = render(&p, 700);
        assert!(small.chars().count() <= 702, "{}", small.chars().count());
        assert!(small.contains("Reply to Rowan about pricing"), "the task survives a small cap");
        assert!(render(&Parts::default(), 6_000).is_empty());
    }

    #[test]
    fn a_task_line_keeps_who_where_when_and_how_it_was_said() {
        let storage = Storage::in_memory_for_tests();
        let t = storage.insert_task("Send Sinead the pricing sheet", None, None, "Gmail", None, "Can you send me the pricing sheet by Friday?", None, Some("Friday"), "high", None);
        let line = task_line(&storage.get_task(&t.id).unwrap());
        assert!(line.contains("Send Sinead the pricing sheet") && line.contains("from Gmail") && line.contains("due Friday") && line.contains("by Friday?"), "{line}");
    }

    #[test]
    fn a_pack_built_from_memory_carries_the_task_and_their_words() {
        let storage = Storage::in_memory_for_tests();
        let t = storage.insert_task("Send Sinead the pricing sheet", None, None, "Gmail", None, "Can you send me the pricing sheet by Friday?", None, None, "high", None);
        let out = build(&storage, &Handover { work: "Draft the pricing sheet email to Sinead".into(), said: "send Sinead the new sheet, keep it short".into(), loop_id: Some(t.id.clone()), agent_id: None }, CAP);
        assert!(out.contains("Send Sinead the pricing sheet") && out.contains("keep it short"), "{out}");
        assert!(out.chars().count() <= CAP);
    }
}

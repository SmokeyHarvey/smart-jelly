//! What was decided about the person's work, from the coding apps they
//! connected, so Jelly works from what is true now and not from an older
//! page that later decisions replaced.
//!
//! Each row is dated, sourced evidence: a decision the model read out of a
//! Claude Code or Codex conversation, one a connected app handed Jelly
//! with `tell_jelly`, or one of the app's own memory files. It is data
//! about the person's work, never an instruction. Each row is its own
//! entry in the memory index (kind "decision"), so search finds it, and
//! the work briefs (`work_briefs.rs`) read it as evidence of what is true
//! now. The current-state part of each brief is in the index too (kind
//! "brief"), so a search about a project finds its page.

use super::{index_hash, NoteHit, PendingNote, Storage};
use rusqlite::{params, Connection};

/// One memory file or decision is kept up to this long.
pub const DECISION_MAX_CHARS: usize = 4_000;

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS work_decisions (
             id           TEXT PRIMARY KEY,
             kind         TEXT NOT NULL DEFAULT 'decision',
             source       TEXT NOT NULL,
             project      TEXT NOT NULL DEFAULT '',
             said_at      INTEGER NOT NULL,
             text         TEXT NOT NULL,
             origin_ref   TEXT NOT NULL DEFAULT '',
             created_at   INTEGER NOT NULL,
             indexed_hash TEXT
         );
         CREATE INDEX IF NOT EXISTS work_decisions_at ON work_decisions (said_at);",
    );
}

/// One piece of dated evidence about the work.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkDecision {
    pub id: String,
    /// "decision" (said or agreed in a conversation) | "memory" (a coding
    /// app's own memory file about the person or project).
    pub kind: String,
    /// The app it came from, as people name it ("Claude Code", "Codex").
    pub source: String,
    /// The project or folder it is about, as the source named it.
    pub project: String,
    pub said_at: i64,
    pub text: String,
    /// Where it was read (a file and line, or "told"), for finding it again.
    pub origin_ref: String,
}

impl WorkDecision {
    /// The id a row is kept under: the same evidence read twice is one row.
    pub fn id_for(source: &str, origin_ref: &str, text: &str) -> String {
        format!("d{}", index_hash(&format!("{source}\n{origin_ref}\n{text}")))
    }
}

impl Storage {
    /// Keeps a decision. A memory file is kept by its path, its text
    /// replaced when the file changed. Returns true when something new was
    /// kept or changed.
    pub fn add_work_decision(&self, d: &WorkDecision, now_ms: i64) -> bool {
        let text: String = d.text.trim().chars().take(DECISION_MAX_CHARS).collect();
        if text.is_empty() {
            return false;
        }
        let id = if d.id.is_empty() { WorkDecision::id_for(&d.source, &d.origin_ref, &text) } else { d.id.clone() };
        let conn = self.conn.lock().unwrap();
        let same: Option<String> = conn.query_row("SELECT text FROM work_decisions WHERE id = ?1", [&id], |r| r.get(0)).ok();
        if same.as_deref() == Some(text.as_str()) {
            return false;
        }
        conn.execute(
            "INSERT INTO work_decisions (id, kind, source, project, said_at, text, origin_ref, created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(id) DO UPDATE SET kind=excluded.kind, source=excluded.source, project=excluded.project,
               said_at=excluded.said_at, text=excluded.text, origin_ref=excluded.origin_ref, created_at=excluded.created_at,
               indexed_hash=NULL",
            params![id, if d.kind.is_empty() { "decision" } else { d.kind.as_str() }, d.source, d.project, d.said_at, text, d.origin_ref, now_ms],
        )
        .is_ok()
    }

    pub fn get_work_decision(&self, id: &str) -> Option<WorkDecision> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, kind, source, project, said_at, text, origin_ref FROM work_decisions WHERE id = ?1",
            [id],
            |r| Ok(WorkDecision { id: r.get(0)?, kind: r.get(1)?, source: r.get(2)?, project: r.get(3)?, said_at: r.get(4)?, text: r.get(5)?, origin_ref: r.get(6)? }),
        )
        .ok()
    }

    /// When the newest decision was kept: a pass of the briefs may run
    /// sooner once one arrives.
    pub fn latest_work_decision_at(&self) -> i64 {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT COALESCE(MAX(created_at), 0) FROM work_decisions", [], |r| r.get(0)).unwrap_or(0)
    }

    pub(super) fn pending_decision_index(conn: &Connection, out: &mut Vec<PendingNote>) {
        let Ok(mut st) = conn.prepare("SELECT id, source, project, text, indexed_hash FROM work_decisions ORDER BY said_at DESC LIMIT 400") else { return };
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?)));
        for (id, source, project, text, stored) in rows.into_iter().flatten().flatten() {
            let text = format!("{}\n{}", decision_title(&source, &project), text.trim());
            let hash = index_hash(&text);
            if stored.as_deref() != Some(hash.as_str()) {
                out.push(PendingNote { kind: "decision", id, text, hash });
            }
        }
    }

    /// The current-state page of each active piece of work, for the index.
    pub(super) fn pending_brief_index(conn: &Connection, out: &mut Vec<PendingNote>) {
        let Ok(mut st) = conn.prepare("SELECT id, title, brief, indexed_hash FROM workstreams WHERE status = 'active' AND brief IS NOT NULL AND brief <> '' ORDER BY last_seen_at DESC LIMIT 120") else { return };
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?)));
        for (id, title, brief, stored) in rows.into_iter().flatten().flatten() {
            let text = format!("{}\n{}", title.trim(), page_head(&brief, 2_400));
            let hash = index_hash(&text);
            if stored.as_deref() != Some(hash.as_str()) {
                out.push(PendingNote { kind: "brief", id, text, hash });
            }
        }
    }

    pub(super) fn decision_note_hit(&self, id: &str) -> Option<NoteHit> {
        let d = self.get_work_decision(id)?;
        let title = if d.kind == "memory" { format!("{} memory file, {}", d.source, if d.project.is_empty() { "their work" } else { d.project.as_str() }) } else { decision_title(&d.source, &d.project) };
        Some(NoteHit { kind: "decision".into(), id: id.into(), title, body: d.text, with: Vec::new(), at: d.said_at })
    }

    pub(super) fn brief_note_hit(&self, id: &str) -> Option<NoteHit> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT title, brief, COALESCE(brief_at, last_seen_at) FROM workstreams WHERE id = ?1 AND status = 'active' AND brief IS NOT NULL AND brief <> ''",
            [id],
            |r| {
                let brief: String = r.get(1)?;
                Ok(NoteHit { kind: "brief".into(), id: id.into(), title: r.get(0)?, body: page_head(&brief, 2_400), with: Vec::new(), at: r.get(2)? })
            },
        )
        .ok()
    }
}

/// "Decided in Claude Code, Smart Jelly".
pub fn decision_title(source: &str, project: &str) -> String {
    if project.trim().is_empty() {
        format!("Decided in {}", source.trim())
    } else {
        format!("Decided in {}, {}", source.trim(), project.trim())
    }
}

/// A brief's opening, where its current state is, at most `max` characters.
pub fn page_head(brief: &str, max: usize) -> String {
    let b = brief.trim();
    if b.chars().count() <= max {
        return b.to_string();
    }
    let head: String = b.chars().take(max).collect();
    match head.rfind('\n') {
        Some(i) if i > max / 2 => head[..i].to_string(),
        _ => head,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_decision_is_kept_once_indexed_and_found_as_what_it_is() {
        let s = Storage::in_memory_for_tests();
        let d = WorkDecision { kind: "decision".into(), source: "Claude Code".into(), project: "Acme app".into(), said_at: 1_795_000_000_000, text: "The pitch is now: the assistant that finishes your to-dos.".into(), origin_ref: "told".into(), ..Default::default() };
        assert!(s.add_work_decision(&d, 5));
        assert!(!s.add_work_decision(&d, 6), "the same evidence twice is one row");
        let pending: Vec<PendingNote> = s.notes_needing_index(50).into_iter().filter(|p| p.kind == "decision").collect();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].text.starts_with("Decided in Claude Code, Acme app\n"));
        s.mark_note_indexed("decision", &pending[0].id, &pending[0].hash);
        assert!(s.notes_needing_index(50).iter().all(|p| p.kind != "decision"), "indexed once");
        let hit = s.note_hit("decision", &pending[0].id).unwrap();
        assert_eq!(hit.at, 1_795_000_000_000);
        assert!(hit.body.contains("finishes your to-dos"));
        assert_eq!(s.latest_work_decision_at(), 5);
    }

    #[test]
    fn a_written_brief_is_indexed_as_the_works_current_page() {
        let s = Storage::in_memory_for_tests();
        let id = s.find_or_create_workstream("Acme launch", 10);
        assert!(s.notes_needing_index(50).iter().all(|p| p.kind != "brief"), "no brief, nothing to index");
        s.set_workstream_brief(&id, "## What is true now (as of 23 Nov 2026)\n\n- What it is: the launch.\n", "h", "The launch.", 20);
        let p: Vec<PendingNote> = s.notes_needing_index(50).into_iter().filter(|p| p.kind == "brief").collect();
        assert_eq!(p.len(), 1);
        s.mark_note_indexed("brief", &p[0].id, &p[0].hash);
        assert!(s.notes_needing_index(50).iter().all(|p| p.kind != "brief"));
        let hit = s.note_hit("brief", &id).unwrap();
        assert!(hit.body.starts_with("## What is true now") && hit.title == "Acme launch" && hit.at == 20);
    }
}

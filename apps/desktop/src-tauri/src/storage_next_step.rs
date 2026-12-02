//! Every next step Jelly weighed (`next_step.rs`), so only accurate
//! follow-ups appear: the offer shown, or that
//! nothing was worth offering, for each moment (an answer, the brief, a
//! call's notes, a call's prep), and what the reader did with it. What they
//! did is the per-reader learning: an offer turned down for someone isn't
//! made again for a while, and a kind of offer they keep turning down
//! stops.

use super::Storage;
use rusqlite::{params, Connection, OptionalExtension};

pub(super) fn create_tables(conn: &Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS offer_log (
             id          TEXT PRIMARY KEY,
             moment      TEXT NOT NULL,
             key         TEXT NOT NULL,
             kind        TEXT NOT NULL DEFAULT '',
             person      TEXT,
             offer       TEXT,
             state       TEXT NOT NULL,
             created_at  INTEGER NOT NULL,
             decided_at  INTEGER,
             UNIQUE (moment, key)
         );
         CREATE INDEX IF NOT EXISTS offer_log_decided ON offer_log(state, decided_at);",
    );
}

/// One decision the reader made on an offer.
#[derive(Debug, Clone, PartialEq)]
pub struct OfferDecision {
    pub kind: String,
    pub person: Option<String>,
    /// "taken" | "dismissed"
    pub state: String,
    pub question: String,
    pub at: i64,
}

impl Storage {
    /// What was weighed for this moment before: the state ("shown",
    /// "none", "taken", "dismissed"), the offer when there was one, and
    /// when.
    pub fn offer_logged(&self, moment: &str, key: &str) -> Option<(String, Option<crate::offers::Offer>, i64)> {
        let conn = self.conn.lock().unwrap();
        conn.query_row("SELECT state, offer, created_at FROM offer_log WHERE moment = ?1 AND key = ?2", params![moment, key], |r| {
            let offer: Option<String> = r.get(1)?;
            Ok((r.get::<_, String>(0)?, offer.and_then(|o| serde_json::from_str(&o).ok()), r.get::<_, i64>(2)?))
        })
        .optional()
        .ok()
        .flatten()
    }

    /// Keeps what was weighed for a moment: the offer (state "shown"), or
    /// `None` for "nothing worth offering" (state "none"). Weighing the
    /// same moment again replaces it.
    pub fn log_offer(&self, moment: &str, key: &str, offer: Option<&crate::offers::Offer>, now: i64) {
        let conn = self.conn.lock().unwrap();
        let (id, kind, person, json, state) = match offer {
            Some(o) => (o.id.clone(), o.kind.clone(), o.person.clone(), serde_json::to_string(o).ok(), "shown"),
            None => (uuid::Uuid::new_v4().to_string(), String::new(), None, None, "none"),
        };
        let _ = conn.execute(
            "INSERT INTO offer_log (id, moment, key, kind, person, offer, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(moment, key) DO UPDATE SET id = ?1, kind = ?4, person = ?5, offer = ?6, state = ?7, created_at = ?8, decided_at = NULL",
            params![id, moment, key, kind, person, json, state, now],
        );
    }

    /// The reader took the offer or put it away. Only a shown offer can be
    /// decided, once.
    pub fn decide_offer(&self, id: &str, state: &str, now: i64) -> bool {
        let state = if state == "taken" { "taken" } else { "dismissed" };
        let conn = self.conn.lock().unwrap();
        conn.execute("UPDATE offer_log SET state = ?2, decided_at = ?3 WHERE id = ?1 AND state = 'shown'", params![id, state, now]).map(|n| n > 0).unwrap_or(false)
    }

    /// Every decision since `since`, newest first.
    pub fn offer_decisions(&self, since: i64) -> Vec<OfferDecision> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut st) = conn.prepare(
            "SELECT kind, person, state, offer, decided_at FROM offer_log WHERE state IN ('taken', 'dismissed') AND decided_at >= ?1 ORDER BY decided_at DESC LIMIT 500",
        ) else {
            return Vec::new();
        };
        st.query_map(params![since], |r| {
            let offer: Option<String> = r.get(3)?;
            let question = offer
                .and_then(|o| serde_json::from_str::<crate::offers::Offer>(&o).ok())
                .map(|o| o.question)
                .unwrap_or_default();
            Ok(OfferDecision { kind: r.get(0)?, person: r.get(1)?, state: r.get(2)?, question, at: r.get(4)? })
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::offers::{Offer, OfferChoice};

    fn offer(id: &str, kind: &str, person: &str) -> Offer {
        Offer {
            id: id.into(),
            kind: kind.into(),
            person: Some(person.into()),
            moment: "answer".into(),
            why: "w".into(),
            question: "Draft it?".into(),
            choices: vec![OfferChoice { label: "Draft it".into(), ask: Some("Draft it".into()), ..Default::default() }],
        }
    }

    #[test]
    fn an_offer_is_decided_once_and_counts_as_feedback() {
        let s = Storage::in_memory_for_tests();
        s.log_offer("answer", "c1:3", Some(&offer("o1", "email", "Harsh")), 1_000);
        assert_eq!(s.offer_logged("answer", "c1:3").unwrap().0, "shown");
        assert!(s.decide_offer("o1", "dismissed", 2_000));
        assert!(!s.decide_offer("o1", "taken", 3_000), "decided once");
        let d = s.offer_decisions(0);
        assert_eq!(d.len(), 1);
        assert_eq!((d[0].kind.as_str(), d[0].person.as_deref(), d[0].state.as_str()), ("email", Some("Harsh"), "dismissed"));
        // Nothing worth offering is kept too, so the moment isn't weighed again.
        s.log_offer("meeting_notes", "m1", None, 4_000);
        let (state, o, _) = s.offer_logged("meeting_notes", "m1").unwrap();
        assert_eq!(state, "none");
        assert!(o.is_none());
    }
}

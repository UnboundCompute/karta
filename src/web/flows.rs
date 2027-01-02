//! The flows of the person whose chat is open, and which of their messages ask something.
//!
//! Each answer is about one person, and each change is checked against the person it is made
//! for. So nobody can see or change what belongs to another.

use rusqlite::params;
use serde_json::{Value as Json, json};

use super::Site;
use super::answer::{Answer, refuse};
use crate::adapters::lock;
use crate::ai::Shape;
use crate::command::change_of;
use crate::store::{EngineError, unjson};
use crate::work::done_and_open;

/// More than this on a page help nobody.
const MOST: i64 = 50;

pub(super) struct About {
    pub flows: Vec<Json>,
    /// The messages that can be answered with a button.
    pub asks: Vec<i64>,
    /// The messages that ask about the things of a list, with the numbers of those that are
    /// answered and of those that are not.
    pub lists: Vec<Json>,
}

impl Site {
    /// What is open for a person.
    pub(super) fn flows(&self, id: i64, name: &str) -> Result<About, EngineError> {
        let (flows, asks) = {
            let conn = lock(&self.engine);
            let mut stmt = conn.prepare_cached(
                "SELECT id, name, step, state FROM karta_flows
                 WHERE person = ?1 AND state IN ('open','paused','gone') ORDER BY id LIMIT ?2",
            )?;
            let flows = stmt.query_map(params![name, MOST], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "name": r.get::<_, String>(1)?,
                    "step": r.get::<_, String>(2)?,
                    "state": r.get::<_, String>(3)?,
                }))
            })?;
            let flows: Vec<Json> = flows.collect::<Result<_, _>>()?;
            let mut stmt = conn.prepare_cached(
                "SELECT a.key, q.shape, q.items, q.parts FROM karta_asked s
                 JOIN karta_questions q ON q.id = s.question AND q.state = 'open'
                 JOIN karta_actions a ON a.id = s.action
                 WHERE s.person = ?1 AND NOT s.lost AND NOT q.talk
                 ORDER BY q.id DESC LIMIT ?2",
            )?;
            let asks = stmt.query_map(params![name, MOST], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?;
            let asks: Vec<(String, String, Option<usize>, String)> =
                asks.collect::<Result<_, _>>()?;
            (flows, asks)
        };
        let (mut buttons, mut lists) = (Vec::new(), Vec::new());
        for (key, shape, items, parts) in asks {
            if items.is_none() && unjson::<Shape>(&shape)? != Shape::Bool {
                continue;
            }
            let Some(seq) = self.chat.seq_of(id, &key)? else {
                continue;
            };
            match items {
                Some(items) => {
                    let (done, open) = done_and_open(items, &unjson::<Vec<_>>(&parts)?);
                    lists.push(json!({ "seq": seq, "done": done, "open": open }));
                }
                None => buttons.push(seq),
            }
        }
        Ok(About {
            flows,
            asks: buttons,
            lists,
        })
    }

    pub(super) fn change_flow(&self, person: i64, flow: i64, what: &str) -> Result<(), Answer> {
        let change = match what {
            "pause" | "resume" | "cancel" => change_of(what),
            _ => None,
        };
        let change = change.ok_or_else(|| refuse(400, "A flow cannot do that"))?;
        let none = || refuse(404, "This person has no such flow");
        let name = self.chat.member(person)?.ok_or_else(none)?;
        let theirs: bool = lock(&self.engine)
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM karta_flows WHERE id = ?1 AND person = ?2)",
            )
            .and_then(|mut s| s.query_row(params![flow, name], |r| r.get(0)))
            .map_err(EngineError::from)?;
        if !theirs {
            return Err(none());
        }
        self.door
            .change_flow(flow, change)?
            .map_err(|why| refuse(409, why))
    }
}

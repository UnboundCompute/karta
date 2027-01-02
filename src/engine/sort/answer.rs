//! Gives an answer to the question that it belongs to, or asks again.

use super::super::events::{Event, end_event};
use super::super::{Engine, Res};
use super::choose::OTHER;
use crate::ai::heard;
use crate::store::{Fault, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Asked, Desk};

/// A question, if it is still open, and what the message says to it: `OTHER`, `unclear` with the
/// words to ask again, or `answer`.
pub(super) type Said<'a> = (Option<&'a Asked>, &'a str, Option<&'a Value>);

impl Engine {
    pub(super) fn take_answer(&self, e: &Event, text: &str, q: &Asked, v: Value) -> Res<()> {
        self.take_all(e, text, &[(Some(q), "answer", Some(&v))])
    }

    pub(super) fn take_unclear(&self, e: &Event, text: &str, q: &Asked) -> Res<()> {
        self.take_all(e, text, &[(Some(q), "unclear", None)])
    }

    pub(super) fn take_all(&self, e: &Event, text: &str, all: &[Said]) -> Res<()> {
        if all.iter().all(|(_, what, _)| *what == OTHER) {
            return self.belongs_nowhere(e);
        }
        self.write("an answer", |desk| {
            let mut told = e.agent.into_iter().collect::<Vec<_>>();
            for (q, what, v) in all {
                let Some(q) = q else { continue };
                match (*what, v) {
                    ("answer", Some(v)) => self.answered(desk, e, q, v)?,
                    ("unclear", v) => self.unclear(desk, e, q, *v)?,
                    _ => continue,
                }
                // The agent that asked must know what was said, also if another one heard it.
                if !told.contains(&q.agent) {
                    heard(desk, q.agent, &e.sender, text, e.seq)?;
                    told.push(q.agent);
                }
            }
            desk.tx
                .prepare_cached("UPDATE karta_events SET handled = 1 WHERE seq = ?1")?
                .execute([e.seq])?;
            end_event(desk, e.seq, "answer")
        })
    }

    fn answered(&self, desk: &Desk, e: &Event, q: &Asked, v: &Value) -> Res<()> {
        let Some(items) = q.items else {
            return desk.end_question(q, Some(&e.sender), Value::variant("Done", Some(v.clone())));
        };
        let mut parts = q.parts.clone();
        let Value::List(given) = v else { return Ok(()) };
        for one in given {
            let (Some(Value::Int(n)), Some(v)) = (one.field("number"), one.field("answer")) else {
                continue;
            };
            let Some(n) = usize::try_from(*n).ok().filter(|n| (1..=items).contains(n)) else {
                continue;
            };
            // Somebody may change their mind before all is answered.
            parts.retain(|(m, _)| *m != n);
            parts.push((n, v.clone()));
        }
        parts.sort_by_key(|(n, _)| *n);
        if parts.len() < items {
            return desk.save_parts(q.id, &parts);
        }
        let all = Value::List(parts.into_iter().map(|(_, v)| v).collect());
        desk.end_question(q, Some(&e.sender), Value::variant("Done", Some(all)))
    }

    /// Puts the question to the person again, as often as its `tries` allow.
    fn unclear(&self, desk: &Desk, e: &Event, q: &Asked, words: Option<&Value>) -> Res<()> {
        if !desk.may_ask_again(q)? {
            let why = format!("{} gave no clear answer", e.sender);
            let why = Value::variant("Failed", Some(Value::Text(why)));
            return desk.end_question(q, Some(&e.sender), why);
        }
        let text = match words {
            Some(Value::Text(words)) if !q.exact && !words.trim().is_empty() => words,
            _ => &q.text,
        };
        let newest = self.newest();
        let kind = self.kind(q.agent)?;
        let who = Who {
            agent: q.agent,
            kind: &kind,
            work: Some(q.work),
            event: Some(e.seq),
            turn: next_turn(desk.tx)?,
        };
        let mut turn = Turn::new(desk, &newest, &newest, Some(who));
        match turn.send_question(&mut Frame::default(), q, &e.sender, text) {
            // If a rule blocks it, that is reported, and the first one still stands.
            Ok((_, Some(_))) => Ok(()),
            Ok((action, None)) => desk.sent_question(q.id, &e.sender, action, false),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => desk.report(q.agent, &format!("Could not ask again: {why}")),
        }
    }
}

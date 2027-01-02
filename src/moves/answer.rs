//! Gives an answer to the question that it belongs to, or asks again.

use rusqlite::params;

use super::Message;
use crate::ai::{Shape, heard};
use crate::store::{EngineError, Fault, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Asked, Desk};

type Res<T> = Result<T, EngineError>;

/// Those of the questions that a bare word like "yes" or "2" answers. If there are several,
/// nothing in the message tells which is meant.
pub(super) fn fitting<'q>(text: &str, open: &'q [Asked]) -> Vec<&'q Asked> {
    let fits = |q: &&Asked| q.shape != Shape::Text && q.read_plain(text).is_some();
    open.iter().filter(fits).collect()
}

impl Desk<'_> {
    /// Only a record that the sender may see can be an answer, whoever gave its id.
    pub(crate) fn may_answer(&self, m: &Message, q: &Asked, v: &Value) -> Res<bool> {
        if q.shape.rows().is_empty() {
            return Ok(true);
        }
        let may = |turn: &mut Turn| turn.may_choose(v, &m.person, Some(m.text()));
        Ok(self.as_asker(m, q, may)?.unwrap_or(false))
    }

    /// Looks up something for the agent that has asked. What fails is reported.
    pub(super) fn as_asker<T>(
        &self,
        m: &Message,
        q: &Asked,
        look: impl FnOnce(&mut Turn) -> Result<T, Fault>,
    ) -> Res<Option<T>> {
        let kind = self.kind_of(q.agent)?;
        let who = Who {
            agent: q.agent,
            kind: &kind,
            work: None,
            event: Some(m.event),
            turn: next_turn(self.tx)?,
        };
        match look(&mut Turn::new(self, self.newest, self.newest, Some(who))) {
            Ok(v) => Ok(Some(v)),
            Err(Fault::Engine(e)) => Err(e),
            Err(Fault::Error(why)) => {
                self.report(
                    q.agent,
                    &format!("Could not look up what {} can choose: {why}", m.person),
                )?;
                Ok(None)
            }
        }
    }

    pub(crate) fn kind_of(&self, agent: i64) -> Res<String> {
        Ok(self
            .tx
            .prepare_cached("SELECT kind FROM karta_agents WHERE id = ?1")?
            .query_row([agent], |r| r.get(0))?)
    }

    /// Takes the answer. Its case is the one in use from now on.
    pub(crate) fn answered(&self, m: &Message, q: &Asked, v: &Value) -> Res<()> {
        self.heard_by(m, q)?;
        let done = |v: Value| {
            let done = Value::variant("Done", Some(v));
            self.end_question(q, Some(&m.person), done)
        };
        let Some(items) = q.items else {
            return done(v.clone());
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
            return self.save_parts(q.id, &parts);
        }
        done(Value::List(parts.into_iter().map(|(_, v)| v).collect()))
    }

    /// Puts the question to the person again, as often as its `tries` allow. Says if it did.
    pub(crate) fn ask_anew(&self, m: &Message, q: &Asked, words: Option<&str>) -> Res<bool> {
        self.heard_by(m, q)?;
        if !self.may_ask_again(q)? {
            let why = format!("{} gave no clear answer", m.person);
            let why = Value::variant("Failed", Some(Value::Text(why)));
            self.end_question(q, Some(&m.person), why)?;
            return Ok(false);
        }
        let text = match words {
            Some(words) if !q.exact && !words.trim().is_empty() => words,
            _ => &q.text,
        };
        let kind = self.kind_of(q.agent)?;
        let who = Who {
            agent: q.agent,
            kind: &kind,
            work: Some(q.work),
            event: Some(m.event),
            turn: next_turn(self.tx)?,
        };
        let mut turn = Turn::new(self, self.newest, self.newest, Some(who));
        match turn.send_question(&mut Frame::default(), q, &m.person, text) {
            // If a rule blocks it, that is reported, and the first one still stands.
            Ok((_, Some(_))) => {}
            Ok((action, None)) => self.sent_question(q.id, &m.person, action, false)?,
            Err(Fault::Engine(e)) => return Err(e),
            Err(Fault::Error(why)) => {
                self.report(q.agent, &format!("Could not ask again: {why}"))?;
            }
        }
        Ok(true)
    }

    /// The agent that asked must know what was said, also if another one heard it.
    fn heard_by(&self, m: &Message, q: &Asked) -> Res<()> {
        if let Some((flow, ..)) = &q.place {
            self.use_flow(*flow)?;
        }
        let has_heard: bool = self
            .tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM karta_chat WHERE event = ?1 AND agent = ?2)",
            )?
            .query_row(params![m.event, q.agent], |r| r.get(0))?;
        match m.is_own && q.agent == m.agent || has_heard {
            true => Ok(()),
            false => heard(self, q.agent, &m.person, m.text(), m.event),
        }
    }
}

//! What code alone has found to be the answer to a question.

use super::super::events::Event;
use super::super::{Engine, Res};
use super::handled;
use crate::value::Value;
use crate::work::Asked;

impl Engine {
    /// `None`: the message is about the question, and no answer can be read from it.
    pub(super) fn take_answer(&self, e: &Event, q: &Asked, v: Option<&Value>) -> Res<()> {
        self.write("an answer", |desk| {
            let agent = e.agent.unwrap_or(q.agent);
            if let Some(m) = desk.message(e.seq, agent)? {
                match v {
                    Some(v) if desk.may_answer(&m, q, v)? => desk.answered(&m, q, v)?,
                    _ => {
                        desk.ask_anew(&m, q, None)?;
                    }
                }
            }
            handled(desk, e, "answer")
        })
    }
}

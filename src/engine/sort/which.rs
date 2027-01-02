//! A message that could answer more than one question. It is put to none of them: the person is
//! asked which one is meant.

use super::super::events::Event;
use super::super::{Engine, Res};
use super::offer::handled;
use crate::ai::{Shape, heard};
use crate::store::{Fault, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Asked, Desk};

/// Would a bare word like "yes" or "2" answer more than one of these. Then nothing in the
/// message tells which, whatever the AI says.
pub(super) fn is_bare(text: &str, asked: &[&Asked]) -> bool {
    let fits = |q: &&&Asked| q.shape != Shape::Text && q.read_plain(text).is_some();
    asked.iter().filter(fits).count() > 1
}

impl Engine {
    pub(super) fn ask_which(
        &self,
        e: &Event,
        text: &str,
        asked: &[&Asked],
        words: Option<&Value>,
    ) -> Res<()> {
        // The next message is read with the chat of this agent.
        let own = asked.iter().find(|q| Some(q.agent) == e.agent);
        let Some(q) = own.or(asked.first()) else {
            return self.belongs_nowhere(e);
        };
        let words = match words {
            Some(Value::Text(words)) if !q.exact && !words.trim().is_empty() => words.to_string(),
            _ => {
                let words = list(asked);
                return self.send_words(e, text, q, &words, "unsure", |desk| {
                    desk.list_questions(&e.sender, e.seq, asked)
                });
            }
        };
        self.send_words(e, text, q, &words, "unsure", |_| Ok(()))
    }

    /// Sends words in the way of this question. `sent` runs if no rule has blocked them.
    pub(super) fn send_words(
        &self,
        e: &Event,
        text: &str,
        q: &Asked,
        words: &str,
        outcome: &str,
        sent: impl Fn(&Desk) -> Res<()>,
    ) -> Res<()> {
        let newest = self.newest();
        let kind = self.kind(q.agent)?;
        self.write("a question about an unclear message", |desk| {
            let who = Who {
                agent: q.agent,
                kind: &kind,
                work: Some(q.work),
                event: Some(e.seq),
                turn: next_turn(desk.tx)?,
            };
            let mut turn = Turn::new(desk, &newest, &newest, Some(who));
            // It is no new question, so a quote of it names none of them.
            match turn.send_question(&mut Frame::default(), q, &e.sender, words) {
                Ok((_, None)) => sent(desk)?,
                Ok(_) => {}
                Err(Fault::Engine(e)) => return Err(e),
                Err(Fault::Error(why)) => {
                    desk.report(q.agent, &format!("Could not ask which one is meant: {why}"))?;
                }
            }
            if Some(q.agent) != e.agent {
                heard(desk, q.agent, &e.sender, text, e.seq)?;
            }
            handled(desk, e, outcome)
        })
    }
}

fn list(asked: &[&Asked]) -> String {
    let mut text = String::from("Which of these do you mean?");
    for (i, q) in asked.iter().enumerate() {
        // A question can have a numbered list of its own.
        let lines: Vec<&str> = q.text.lines().filter(|l| !l.trim().is_empty()).collect();
        text.push_str(&format!("\n{}. {}", i + 1, lines.join("\n   ")));
    }
    text
}

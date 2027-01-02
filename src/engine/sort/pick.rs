//! Without an AI: which of the open questions a message answers. If that is not clear, the
//! person gets a numbered list of them, and picks one by its number.

use super::super::events::Event;
use super::super::{Engine, Res};
use crate::ai::Shape;
use crate::work::{Asked, Listed, PICKED};

impl Engine {
    /// `open` has at least one question.
    pub(super) fn pick(&self, e: &Event, text: &str, open: &[Asked]) -> Res<()> {
        let list = self.write("a list of questions", |desk| desk.listed(&e.sender))?;
        let listed = |q: &Asked| list.iter().find(|l| l.question == q.id);
        let at = |place: i64| {
            let q = open
                .iter()
                .find(|q| listed(q).is_some_and(|l| l.place == place))?;
            Some((q, listed(q)?))
        };
        // If something was asked after the list, the message may be for that.
        if open.iter().all(|q| listed(q).is_some()) {
            if let Some((q, _)) = at(PICKED) {
                return self.take_plain(e, text, q);
            }
            if let Some((q, one)) = number(text).and_then(at) {
                return self.take_picked(e, text, q, one);
            }
        }
        if let [q] = open {
            return self.take_plain(e, text, q);
        }
        // Any words can answer a question for a text, so then a message that fits only one
        // may still be meant for another.
        let mut fits = open.iter().filter(|q| q.read_plain(text).is_some());
        let texts = open.iter().any(|q| any_text(&q.shape));
        match (fits.next(), fits.next(), texts) {
            (Some(q), None, false) => self.take_plain(e, text, q),
            _ => self.ask_which(e, text, &open.iter().collect::<Vec<_>>(), None),
        }
    }

    fn take_plain(&self, e: &Event, text: &str, q: &Asked) -> Res<()> {
        match q.read_plain(text) {
            Some(v) => self.take_answer(e, text, q, v),
            None => self.take_unclear(e, text, q),
        }
    }

    /// The message before the list is the answer, if it can be one. Otherwise the next is.
    fn take_picked(&self, e: &Event, text: &str, q: &Asked, one: &Listed) -> Res<()> {
        let before = self.write("a picked question", |desk| desk.heard_before(one))?;
        match before.and_then(|before| q.read_plain(&before)) {
            Some(v) => self.take_answer(e, text, q, v),
            None => self.send_words(e, text, q, &q.text, "picked", |desk| {
                desk.place_question(&e.sender, q.id, PICKED)
            }),
        }
    }
}

fn any_text(shape: &Shape) -> bool {
    match shape {
        Shape::List(of) => of.is_text(),
        shape => shape.is_text(),
    }
}

fn number(text: &str) -> Option<i64> {
    let text = text.trim().trim_end_matches(['.', ')']);
    text.parse().ok().filter(|n| *n > 0)
}

//! Without an AI: which of the open questions a message answers. If that is not clear, it
//! answers none of them.

use super::super::events::Event;
use super::super::{Engine, Res};
use crate::ai::Shape;
use crate::work::Asked;

impl Engine {
    /// `open` has at least one question.
    pub(super) fn pick(&self, e: &Event, text: &str, open: &[Asked]) -> Res<()> {
        if let [q] = open {
            return self.take_answer(e, q, q.read_plain(text).as_ref());
        }
        // Any words can answer a question for a text, so then a message that fits only one
        // may still be meant for another.
        let fits = open.iter().filter_map(|q| Some((q, q.read_plain(text)?)));
        let texts = open.iter().any(|q| any_text(&q.shape));
        match fits.collect::<Vec<_>>().as_slice() {
            [(q, v)] if !texts => self.take_answer(e, q, Some(v)),
            _ => self.belongs_nowhere(e),
        }
    }
}

fn any_text(shape: &Shape) -> bool {
    match shape {
        Shape::List(of) => of.is_text(),
        shape => shape.is_text(),
    }
}

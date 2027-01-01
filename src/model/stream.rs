//! Reads an answer that comes in pieces, as server-sent events.

use std::io::BufRead;

use serde_json::Value as Json;

use crate::http::{Failure, error_kind, lost};

/// No event of any service comes near this.
const MAX_LINE: u64 = 4 << 20;

pub(super) enum Piece {
    Nothing,
    /// More of the text of the answer.
    Text(String),
    /// The service says that it failed.
    Error,
    Broken,
}

/// Puts the events of one service together into the reply that it gives without a stream, so
/// that there is only one place that decides what a reply means.
pub(super) trait Join: Default {
    /// Adds what the service needs to be asked for a stream, besides `stream`.
    fn ask(body: &mut Json);
    fn add(&mut self, event: &Json) -> Piece;
    /// `None` if the end was missing.
    fn end(self) -> Option<Json>;
}

pub(super) fn read<J: Join>(
    lines: &mut dyn BufRead,
    text: &mut dyn FnMut(&str),
) -> Result<Json, Failure> {
    let failed = |why: &str, again| Failure {
        why: why.into(),
        again,
        after: None,
    };
    let mut joined = J::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = std::io::Read::take(&mut *lines, MAX_LINE)
            .read_until(b'\n', &mut line)
            .map_err(lost)?;
        if n == 0 {
            break;
        }
        // The name of an event stands in its data too, so other lines say nothing new.
        let Some(data) = line.strip_prefix(b"data:") else {
            continue;
        };
        let data = data.trim_ascii();
        if data == b"[DONE]" {
            break;
        }
        let Ok(event) = serde_json::from_slice::<Json>(data) else {
            return Err(failed(
                "The reply of the AI service could not be read",
                false,
            ));
        };
        match joined.add(&event) {
            Piece::Nothing => {}
            Piece::Text(more) => text(&more),
            Piece::Error => {
                let kind = error_kind(data).map_or(String::new(), |k| format!(" ({k})"));
                return Err(failed(
                    &format!("The AI service stopped with an error{kind}"),
                    true,
                ));
            }
            Piece::Broken => {
                return Err(failed(
                    "The reply of the AI service could not be read",
                    false,
                ));
            }
        }
    }
    joined
        .end()
        .ok_or_else(|| failed("The connection to the AI service was lost", true))
}

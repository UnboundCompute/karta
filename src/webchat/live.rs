//! Answers that are still being written. They are kept in memory only: what counts is the
//! whole message, which is saved when it is sent. After a restart there is nothing to show.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::adapters::lock;

/// How long a finished answer stays when its message does not come, for example because its
/// work was cancelled.
const STAY: Duration = Duration::from_secs(5);

struct One {
    to: String,
    text: String,
    ended: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Live(Mutex<BTreeMap<i64, One>>);

impl Live {
    pub(super) fn show(&self, to: &str, answer: i64, text: Option<&str>) {
        let mut all = lock(&self.0);
        let one = all.entry(answer).or_insert_with(|| One {
            to: to.into(),
            text: String::new(),
            ended: None,
        });
        one.ended = None;
        match text {
            Some(more) => one.text.push_str(more),
            None => one.text.clear(),
        }
    }

    pub(super) fn end(&self, answer: i64) {
        if let Some(one) = lock(&self.0).get_mut(&answer) {
            one.ended = Some(Instant::now());
        }
    }

    /// The whole message is there, so what was shown of it goes.
    pub(super) fn arrived(&self, to: &str) {
        lock(&self.0).retain(|_, one| one.to != to || one.ended.is_none());
    }

    pub(super) fn of(&self, to: &str) -> Option<String> {
        let mut all = lock(&self.0);
        all.retain(|_, one| one.ended.is_none_or(|t| t.elapsed() < STAY));
        let texts: Vec<&str> = all
            .values()
            .filter(|one| one.to == to && !one.text.is_empty())
            .map(|one| &*one.text)
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n\n"))
    }
}

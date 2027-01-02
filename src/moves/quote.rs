//! The question that a message itself names.

use crate::store::EngineError;
use crate::value::Value;
use crate::work::{Asked, Desk};

impl Desk<'_> {
    /// One of the ids in the message is the one that the message with the question got when it
    /// was sent. A pressed button and a quote look like this.
    pub(crate) fn quoted<'q>(
        &self,
        message: &Value,
        person: &str,
        open: &'q [Asked],
    ) -> Result<Option<&'q Asked>, EngineError> {
        let Value::Record(fields) = message else {
            return Ok(None);
        };
        let ids: Vec<&str> = fields
            .iter()
            .filter(|(n, _)| n != "id")
            .filter_map(|(_, v)| id_in(v))
            .collect();
        if ids.is_empty() {
            return Ok(None);
        }
        for q in open {
            let sent = self.sent_as(q.id, person)?;
            if sent
                .as_ref()
                .and_then(id_in)
                .is_some_and(|id| ids.contains(&id))
            {
                return Ok(Some(q));
            }
        }
        Ok(None)
    }
}

fn id_in(v: &Value) -> Option<&str> {
    match v {
        Value::Id(id) => Some(id),
        Value::Variant(_, Some(v)) => match &**v {
            // What an action gives may be a plain text too.
            Value::Text(id) => Some(id),
            v => id_in(v),
        },
        Value::Record(all) => all
            .iter()
            .find(|(n, _)| n == "id")
            .and_then(|(_, v)| id_in(v)),
        _ => None,
    }
}

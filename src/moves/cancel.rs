//! Ending an open case because its person does not want it any more.

use rusqlite::params;
use serde_json::Value as Json;

use super::run::{number, refuse};
use super::{Act, CANCEL, Message};
use crate::store::{EngineError, Fault, unjson};
use crate::work::Desk;

impl Desk<'_> {
    /// The open case that is to be cancelled, or `None` if that was done already.
    pub(crate) fn to_cancel(&self, m: &Message, input: &Json) -> Result<Option<i64>, Fault> {
        let id = number(input, "case")?;
        let open = self.flows_for(m)?;
        if open.iter().all(|f| f.id != id) {
            let was = self
                .flow(id)?
                .filter(|f| f.agent == m.agent && f.person == m.person);
            return match was {
                Some(f) if f.state == "cancelled" => Ok(None),
                Some(_) => refuse(format!(
                    "Case {id} has ended already, so it was not cancelled"
                )),
                None => refuse(format!("There is no open case {id} of this person")),
            };
        }
        let mut all = vec![id];
        while let Some(next) = all.pop() {
            if let Some(flow) = self.flow(next)?
                && !self.can_cancel(m, &flow.name)
            {
                let which = match next == id {
                    true => format!("Case {id}"),
                    false => format!("Case {id} has case {next} inside it, and that"),
                };
                return refuse(format!(
                    "{which} cannot be cancelled by the person: \"{}\" has `cancel off`",
                    flow.name
                ));
            }
            all.extend(self.inner_open(next)?);
        }
        Ok(Some(id))
    }

    /// A case that the program does not have any more can always be cancelled.
    pub(super) fn can_cancel(&self, m: &Message, case: &str) -> bool {
        m.plan(case).is_none_or(|p| !p.no_cancel)
    }

    /// A case that was to take the place of another one must not run beside it. Says why a
    /// start is refused after a cancel in the same answer that did not work.
    pub(crate) fn not_cancelled(
        &self,
        m: &Message,
        (think, act): (i64, &Act),
    ) -> Result<Option<String>, EngineError> {
        let Act::Start(_, path) = act else {
            return Ok(None);
        };
        let mut stmt = self.tx.prepare_cached(
            "SELECT input, result FROM karta_calls
             WHERE think = ?1 AND tool = ?2 AND is_move AND state = 'failed' ORDER BY id",
        )?;
        let failed = stmt.query_map(params![think, CANCEL], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in failed {
            let (input, why) = row?;
            let id = number(&unjson(&input)?, "case").ok();
            let flow = id.map(|id| self.flow(id)).transpose()?.flatten();
            let is_same = match flow {
                Some(flow) => path.last() == Some(&flow.name),
                // Nobody knows which one was meant.
                None => {
                    let open = self.flows_for(m)?;
                    open.iter().any(|f| path.last() == Some(&f.name))
                }
            };
            if is_same {
                return Ok(Some(format!(
                    "It was not started, as the cancel in the same answer failed: {why}"
                )));
            }
        }
        Ok(None)
    }
}

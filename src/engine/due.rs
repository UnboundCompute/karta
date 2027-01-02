//! The times of open cases: closing them, reminding people, and ending the cases in them.

use super::flow::find;
use super::gone::Piece;
use super::{Engine, Res};
use crate::records::outside::{Key, Whose};
use crate::store::next_turn;
use crate::work::{Change, Desk, Due, Flow};

impl Engine {
    pub(super) fn step_due(&self) -> Res<bool> {
        // A case ends with the one around it.
        if let Some((flow, closed)) = self.write("a case left behind", |desk| desk.orphan())? {
            let whose = || self.whose_row("karta_flows", flow);
            self.apart(&Key::new("case left behind", flow), whose, || {
                let done = match closed {
                    true => self.write("a case closed with another", |desk| {
                        self.close_flow(desk, flow)
                    }),
                    false => match self.change_flow(flow, &Change::Cancel) {
                        Ok(Err(why)) => return Err(crate::store::EngineError::Other(why)),
                        done => done.map(|_| ()),
                    },
                };
                self.or_end(done, Piece::Flow(flow))
            })?;
            return Ok(true);
        }
        let Some((flow, due)) = self.write("the times of cases", |desk| desk.due_flow())? else {
            return Ok(false);
        };
        let whose = || Ok(Whose::of(flow.agent));
        self.apart(&Key::new("case", flow.id), whose, || {
            let done = match due {
                Due::Close => {
                    self.write("the end of a case", |desk| self.close_flow(desk, flow.id))
                }
                Due::Remind => self.write("a reminder", |desk| self.remind(desk, &flow)),
            };
            self.or_end(done, Piece::Flow(flow.id))
        })?;
        Ok(true)
    }

    /// Everybody who has not answered yet gets one, as a small case of its own.
    fn remind(&self, desk: &Desk, flow: &Flow) -> Res<()> {
        let (program, kind) = (self.newest(), self.kind(flow.agent)?);
        let hash = self.newest.borrow().0.clone();
        let name = format!("{} > reminder", flow.name);
        if find(&program, &kind, &name).is_some() {
            for person in desk.awaited(flow.id)? {
                let on = (flow.event, next_turn(desk.tx)?);
                desk.begin_flow(flow.agent, &name, on, &hash, Some((flow.id, &person)))?;
            }
        }
        desk.count_reminder(flow.id)
    }
}

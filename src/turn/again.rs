//! `fail "why" ask PERSON`: goes back to what this person has answered, and asks it again.

use super::frame::Frame;
use super::{End, Res, Turn, error};
use crate::value::Value;

impl Turn<'_> {
    pub(super) fn fail_ask(&mut self, f: &mut Frame) -> Res<End> {
        let (who, why) = (f.pop()?, f.pop()?.show());
        let Value::Person(person) = who else {
            return error("Only a person can be asked again");
        };
        let me = self.who()?;
        let (Some(work), Some(log)) = (me.work, f.log()) else {
            return error("The program is damaged: `fail ... ask` outside of a case");
        };
        let (flow, step, finals) = (log.flow, f.step().to_string(), log.finals);
        let Some(q) = self.desk.last_answer(flow, &person)? else {
            return error(why);
        };
        self.write_notes(f)?;
        let taken = self.desk.take_back_from(me.agent, work, q.changes)?;
        self.touched.extend(taken.stopped);
        for left in taken.left {
            self.desk.report(me.agent, &left)?;
        }
        f.changes = q.changes;
        // Finished steps stay without a transaction, also if they came after the question.
        let only = finals.then_some(&*q.step);
        self.desk.clear_from(flow, &q, only)?;
        if finals && q.step != step {
            self.desk.clear_answers(flow, Some(&step))?;
        }
        f.ask_again(&q, why);
        Ok(End::Again)
    }
}

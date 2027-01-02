//! What the engine does with its steps, so that none of them has to wait for a slow database.

use std::time::Instant;

use rusqlite::Connection;

use super::dice::Dice;
use super::line::Line;
use super::steps::{Key, PATIENCE, Whose};
use super::{Outsides, Res, pending};
use crate::store::json;

impl Outsides {
    /// Can any step come to another database? If not, nothing here costs any time.
    pub fn is_used(&self) -> bool {
        self.used.get() || !self.lines.borrow().is_empty()
    }

    /// Starts a step that can be undone and run again. Says no if it still waits.
    pub fn begin(&self, key: &Key, now: i64) -> bool {
        self.mark.set(Some(Instant::now()));
        let (mut lines, mut steps) = (self.lines.borrow_mut(), self.steps.borrow_mut());
        steps.look(&mut lines);
        steps.begin(&mut lines, key, now)
    }

    pub fn is_running(&self) -> bool {
        self.steps.borrow().now.is_some()
    }

    /// The time of the step that runs, which is the same each time.
    pub fn now(&self) -> Option<i64> {
        self.steps.borrow().now.as_ref().map(|s| s.now)
    }

    /// 120 random bits, which are the same each time that the step runs. `None` if the system
    /// has none.
    pub fn random(&self) -> Option<u128> {
        match &mut self.steps.borrow_mut().now {
            Some(step) => step.dice.draw(),
            None => Dice::default().draw(),
        }
    }

    /// Ends the step that runs. Says no if it must be undone and put aside.
    pub fn end(&self) -> bool {
        let (mut lines, mut steps) = (self.lines.borrow_mut(), self.steps.borrow_mut());
        let Some(step) = &steps.now else { return true };
        let key = Some(step.key.clone());
        let mine = |l: &&mut Line| l.log.as_ref().is_some_and(|l| l.key == key);
        if !step.aside && lines.values_mut().filter(mine).any(|l| l.is_ahead()) {
            steps.start_over();
        }
        if steps.now.as_ref().is_some_and(|s| s.aside) {
            return false;
        }
        steps.now = None;
        lines.values_mut().filter(mine).for_each(Line::end);
        true
    }

    pub fn put_aside(&self, whose: Whose) {
        let mut lines = self.lines.borrow_mut();
        self.steps.borrow_mut().put_aside(&mut lines, whose);
    }

    /// Is there something that the next save of Karta's file must come before?
    pub fn has_to_save(&self) -> bool {
        self.lines.borrow().values().any(|l| l.is_over() && l.noted)
    }

    /// Takes in what has arrived. Gives the steps that can run again.
    pub fn look(&self) -> Vec<Key> {
        let (mut lines, mut steps) = (self.lines.borrow_mut(), self.steps.borrow_mut());
        lines.values_mut().for_each(Line::collect);
        steps.drop_lost(&mut lines);
        steps.look(&mut lines);
        let ready = steps.waits.iter().filter(|w| w.ready);
        ready.map(|w| w.key.clone()).collect()
    }

    pub fn is_waiting(&self, key: &Key) -> bool {
        let steps = self.steps.borrow();
        steps.waits.iter().any(|w| w.key == *key && !w.ready)
    }

    /// Is there anything that an answer is still to come for?
    pub fn is_out(&self) -> bool {
        !self.steps.borrow().waits.is_empty() || self.lines.borrow().values().any(|l| l.saving)
    }

    /// The agents with a step that waits, as a list for SQL. `None` if there are none.
    pub fn resting_agents(&self) -> Option<String> {
        let steps = self.steps.borrow();
        let waits = steps.waits.iter().filter(|w| !w.ready);
        let all: Vec<i64> = waits.flat_map(|w| w.whose.agents.iter().copied()).collect();
        (!all.is_empty()).then(|| json(&all))
    }

    /// The agents with a step that was put aside, and the steps of one kind among those that
    /// can run again. Both are lists for SQL.
    pub fn aside(&self, kind: &str) -> (Option<String>, String) {
        let steps = self.steps.borrow();
        let agents = steps.waits.iter().flat_map(|w| w.whose.agents.iter());
        let agents: Vec<i64> = agents.copied().collect();
        let ready = steps.waits.iter().filter(|w| w.ready);
        let ready: Vec<i64> = ready.filter_map(|w| w.key.is(kind)).collect();
        ((!agents.is_empty()).then(|| json(&agents)), json(&ready))
    }

    /// Those whose event waits.
    pub fn resting_senders(&self) -> Option<String> {
        let steps = self.steps.borrow();
        let waits = steps.waits.iter().filter(|w| !w.ready);
        let all: Vec<&str> = waits
            .map(|w| w.whose.sender.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        (!all.is_empty()).then(|| json(&all))
    }

    /// What the waiting steps of one kind work on.
    pub fn resting(&self, kind: &str) -> Option<String> {
        let steps = self.steps.borrow();
        let waits = steps.waits.iter().filter(|w| !w.ready);
        let all: Vec<i64> = waits.filter_map(|w| w.key.is(kind)).collect();
        (!all.is_empty()).then(|| json(&all))
    }

    /// The databases that may not have all changes.
    pub fn unsettled(&self, tx: &Connection) -> Res<Vec<String>> {
        pending::addresses(tx)
    }

    /// Notes if all changes are saved there, so that there is nothing for `settle` to do.
    pub fn settled(&self, all: bool) {
        self.open.set(!all);
    }

    /// Ends what one part of a step did, the same way as the part itself.
    pub fn end_step(&self, good: bool) {
        let mut steps = self.steps.borrow_mut();
        if steps.now.as_ref().is_some_and(|s| s.aside) {
            return;
        }
        let key = steps.now.as_ref().map(|s| &s.key);
        let mut lines = self.lines.borrow_mut();
        let mine = |l: &&mut Line| l.log.as_ref().is_some_and(|l| l.key.as_ref() == key);
        let same = lines
            .values_mut()
            .filter(mine)
            .fold(true, |same, l| l.end_part(good) && same);
        if !same {
            steps.start_over();
        }
    }

    /// Karta's file is saved, so now the changes are saved here too. What does not work now is
    /// done later from `karta_outside`.
    pub fn save(&self) {
        for line in self.lines.borrow_mut().values_mut() {
            if !line.is_over() {
                continue;
            }
            if !line.noted {
                line.reset();
                continue;
            }
            self.open.set(true);
            line.save();
            line.wait(Some(PATIENCE));
        }
    }

    /// Waits until everything is saved there. Without it the next start does it again.
    pub fn finish(&self) {
        for line in self.lines.borrow_mut().values_mut() {
            if line.saving {
                line.wait(None);
            }
        }
    }
}

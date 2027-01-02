//! Which step has which database, and which steps wait for one.
//!
//! A step that gets no answer in a short time is undone and put aside. When the answer is
//! there, it runs again from its start, and the log of its line gives it the same answers up
//! to that place. So nothing in the language needs to know how to wait, and others go on.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use super::dice::Dice;
use super::line::{Line, Log};

/// How long everybody waits for one step. A fast database always answers in this time.
pub(super) const PATIENCE: Duration = Duration::from_millis(20);
/// A step that did something else this often does not go aside any more, so it gets through.
const RESTARTS: u32 = 3;
/// A step that can run and is not chosen after so many groups may never come back.
const ROUNDS: u32 = 20;
/// After this time nobody else may take what a step waits for.
const OLD: Duration = Duration::from_secs(5);

/// A step that can be undone and run again, by its kind and the ID of what it works on.
#[derive(Clone, Debug, PartialEq)]
pub struct Key(String, i64);

impl Key {
    pub fn new(kind: &str, id: i64) -> Key {
        Key(kind.into(), id)
    }

    pub fn is(&self, kind: &str) -> Option<i64> {
        (self.0 == kind).then_some(self.1)
    }
}

/// Whose later steps must not overtake this one.
#[derive(Clone, Debug, Default)]
pub struct Whose {
    pub agents: Vec<i64>,
    pub sender: String,
}

impl Whose {
    pub fn of(agent: i64) -> Whose {
        Whose {
            agents: vec![agent],
            sender: String::new(),
        }
    }
}

/// A step that was put aside.
pub(super) struct Wait {
    pub key: Key,
    pub whose: Whose,
    wants: BTreeSet<String>,
    unsettled: Option<String>,
    /// All that it wants is there, and belongs to it.
    pub ready: bool,
    rounds: u32,
    restarts: u32,
    /// Its time stays the same, or it would ask for something else.
    now: Option<i64>,
    dice: Dice,
    since: Instant,
}

impl Wait {
    /// What makes the earlier changes again must get through to those that wait for it.
    fn may_reserve(&self) -> bool {
        !self.ready && self.unsettled.is_none() && self.since.elapsed() > OLD
    }
}

/// The step that runs now.
pub(super) struct Step {
    pub key: Key,
    pub now: i64,
    pub dice: Dice,
    /// What is left of the patience with it, or `None` if it has to get through.
    pub left: Option<Duration>,
    /// It cannot go on, and everything that it did is undone.
    pub aside: bool,
    /// It starts over with nothing known.
    fresh: bool,
    restarts: u32,
    wants: BTreeSet<String>,
    /// The database that has to get its earlier changes first.
    unsettled: Option<String>,
    since: Instant,
}

#[derive(Default)]
pub(super) struct Steps {
    pub now: Option<Step>,
    /// In the order in which they came.
    pub waits: Vec<Wait>,
}

type Lines = BTreeMap<String, Line>;

fn owner(line: &Line) -> Option<&Key> {
    line.log.as_ref().and_then(|l| l.key.as_ref())
}

fn is_free(line: &Line) -> bool {
    !line.saving && line.log.as_ref().is_none_or(|l| l.key.is_none()) && !line.is_open()
}

impl Steps {
    /// Starts a step. Says no if it still waits.
    pub fn begin(&mut self, lines: &mut Lines, key: &Key, now: i64) -> bool {
        let old = self.waits.iter().position(|w| w.key == *key);
        if old.is_some_and(|i| !self.waits[i].ready) {
            return false;
        }
        let old = old.map(|i| self.waits.remove(i));
        let (restarts, since) = old
            .as_ref()
            .map_or((0, Instant::now()), |w| (w.restarts, w.since));
        let dice = old.as_ref().map(|w| w.dice.again()).unwrap_or_default();
        for line in lines.values_mut().filter(|l| owner(l) == Some(key)) {
            line.rewind();
        }
        self.now = Some(Step {
            key: key.clone(),
            now: old.and_then(|w| w.now).unwrap_or(now),
            dice,
            left: (restarts < RESTARTS).then_some(PATIENCE),
            aside: false,
            fresh: false,
            restarts,
            wants: BTreeSet::new(),
            unsettled: None,
            since,
        });
        true
    }

    /// Gives the line to the step that runs. Says no if the step has to go aside for it.
    pub fn claim(&mut self, lines: &mut Lines, address: &str) -> bool {
        let reserved = self
            .waits
            .iter()
            .any(|w| w.may_reserve() && w.wants.contains(address));
        let Some(line) = lines.get_mut(address) else {
            return true;
        };
        let Some(step) = &mut self.now else {
            // This one never runs again, so it gets the line now.
            if line.saving {
                line.wait(None);
            }
            if line.log.as_ref().is_some_and(|l| l.key.is_some()) {
                self.evict(lines, address);
            }
            if let Some(line) = lines.get_mut(address) {
                line.log.get_or_insert_with(|| Log::new(None));
            }
            return true;
        };
        if owner(line) == Some(&step.key) {
            return true;
        }
        let key = step.key.clone();
        if step.left.is_some() {
            if !is_free(line) || reserved {
                step.aside = true;
                step.fresh = true;
                step.wants.insert(address.into());
                return false;
            }
        } else {
            if line.saving {
                line.wait(None);
            }
            self.evict(lines, address);
        }
        if let Some(line) = lines.get_mut(address) {
            line.log = Some(Log::new(Some(key)));
        }
        true
    }

    /// Takes a line away from the step that has it, which then starts over there.
    fn evict(&mut self, lines: &mut Lines, address: &str) {
        let Some(line) = lines.get_mut(address) else {
            return;
        };
        if !line.is_quiet() {
            line.wait(None);
        }
        if let Some(w) = self.waits.iter_mut().find(|w| Some(&w.key) == owner(line)) {
            w.ready = false;
            w.wants.insert(address.into());
        }
        line.reset();
    }

    /// Puts the step that runs aside until a database has its earlier changes. Says no if the
    /// step never runs again.
    pub fn wait_for(&mut self, address: &str) -> bool {
        if let Some(step) = &mut self.now {
            (step.aside, step.fresh) = (true, true);
            step.wants.insert(address.into());
            step.unsettled = Some(address.into());
        }
        self.now.is_some()
    }

    /// The step that runs does something else than the last time.
    pub fn start_over(&mut self) {
        if let Some(step) = &mut self.now {
            step.aside = true;
            step.fresh = true;
            step.restarts += 1;
        }
    }

    /// Ends the step that ran, and keeps its place if it was put aside.
    pub fn put_aside(&mut self, lines: &mut Lines, whose: Whose) {
        let Some(mut step) = self.now.take() else {
            return;
        };
        for (address, line) in lines.iter_mut() {
            if owner(line) == Some(&step.key) {
                step.wants.insert(address.clone());
                // Nobody keeps one database while waiting for another, or two steps could
                // wait for each other.
                if step.fresh {
                    line.reset();
                }
            }
        }
        let wait = Wait {
            key: step.key,
            whose,
            wants: step.wants,
            unsettled: step.unsettled,
            ready: false,
            rounds: 0,
            restarts: step.restarts,
            now: (!step.fresh).then_some(step.now),
            dice: step.dice,
            since: step.since,
        };
        let place = self.waits.iter().position(|w| w.since > wait.since);
        self.waits.insert(place.unwrap_or(self.waits.len()), wait);
    }

    /// Lets those run again whose answers are there.
    pub fn look(&mut self, lines: &mut Lines) {
        let mut reserved: BTreeSet<&str> = BTreeSet::new();
        for w in &mut self.waits {
            if w.ready {
                continue;
            }
            let can = w.wants.iter().all(|a| {
                lines.get(a).is_none_or(|l| match owner(l) {
                    Some(key) if *key == w.key => l.is_quiet(),
                    _ => is_free(l) && !reserved.contains(a.as_str()),
                })
            });
            let missing = w.unsettled.as_ref().and_then(|a| lines.get(a));
            if !can || missing.is_some_and(|l| !l.whole && l.down.is_none()) {
                if w.may_reserve() {
                    reserved.extend(w.wants.iter().map(String::as_str));
                }
                continue;
            }
            for address in &w.wants {
                if let Some(line) = lines.get_mut(address)
                    && owner(line) != Some(&w.key)
                {
                    line.log = Some(Log::new(Some(w.key.clone())));
                }
            }
            (w.ready, w.rounds, w.unsettled) = (true, 0, None);
        }
    }

    /// Takes the databases back from steps that could run and are gone, such as work that was
    /// cancelled.
    pub fn drop_lost(&mut self, lines: &mut Lines) {
        self.waits.retain_mut(|w| {
            w.rounds += u32::from(w.ready);
            let keep = w.rounds <= ROUNDS;
            if !keep {
                let mine = lines.values_mut().filter(|l| owner(l) == Some(&w.key));
                mine.for_each(Line::reset);
            }
            keep
        });
    }
}

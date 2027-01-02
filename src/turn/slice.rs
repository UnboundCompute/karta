//! How long code may run at a time, and what is kept of a turn that is not over.
//!
//! All agents share one engine. Code that runs for long is saved in the middle of its turn and
//! moved aside, so that others get their turn in between.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::frame::Frame;
use super::{End, MAX_PARTS, Res, TOO_DEEP, TOO_MUCH, Turn, error, weigh};
use crate::settings::Limits;
use crate::store::{EngineError, Fault, json};
use crate::value::Value;

const SLICE: Duration = Duration::from_millis(20);
/// Saving takes time too. So a large frame runs longer before it is saved again.
const BYTES_PER_MS: usize = 50_000;
const MAX_FRAME: usize = 32_000_000;
const TOO_LARGE: &str = "This work holds too much to be saved";

/// A turn that was moved aside before its end.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Open {
    /// The number of the turn.
    pub turn: i64,
    /// The number of the first change in it.
    pub changes: i64,
    touched: Vec<String>,
    handled: bool,
    steps: u64,
    ms: u64,
}

pub(super) struct Clock {
    /// Limits of one turn, if the writer set any.
    most_steps: Option<u64>,
    most_time: Option<Duration>,
    steps: u64,
    /// Time used by earlier parts of this turn.
    before: Duration,
    since: Instant,
    /// What was spent on other databases before this part. The program can do nothing about
    /// the time that they take.
    away: Duration,
    slice: Duration,
    /// This part has run long enough.
    pub(super) late: bool,
    /// Inside something that cannot be saved.
    pub(super) inside: bool,
    /// The number of the first change in this turn.
    changes: i64,
}

impl Clock {
    pub(super) fn new(limits: &Limits, away: Duration) -> Clock {
        Clock {
            most_steps: limits.turn_steps,
            most_time: limits.turn_time,
            steps: 0,
            before: Duration::ZERO,
            since: Instant::now(),
            away,
            slice: SLICE,
            late: false,
            inside: true,
            changes: 0,
        }
    }
}

impl Frame {
    /// The turn that this frame is in the middle of, if it was moved aside.
    pub fn open(&self) -> Option<&Open> {
        self.turn.as_ref()
    }

    fn is_too_large(&self) -> bool {
        let calls = || std::iter::once(&self.now).chain(&self.callers);
        let values = calls().flat_map(|c| c.stack.iter().chain(&c.locals));
        // Writing it out takes time, so only what may be too large is measured exactly.
        let parts: usize = values.map(|v| weigh(v).0).sum();
        parts > MAX_FRAME / 100 && json(self).len() > MAX_FRAME
    }
}

impl<'a> Turn<'a> {
    /// Runs work or a case, which can be moved aside. `bytes` is the size of its saved frame.
    pub fn run_part(
        &mut self,
        main: &crate::program::Code,
        f: &mut Frame,
        bytes: usize,
    ) -> Res<End> {
        if let Some(open) = &f.turn {
            self.clock.steps = open.steps;
            self.clock.before = Duration::from_millis(open.ms);
            self.handled = open.handled;
            self.touched.clone_from(&open.touched);
            self.clock.changes = open.changes;
        } else {
            self.clock.changes = f.changes;
        }
        self.clock.slice = SLICE + Duration::from_millis((bytes / BYTES_PER_MS) as u64);
        self.clock.inside = false;
        let end = loop {
            let end = self.run(main, f)?;
            // Found out here, so that a `try` in the code can handle it.
            if matches!(end, End::Moved | End::Wait(_)) && f.is_too_large() {
                match self.caught(f, TOO_LARGE.into())? {
                    Some(end) => break end,
                    None => continue,
                }
            }
            break end;
        };
        self.clock.inside = true;
        self.close(f, &end)?;
        Ok(end)
    }

    /// Nothing that an unfinished turn asked for may happen yet, as it may still fail.
    fn close(&mut self, f: &mut Frame, end: &End) -> Res<()> {
        let who = self.who()?;
        let moved = *end == End::Moved;
        let over = matches!(end, End::Done | End::Cancelled);
        // Nothing can take back what such a block has done once it has come to its end.
        let keeps = f.keep && !(f.whole && *end == End::Done);
        if moved || (f.may_go_back() && (!over || keeps)) {
            self.write_notes(f)?;
        } else {
            self.notes.clear();
            if std::mem::take(&mut f.noted) {
                self.desk.forget(who.owner())?;
            }
        }
        if moved || f.turn.is_some() {
            self.hold(who.turn, moved)?;
        }
        f.turn = moved.then(|| Open {
            turn: who.turn,
            changes: self.clock.changes,
            touched: std::mem::take(&mut self.touched),
            handled: self.handled,
            steps: self.clock.steps,
            ms: u64::try_from((self.clock.before + self.took()).as_millis()).unwrap_or(u64::MAX),
        });
        Ok(())
    }

    fn hold(&self, turn: i64, held: bool) -> Res<()> {
        let (asked, queued, told) = if held {
            (("asked", "held"), ("queued", "held"), ("new", "told"))
        } else {
            (("held", "asked"), ("held", "queued"), ("told", "new"))
        };
        for (sql, (from, to)) in [
            (
                "UPDATE karta_actions SET state = ?3 WHERE turn = ?1 AND state = ?2",
                asked,
            ),
            (
                "UPDATE karta_work SET state = ?3 WHERE turn = ?1 AND state = ?2 AND NOT is_on",
                queued,
            ),
            (
                "UPDATE karta_events SET stage = ?3 WHERE turn = ?1 AND stage = ?2",
                told,
            ),
        ] {
            let mut stmt = self.desk.tx.prepare_cached(sql)?;
            stmt.execute(rusqlite::params![turn, from, to])?;
        }
        Ok(())
    }

    fn took(&self) -> Duration {
        let away = self.desk.outside.spent().saturating_sub(self.clock.away);
        self.clock.since.elapsed().saturating_sub(away)
    }

    pub(super) fn spend(&mut self, n: usize) -> Res<()> {
        let c = &mut self.clock;
        let before = c.steps;
        c.steps += n as u64;
        // The code of an action holds up nobody, and has its own time.
        if let Some(hands) = &mut self.outside {
            if before / 256 != c.steps / 256 && Instant::now() > hands.deadline {
                return error(hands.late());
            }
            return Ok(());
        }
        if c.most_steps.is_some_and(|max| c.steps > max) {
            return error("This turn did too much. The limit is `turn_steps` in config.yaml");
        }
        if before / 256 == c.steps / 256 {
            return Ok(());
        }
        let time = self.took();
        let c = &mut self.clock;
        if c.most_time.is_some_and(|max| c.before + time > max) {
            return error("This turn took too long. The limit is `turn_time` in config.yaml");
        }
        if time > c.slice {
            c.late = true;
            if self.desk.stop.load(Ordering::Relaxed) {
                return Err(Fault::Engine(EngineError::Stopped));
            }
        }
        Ok(())
    }

    pub(super) fn checked(&mut self, v: Value) -> Res<Value> {
        let (parts, depth) = weigh(&v);
        self.fits(parts)?;
        if depth > super::MAX_DEPTH {
            return error(TOO_DEEP);
        }
        Ok(v)
    }

    /// One value must not fill the memory of the machine.
    pub(super) fn fits(&mut self, parts: usize) -> Res<()> {
        self.spend(parts)?;
        if parts > MAX_PARTS {
            return error(TOO_MUCH);
        }
        Ok(())
    }

    /// The saved form of a paused frame, if it is not too large.
    pub fn save(&self, frame: &Frame) -> Res<String> {
        let text = json(frame);
        if text.len() > MAX_FRAME {
            return error(TOO_LARGE);
        }
        Ok(text)
    }
}

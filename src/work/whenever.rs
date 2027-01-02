//! `whenever`: notices that a condition has become true.
//!
//! This runs in the step that made the change, so what follows from a change is saved with it
//! or not at all. Only what the step has changed is looked at.

use rusqlite::{OptionalExtension, params};

use super::{Desk, Res};
use crate::program::{AgentDef, Program, Whenever};
use crate::records::log::{self, Entry, Past};
use crate::records::table::Row;
use crate::store::{Fault, unjson};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;

pub const SCHEMA: &str = "
-- What each `whenever` without a record found when it last looked. One about a record needs
-- nothing saved, as every change says what the record was before.
CREATE TABLE IF NOT EXISTS karta_whenever (
  agent INTEGER NOT NULL, item TEXT NOT NULL, holds INTEGER NOT NULL,
  PRIMARY KEY (agent, item)) WITHOUT ROWID;
";

/// An agent whose conditions are tested.
struct Of<'a> {
    id: i64,
    def: &'a AgentDef,
    key: Value,
    start: Value,
}

fn ended(why: Fault) -> crate::store::EngineError {
    match why {
        Fault::Engine(e) => e,
        Fault::Error(why) => crate::store::EngineError::Other(why),
    }
}

impl Desk<'_> {
    /// The number of the newest change, to give to `watch` after the step.
    pub fn mark(&self, program: &Program) -> Res<Option<i64>> {
        if program.agents.iter().all(|a| a.whenever.is_empty()) {
            return Ok(None);
        }
        log::newest(self.tx).map(Some).map_err(ended)
    }

    /// Looks at the records that have changed since the mark.
    pub fn watch(&self, program: &Program, hash: &str, since: i64) -> Res<()> {
        if log::newest(self.tx).map_err(ended)? <= since {
            return Ok(());
        }
        let args = [rusqlite::types::Value::Integer(since)];
        let changes = log::read(self.tx, "seq > ?1 ORDER BY seq", &args).map_err(ended)?;
        for def in &program.agents {
            let touched = |w: &Whenever, e: &Entry| match &w.data {
                Some(data) => *data == e.data,
                None => w.reads.contains(&e.data),
            };
            let all: Vec<&Entry> = changes
                .iter()
                .filter(|e| def.whenever.iter().any(|w| touched(w, e)))
                .collect();
            // Data of one agent concerns no other.
            let owner = all.iter().all(|e| e.owner != 0);
            let owners = all.iter().map(|e| e.owner).filter(|_| owner).collect();
            if all.is_empty() {
                continue;
            }
            for of in self.agents_of(def, owners)? {
                for w in &def.whenever {
                    let mine = all.iter().filter(|e| e.owner == 0 || e.owner == of.id);
                    let mine: Vec<&Entry> = mine.copied().filter(|e| touched(w, e)).collect();
                    if mine.is_empty() {
                        continue;
                    }
                    match &w.data {
                        Some(_) => self.look_at_records(program, hash, &of, w, &mine)?,
                        None => {
                            let mut runs = false;
                            for e in &mine {
                                runs = runs || !self.put_back(e)?;
                            }
                            self.look(program, hash, &of, w, runs)?
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Was this only the end of a `whenever` that failed, and whose changes were taken back?
    /// That makes nothing become true: it would run and fail again without end.
    fn put_back(&self, e: &Entry) -> Res<bool> {
        let (Some(_), Some(work)) = (e.undoes, e.by.work) else {
            return Ok(false);
        };
        let base: Option<String> = self
            .tx
            .prepare_cached("SELECT base FROM karta_work WHERE id = ?1")?
            .query_row([work], |r| r.get(0))
            .optional()?;
        Ok(base.is_some_and(|b| b.starts_with("whenever ")))
    }

    /// Looks at everything again that is not about one record, after something that no change
    /// tells of, such as a new program.
    pub fn watch_all(&self, program: &Program, hash: &str) -> Res<()> {
        let mut known: Vec<(i64, String, String)> = self
            .tx
            .prepare(
                "SELECT w.agent, w.item, a.kind FROM karta_whenever w
                 JOIN karta_agents a ON a.id = w.agent",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        known.retain(|(_, item, kind)| {
            let def = program.agent(kind);
            !def.is_some_and(|d| d.whenever.iter().any(|w| d.works[w.work].name == *item))
        });
        for (agent, item, _) in known {
            self.tx.execute(
                "DELETE FROM karta_whenever WHERE agent = ?1 AND item = ?2",
                params![agent, item],
            )?;
        }
        for def in &program.agents {
            if def.whenever.iter().all(|w| w.data.is_some()) {
                continue;
            }
            for of in self.agents_of(def, Vec::new())? {
                for w in def.whenever.iter().filter(|w| w.data.is_none()) {
                    self.look(program, hash, &of, w, true)?;
                }
            }
        }
        Ok(())
    }

    /// What holds already when an agent begins has not become true in its time.
    pub(super) fn watch_new(&self, agent: i64, def: &AgentDef) -> Res<()> {
        if def.whenever.iter().all(|w| w.data.is_some()) {
            return Ok(());
        }
        for of in self.agents_of(def, vec![agent])? {
            for w in def.whenever.iter().filter(|w| w.data.is_none()) {
                self.look(self.newest, "", &of, w, false)?;
            }
        }
        Ok(())
    }

    /// The agents of a kind, or only these of them.
    fn agents_of<'d>(&self, def: &'d AgentDef, only: Vec<i64>) -> Res<Vec<Of<'d>>> {
        let sql = match only.is_empty() {
            true => "SELECT id, key, start FROM karta_agents WHERE kind = ?1 ORDER BY id",
            false => {
                "SELECT id, key, start FROM karta_agents
                 WHERE kind = ?1 AND id IN (SELECT value FROM json_each(?2)) ORDER BY id"
            }
        };
        let only = crate::store::json(&only);
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&def.name];
        if sql.contains("?2") {
            args.push(&only);
        }
        let rows: Vec<(i64, String, String)> = self
            .tx
            .prepare_cached(sql)?
            .query_map(&*args, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        rows.into_iter()
            .map(|(id, key, start)| {
                let (key, start) = (unjson(&key)?, unjson(&start)?);
                Ok(Of {
                    id,
                    def,
                    key,
                    start,
                })
            })
            .collect()
    }

    /// Tests a condition. `row` is what the record was at the time that is asked for.
    fn holds(
        &self,
        program: &Program,
        of: &Of,
        w: &Whenever,
        row: Option<(&str, Row)>,
    ) -> Result<bool, Fault> {
        let who = Who {
            agent: of.id,
            kind: &of.def.name,
            work: None,
            event: None,
            turn: 0,
        };
        let mut turn = Turn::new(self, program, program, Some(who));
        let mut frame = Frame::new(w.cond.slots, of.key.clone(), of.start.clone());
        if let Some((data, row)) = row {
            frame.set(crate::program::FIRST_SLOT, turn.as_it_was(data, row));
        }
        turn.test(&w.cond, &mut frame)
    }

    fn look(&self, program: &Program, hash: &str, of: &Of, w: &Whenever, runs: bool) -> Res<()> {
        let name = &of.def.works[w.work].name;
        let holds = match self.holds(program, of, w, None) {
            Ok(holds) => holds,
            Err(Fault::Engine(e)) => return Err(e),
            Err(Fault::Error(why)) => {
                return self.report(
                    of.id,
                    &format!("The condition of `{name}` failed: {why}{}", self.place()),
                );
            }
        };
        let was: Option<bool> = self
            .tx
            .prepare_cached("SELECT holds FROM karta_whenever WHERE agent = ?1 AND item = ?2")?
            .query_row(params![of.id, name], |r| r.get(0))
            .optional()?;
        if was == Some(holds) {
            return Ok(());
        }
        self.tx
            .prepare_cached("INSERT OR REPLACE INTO karta_whenever VALUES (?1, ?2, ?3)")?
            .execute(params![of.id, name, holds])?;
        if holds && was.is_some() && runs {
            self.queue_own(of.id, hash, w.work, name, &[])?;
        }
        Ok(())
    }

    fn look_at_records(
        &self,
        program: &Program,
        hash: &str,
        of: &Of,
        w: &Whenever,
        changes: &[&Entry],
    ) -> Res<()> {
        let Some(data) = changes.first().map(|e| e.data.as_str()) else {
            return Ok(());
        };
        let Some(def) = program.data.iter().find(|d| d.name == data) else {
            return Ok(());
        };
        let name = &of.def.works[w.work].name;
        for (i, e) in changes.iter().enumerate() {
            // A step counts as one change of each record: from its first state to its last.
            if changes[..i].iter().any(|before| before.id == e.id) {
                continue;
            }
            let last = changes.iter().rfind(|after| after.id == e.id);
            let Some(last) = last.filter(|l| l.new.is_some()) else {
                continue;
            };
            let Some(new) = &last.new else { continue };
            if self.put_back(last)? {
                continue;
            }
            let row = |p: &Past| Row {
                id: e.id.clone(),
                version: p.version,
                created: p.created,
                changed: p.changed,
                values: p.values(def, self.now),
            };
            match self.holds(program, of, w, Some((data, row(new)))) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(Fault::Engine(e)) => return Err(e),
                Err(Fault::Error(why)) => {
                    self.report(
                        of.id,
                        &format!("The condition of `{name}` failed: {why}{}", self.place()),
                    )?;
                    continue;
                }
            }
            if let Some(old) = &e.old {
                match self.holds(program, of, w, Some((data, row(old)))) {
                    Ok(true) => continue,
                    // What could not be told before was not a yes.
                    Ok(false) | Err(Fault::Error(_)) => {}
                    Err(Fault::Engine(e)) => return Err(e),
                }
            }
            let record = Value::Ref(data.into(), e.id.clone());
            self.queue_own(of.id, hash, w.work, name, &[record])?;
        }
        Ok(())
    }
}

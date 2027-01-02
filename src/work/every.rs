//! `every`: when each is due next. The rows are saved, so a restart forgets none of them.

use rusqlite::{OptionalExtension, params};

use super::{Desk, Res};
use crate::program::{AgentDef, Every, Program, When};
use crate::store::{json, next_turn};
use crate::value::Value;
use crate::zone;

pub const SCHEMA: &str = "
-- When each `every` of each agent is due next.
CREATE TABLE IF NOT EXISTS karta_every (
  agent INTEGER NOT NULL, item TEXT NOT NULL, next INTEGER NOT NULL,
  PRIMARY KEY (agent, item)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS karta_every_next ON karta_every(next);
";

impl Desk<'_> {
    /// Fits the saved times to a new program, or to a changed time zone. A time that has
    /// passed meanwhile stays, so that it still runs, once.
    pub fn plan(&self, program: &Program) -> Res<()> {
        let old: Vec<(i64, String, String)> = self
            .tx
            .prepare(
                "SELECT e.agent, e.item, a.kind FROM karta_every e
                 JOIN karta_agents a ON a.id = e.agent",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (agent, item, kind) in old {
            let def = program.agent(&kind);
            if !def.is_some_and(|d| d.every.iter().any(|e| d.works[e.work].name == item)) {
                self.tx
                    .prepare_cached("DELETE FROM karta_every WHERE agent = ?1 AND item = ?2")?
                    .execute(params![agent, item])?;
            }
        }
        for def in program.agents.iter().filter(|d| !d.every.is_empty()) {
            let agents: Vec<i64> = self
                .tx
                .prepare("SELECT id FROM karta_agents WHERE kind = ?1")?
                .query_map([&def.name], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            for agent in agents {
                self.plan_agent(agent, def)?;
            }
        }
        Ok(())
    }

    pub fn plan_agent(&self, agent: i64, def: &AgentDef) -> Res<()> {
        for every in &def.every {
            let item = &def.works[every.work].name;
            let Some(next) = self.due_after(every, self.now) else {
                continue;
            };
            // Only a time of day depends on the zone. The others count from where they are.
            let moves = matches!(every.when, When::At { .. });
            self.tx
                .prepare_cached(
                    "INSERT INTO karta_every VALUES (?1, ?2, ?3)
                     ON CONFLICT DO UPDATE SET next = ?3 WHERE ?4 AND next > ?5",
                )?
                .execute(params![agent, item, next, moves, self.now])?;
        }
        Ok(())
    }

    fn due_after(&self, every: &Every, last: i64) -> Option<i64> {
        let zone = zone::find(&self.settings.time_zone)?;
        zone::next(&every.when, last, self.now.max(last), &zone)
    }

    /// Queues what is due. However many times were missed, it runs once.
    pub fn run_every(&self, program: &Program, hash: &str) -> Res<bool> {
        let due: Option<(i64, String, i64, String)> = self
            .tx
            .prepare_cached(
                "SELECT e.agent, e.item, e.next, a.kind FROM karta_every e
                 JOIN karta_agents a ON a.id = e.agent
                 WHERE e.next <= ?1 ORDER BY e.next, e.agent LIMIT 1",
            )?
            .query_row([self.now], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        let Some((agent, item, last, kind)) = due else {
            return Ok(false);
        };
        let found = program.agent(&kind).and_then(|d| {
            let every = d.every.iter().find(|e| d.works[e.work].name == item)?;
            Some((every, self.due_after(every, last)?))
        });
        let Some((every, next)) = found else {
            self.tx
                .prepare_cached("DELETE FROM karta_every WHERE agent = ?1 AND item = ?2")?
                .execute(params![agent, item])?;
            return Ok(true);
        };
        self.tx
            .prepare_cached("UPDATE karta_every SET next = ?3 WHERE agent = ?1 AND item = ?2")?
            .execute(params![agent, item, next])?;
        // One that is still waiting for its turn stands for this one too. While the person of
        // this agent is being forgotten nothing new begins, as that waits for all that runs.
        let waits: bool = self
            .tx
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM karta_work
                 WHERE agent = ?1 AND name = ?2 AND state = 'queued')
                 OR EXISTS (SELECT 1 FROM karta_agents a JOIN karta_forget f
                   ON a.key IN (json_object('Person', f.person), json_object('Text', f.person),
                                json_object('Id', f.person))
                   WHERE a.id = ?1)",
            )?
            .query_row(params![agent, item], |r| r.get(0))?;
        if !waits {
            self.queue_own(agent, hash, every.work, &item, &[])?;
        }
        Ok(true)
    }

    /// Queues work that no event began.
    pub fn queue_own(
        &self,
        agent: i64,
        hash: &str,
        place: usize,
        name: &str,
        inputs: &[Value],
    ) -> Res<()> {
        self.tx
            .prepare_cached(
                "INSERT INTO karta_work (agent, name, base, is_on, place, policy, program, state,
                                         turn, by_case, inputs)
                 VALUES (?1, ?2, ?2, 0, ?3, 'Queue', ?4, 'queued', ?5, 0, ?6)",
            )?
            .execute(params![
                agent,
                name,
                place,
                hash,
                next_turn(self.tx)?,
                json(&inputs)
            ])?;
        self.settle(agent, name)
    }
}

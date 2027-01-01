//! Making agents.

use rusqlite::{OptionalExtension, params};

use super::{Desk, Res};
use crate::program::{AgentDef, HIDDEN, Program};
use crate::store::json;
use crate::value::Value;

impl Desk<'_> {
    pub fn find_agent(&self, kind: &str, key: &Value) -> Res<Option<i64>> {
        Ok(self
            .tx
            .prepare_cached("SELECT id FROM karta_agents WHERE kind = ?1 AND key = ?2")?
            .query_row([kind, &json(key)], |r| r.get(0))
            .optional()?)
    }

    /// Makes an agent that does not exist. `start` is the event that it starts with.
    pub fn make_agent(
        &self,
        def: &AgentDef,
        key: &Value,
        start: &Value,
        starter: &str,
    ) -> Res<i64> {
        self.tx
            .prepare_cached(
                "INSERT INTO karta_agents (kind, key, start, starter, at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![def.name, json(key), json(start), starter, self.now])?;
        let agent = self.tx.last_insert_rowid();
        self.plan_agent(agent, def)?;
        if def.name != HIDDEN {
            self.watch_new(agent, def)?;
        }
        Ok(agent)
    }

    /// What stands at the top of a program runs in an agent without a name, which is always
    /// there.
    pub fn make_hidden(&self, program: &Program) -> Res<()> {
        let key = Value::text("");
        if let Some(def) = program.agent(HIDDEN)
            && self.find_agent(HIDDEN, &key)?.is_none()
        {
            self.make_agent(def, &key, &Value::Unit, "")?;
        }
        Ok(())
    }
}

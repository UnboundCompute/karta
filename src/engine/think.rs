//! Asks the AI, and gives its answers to the work that waits for them.

use rusqlite::params;

use super::{Engine, MAX_OUT, MINUTE, Msg, Res, THINK_GRACE};
use crate::adapters::{ModelRequest, ModelResult, Part, Thought};
use crate::store::json;
use crate::turn::Question;
use crate::value::Value;

impl Engine {
    /// Starts the AI calls that are saved and not out yet. Never while a group is open, so
    /// that no call is made for something that a crash could still undo.
    pub(super) fn start_thinks(&self) -> Res<()> {
        let free = MAX_OUT.saturating_sub(self.thinks.borrow().len());
        if free == 0 {
            return Ok(());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, model, request FROM thinks WHERE state = 'asked' ORDER BY id",
        )?;
        let mut rows = stmt.query([])?;
        let mut new: Vec<(i64, String, String)> = Vec::new();
        while new.len() < free
            && let Some(r) = rows.next()?
        {
            let id = r.get(0)?;
            if !self.thinks.borrow().contains_key(&id) {
                new.push((id, r.get(1)?, r.get(2)?));
            }
        }
        for (id, model, question) in new {
            self.start_think(id, model, &question)?;
        }
        Ok(())
    }

    fn start_think(&self, id: i64, model: String, question: &str) -> Res<()> {
        let Question { role, parts } = Question::read(question)?;
        // The newest program decides where a model runs, also for work that began before it.
        // One that is gone fails at once, so its time does not matter.
        let kind = self.kind_of_think(id)?;
        let def = self.options.settings.model_of(&self.newest(), &kind);
        let limit = def.as_ref().map_or(MINUTE, |m| m.timeout);
        let until = self.now() + limit + THINK_GRACE;
        let request = ModelRequest {
            id,
            model,
            agent: kind,
            role,
            parts: parts.into_iter().map(Part::Text).collect(),
            ..ModelRequest::default()
        };
        self.thinks.borrow_mut().insert(id, until);
        let (ai, back, hook) = (
            self.options.model.clone(),
            self.back.clone(),
            self.options.hook.clone(),
        );
        let failed = ModelResult::Failed("There was no room for another AI call".into());
        // The service has no key for "the same call again". If this process dies before the
        // answer is saved, the next one finds the call still asked and makes it again. Both
        // are paid for, but the work only ever sees one answer.
        self.launch(Msg::Thought(id, failed.into()), move || {
            let hook = |what: &str| hook.iter().for_each(|h| h(what));
            hook("before asking the AI");
            let thought = ai.think(&request);
            hook("after asking the AI");
            let _ = back.send(Msg::Thought(id, thought));
        });
        Ok(())
    }

    fn kind_of_think(&self, id: i64) -> Res<String> {
        let sql = "SELECT a.kind FROM thinks t JOIN work w ON w.id = t.work
                   JOIN agents a ON a.id = w.agent WHERE t.id = ?1";
        let mut stmt = self.conn.prepare_cached(sql)?;
        Ok(stmt.query_row([id], |r| r.get(0))?)
    }

    /// Saves the answer and gives it to its work in one step, so an answer that was saved is
    /// never asked for again. An answer for cancelled work is thrown away, but what it used is
    /// still counted.
    pub(super) fn finish_think(&self, id: i64, thought: &Thought) -> Res<()> {
        let value = match &thought.result {
            ModelResult::Answer(t) => Value::variant("Answer", Some(Value::Text(t.clone()))),
            ModelResult::Calls(_) | ModelResult::Refused => Value::variant("Refused", None),
            ModelResult::Cut => Value::variant("Cut", None),
            ModelResult::Invalid => Value::variant("Invalid", None),
            ModelResult::Failed(why) => Value::variant("Failed", Some(Value::Text(why.clone()))),
        };
        self.write("an AI answer", |desk| {
            if let Some(used) = thought.usage {
                desk.tx
                    .prepare_cached(
                        "INSERT INTO usage SELECT id, model, ?2, ?3, ?4 FROM thinks WHERE id = ?1",
                    )?
                    .execute(params![id, desk.now, used.input, used.output])?;
            }
            let n = desk
                .tx
                .prepare_cached(
                    "UPDATE thinks SET state = 'answered', answer = ?2
                     WHERE id = ?1 AND state = 'asked'",
                )?
                .execute(params![id, json(&value)])?;
            let (work, agent, frame): (i64, i64, Option<String>) = desk
                .tx
                .prepare_cached(
                    "SELECT w.id, w.agent, w.frame FROM thinks t JOIN work w ON w.id = t.work
                     WHERE t.id = ?1",
                )?
                .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            // The program may pass over a bad result in silence, so there is always a trace.
            if n > 0 && !matches!(thought.result, ModelResult::Answer(_)) {
                desk.log(agent, &format!("An AI call {}", value.ending()))?;
            }
            match frame {
                Some(frame) if n > 0 => desk.resume(work, &frame, value, "ready"),
                _ => desk.log(agent, "A late AI answer was thrown away"),
            }
        })
    }
}

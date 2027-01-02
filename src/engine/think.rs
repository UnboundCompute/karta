//! Asks the AI, and gives its answers to the work that waits for them.

use std::time::Duration;

use rusqlite::{OptionalExtension, params};

use super::gone;
use super::{Engine, MAX_OUT, MINUTE, Msg, Res, THINK_GRACE};
use crate::adapters::{ModelRequest, ModelResult, Part, Thought};
use crate::ai::{Piece, Question, Served, attached, spent};
use crate::program::ModelDef;
use crate::records::private::Pairs;

const DAY: i64 = 86_400_000;
/// How long the MCP servers may take to say which tools they have.
const LIST: i64 = 30_000;

/// An AI call that is out.
pub(super) struct Out {
    /// After this time nobody waits for it.
    pub(super) until: i64,
    /// What answers it, as the call itself may be deleted before the answer comes.
    model: Option<ModelDef>,
}

impl Out {
    /// The answer is there and waits for a slow database, so no time is up any more.
    pub(super) fn held(out: Option<Self>) -> Self {
        let model = out.and_then(|o| o.model);
        let until = i64::MAX;
        Self { until, model }
    }
}

impl Engine {
    /// Starts the AI calls that are saved and not out yet. Never while a group is open, so
    /// that no call is made for something that a crash could still undo.
    pub(super) fn start_thinks(&self) -> Res<()> {
        let free = MAX_OUT.saturating_sub(self.thinks.borrow().len());
        if free == 0 {
            return Ok(());
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, request FROM karta_thinks WHERE state = 'asked' ORDER BY id",
        )?;
        let mut rows = stmt.query([])?;
        let mut new: Vec<(i64, String)> = Vec::new();
        while new.len() < free
            && let Some(r) = rows.next()?
        {
            let id = r.get(0)?;
            if !self.thinks.borrow().contains_key(&id) {
                new.push((id, r.get(1)?));
            }
        }
        for (id, question) in new {
            let done = self.start_think(id, Question::read(&question)?);
            if done.as_ref().is_err_and(gone::is_missing) {
                self.thinks.borrow_mut().remove(&id);
            }
            self.or_end(done, gone::Piece::Think(id))?;
        }
        Ok(())
    }

    fn start_think(&self, id: i64, question: Question) -> Res<()> {
        // The newest program decides where a model runs, also for work that began before it.
        // One that is gone fails at once, so its time does not matter.
        let Some((kind, def)) = self.asks(id)? else {
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        };
        let limit = def.as_ref().map_or(MINUTE, |m| m.timeout);
        let list = if question.served.is_empty() { 0 } else { LIST };
        let until = self.now() + limit + list + THINK_GRACE;
        let model = def.clone();
        self.thinks.borrow_mut().insert(id, Out { until, model });
        if let Some(why) = self.spent_all(&kind)? {
            let _ = self
                .back
                .send(Msg::Thought(id, ModelResult::Failed(why).into()));
            return Ok(());
        }
        let parts = question.parts.iter().map(|p| {
            Ok(match p {
                Piece::Text(t) => Part::Text(t.clone()),
                Piece::File(f) => Part::File(attached(&self.conn, f)?),
            })
        });
        let mut request = ModelRequest {
            id,
            model: def.map(|m| m.name).unwrap_or_default(),
            agent: kind,
            role: question.role.clone(),
            parts: parts.collect::<Res<_>>()?,
            answer: question.answer.clone(),
            tools: question.tools.clone(),
            rounds: crate::ai::rounds(&self.conn, id)?,
        };
        let keeper: i64 = self
            .conn
            .prepare_cached(
                "SELECT CASE work WHEN 0 THEN -event ELSE work END FROM karta_thinks WHERE id = ?1",
            )?
            .query_row([id], |r| Ok(r.get::<_, Option<i64>>(0)?.unwrap_or(0)))?;
        let pairs = Pairs::of(&self.conn, keeper)?;
        let (ai, chat, back, hook) = (
            self.options.model.clone(),
            self.options.chat.clone(),
            self.back.clone(),
            self.options.hook.clone(),
        );
        let (servers, program) = (self.servers.clone(), self.newest());
        let failed = ModelResult::Failed("There was no room for another AI call".into());
        // The service has no key for "the same call again". If this process dies before the
        // answer is saved, the next one finds the call still asked and makes it again. Both
        // are paid for, but the work only ever sees one answer.
        self.launch(Msg::Thought(id, failed.into()), move || {
            let hook = |what: &str| hook.iter().for_each(|h| h(what));
            hook("before asking the AI");
            let (asked, hidden) = (&question.served, &question.hidden);
            let within = Duration::from_millis(LIST.unsigned_abs());
            let served = Served::add(&mut request, asked, hidden, (&servers, &program), within);
            let served = match served {
                Ok(s) => s,
                Err(why) => {
                    let _ = back.send(Msg::Thought(id, ModelResult::Failed(why).into()));
                    return;
                }
            };
            let mut thought = match &question.live {
                Some(to) => {
                    // They see the real values, also when one comes in two pieces.
                    let mut held = String::new();
                    let mut live = |text: Option<&str>| match text {
                        Some(text) => match &*pairs.restore_next(&mut held, text) {
                            "" => {}
                            text => chat.live(to, id, Some(text)),
                        },
                        None => {
                            held.clear();
                            chat.live(to, id, None);
                        }
                    };
                    let thought = ai.think_live(&request, &mut live);
                    chat.live_end(id);
                    thought
                }
                None => ai.think(&request),
            };
            served.name(&mut thought);
            hook("after asking the AI");
            let _ = back.send(Msg::Thought(id, thought));
        });
        Ok(())
    }

    /// The kind of agent that asks, and the model that answers it. `None` if the call is gone.
    fn asks(&self, id: i64) -> Res<Option<(String, Option<ModelDef>)>> {
        let sql = "SELECT a.kind FROM karta_thinks t LEFT JOIN karta_work w ON w.id = t.work
                   JOIN karta_agents a ON a.id = COALESCE(t.agent, w.agent) WHERE t.id = ?1";
        let mut stmt = self.conn.prepare_cached(sql)?;
        let kind: Option<String> = stmt.query_row([id], |r| r.get(0)).optional()?;
        Ok(kind.map(|kind| {
            let def = self.options.settings.model_of(&self.newest(), &kind);
            (kind, def)
        }))
    }

    /// Says why no AI call may start, if the writer set a limit of money for a day and it is
    /// reached. Days are those of UTC. Calls that are out already still add to the sum.
    fn spent_all(&self, kind: &str) -> Res<Option<String>> {
        let settings = &self.options.settings;
        let common = settings.common.limits.ai_cost_per_day;
        let own = settings.limits(kind).ai_cost_per_day;
        let now = self.now();
        let today = now - now.rem_euclid(DAY);
        let full = |most: Option<i64>, kind| -> Res<bool> {
            Ok(match most {
                Some(most) => spent(&self.conn, today, kind)? >= most,
                None => false,
            })
        };
        if full(common, None)? || (own != common && full(own, Some(kind))?) {
            return Ok(Some("The limit `ai_cost_per_day` is reached".into()));
        }
        Ok(None)
    }

    /// Saves the answer and what follows from it in one step, so an answer that was saved is
    /// never asked for again. What it used is counted even if nobody waits for it any more, or
    /// if the person whom it was for is forgotten and the call deleted.
    pub(super) fn finish_think(&self, id: i64, out: Option<&Out>, thought: &Thought) -> Res<()> {
        let piece = gone::Piece::Think(id);
        match self.save_thought(id, out, thought) {
            Ok(false) => self.nobody_waits(piece),
            done => self.or_end(done.map(|_| ()), piece),
        }
    }

    /// Says if the call is still there.
    fn save_thought(&self, id: i64, out: Option<&Out>, thought: &Thought) -> Res<bool> {
        let asks = self.asks(id)?;
        let is_there = asks.is_some();
        let def = match out {
            Some(out) => out.model.clone(),
            None => asks.and_then(|(_, def)| def),
        };
        let newest = self.newest();
        self.write("an AI answer", |desk| {
            if let Some(used) = thought.usage {
                let cost = def
                    .as_ref()
                    .and_then(|m| desk.settings.cost(m, used.input, used.output));
                let model = def.map(|m| m.name).unwrap_or_default();
                desk.tx
                    .prepare_cached(
                        "INSERT INTO karta_usage (think, model, at, input, output, cost)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )?
                    .execute(params![id, model, desk.now, used.input, used.output, cost])?;
            }
            if !is_there {
                return Ok(false);
            }
            let agent = "SELECT agent FROM karta_thinks WHERE id = ?1";
            let agent: Option<i64> = desk
                .tx
                .prepare_cached(agent)?
                .query_row([id], |r| r.get(0))?;
            desk.look_at_asks(agent.unwrap_or(0))?;
            desk.take_answer(&newest, id, &thought.result)?;
            Ok(true)
        })
    }
}

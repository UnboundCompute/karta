//! What reaches beyond the turn: actions, AI calls, counts and new work.

use rusqlite::params;

use super::frame::Question;
use super::{Res, Turn, error, weigh};
use crate::adapters::Letter;
use crate::gate;
use crate::store::{Fault, json};
use crate::value::Value;

const MAX_INPUTS: usize = 2 << 20;

impl<'a> Turn<'a> {
    /// Reaches another service, from the code of an action.
    pub(super) fn reach(&mut self, what: &str, names: &[String], args: Vec<Value>) -> Res<Value> {
        let Some(hands) = &mut self.outside else {
            return error(format!("`{what}` can only be used in an action"));
        };
        let v = hands.call(what, names.iter().cloned().zip(args).collect());
        self.checked(v.or_else(error)?)
    }

    pub(super) fn count(
        &mut self,
        action: &str,
        names: &[String],
        values: &[Value],
        window: Option<i64>,
    ) -> Res<i64> {
        if self.counting.zero {
            return Ok(0);
        }
        // Names of inputs come from the compiler's own list, so they are safe inside a path.
        let filter: String = (0..names.len())
            .map(|i| format!(" AND json_extract(inputs, '$.{}') = ?{}", names[i], i + 5))
            .collect();
        let mut args: Vec<rusqlite::types::Value> = vec![
            action.to_string().into(),
            self.counting.agent.into(),
            self.counting.except.unwrap_or(0).into(),
            // A place that is not sent yet counts as sent now.
            window
                .map(|w| self.counting.at.saturating_sub(w))
                .unwrap_or(i64::MIN)
                .into(),
        ];
        args.extend(values.iter().map(|v| gate::fingerprint(v).into()));
        let from = format!(
            "FROM places WHERE name = ?1 AND (?2 IS NULL OR agent = ?2) AND action <> ?3
             AND (COALESCE(at, {}) > ?4 OR ?4 = {}){filter}",
            self.desk.now,
            i64::MIN
        );
        let tx = self.desk.tx;
        if let (Some(w), Some(ends)) = (window, self.ends.as_mut()) {
            let mut stmt = tx.prepare(&format!("SELECT COALESCE(at, {}) {from}", self.desk.now))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(&args), |r| r.get::<_, i64>(0))?;
            for at in rows {
                ends.push(at?.saturating_add(w));
            }
        }
        let n: i64 = tx
            .prepare(&format!("SELECT COUNT(*) {from}"))?
            .query_row(rusqlite::params_from_iter(&args), |r| r.get(0))?;
        self.spend(16 + usize::try_from(n).unwrap_or(0) / 16)?;
        Ok(n)
    }

    /// Asks for an action. The rules are checked and the place of `count` is taken here, in
    /// the transaction of the turn, so two actions can never share the last place.
    pub(super) fn act(
        &mut self,
        action: &str,
        names: Option<&[String]>,
        args: Vec<Value>,
        read: bool,
    ) -> Res<(i64, Option<Value>)> {
        let who = self.who()?;
        let outside = names.is_some();
        // Only the chat page gets a finished letter. All others make theirs when they run.
        let bytes = match (names, args.as_slice()) {
            (Some(_), _) => Vec::new(),
            (None, [Value::Person(to), Value::Text(text)]) => serde_json::to_vec(&Letter {
                to: to.clone(),
                text: text.clone(),
            })
            .map_err(|e| Fault::Error(e.to_string()))?,
            _ => return error(format!("`{action}` was given something of the wrong kind")),
        };
        let size: usize = args.iter().map(|v| weigh(v).0).sum();
        self.spend(64 + size)?;
        let chat = || vec!["to".to_string(), "text".to_string()];
        let names = names.map_or_else(chat, <[String]>::to_vec);
        let inputs: Vec<(String, Value)> = names.into_iter().zip(args).collect();
        let saved = json(&inputs);
        if saved.len() > MAX_INPUTS {
            return error(format!("`{action}` was given more than 2 MB"));
        }
        let why = gate::check(
            self.desk,
            self.newest,
            who.agent,
            who.kind,
            action,
            &inputs,
            None,
        )?;
        let tx = self.desk.tx;
        tx.prepare_cached(
            "INSERT INTO actions (key, agent, work, turn, event, by_case, action, inputs, bytes,
                                  read, state)
             VALUES (lower(hex(randomblob(16))), ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'asked')",
        )?
        .execute(params![
            who.agent,
            who.work,
            who.turn,
            who.event,
            who.work.is_none(),
            action,
            saved,
            bytes,
            read
        ])?;
        let id = tx.last_insert_rowid();
        if outside {
            // The code of this version goes on with it, also after a change of the program.
            tx.prepare_cached("INSERT INTO outside (action, program) VALUES (?1, ?2)")?
                .execute(params![id, self.program.hash()])?;
        }
        if let Some(why) = why {
            let result = Value::variant("Blocked", Some(why));
            if read {
                // The code itself gets the result, so it is not handed over as usual.
                tx.prepare_cached(
                    "UPDATE actions SET state = 'blocked', result = ?2 WHERE id = ?1",
                )?
                .execute(params![id, json(&result)])?;
                let text = format!("`{action}` {}", result.ending());
                self.desk.log(who.agent, &text)?;
            } else {
                self.desk
                    .end_action(id, "blocked", Some(result.clone()), "")?;
            }
            return Ok((id, Some(result)));
        }
        gate::take_place(self.desk, id, who.agent, action, &inputs)?;
        Ok((id, None))
    }

    pub(super) fn think(&mut self, parts: &[Value]) -> Res<i64> {
        let who = self.who()?;
        let Some(work) = who.work else {
            return error("A case cannot use the AI");
        };
        let model = self.program.agent(who.kind).and_then(|a| a.model.clone());
        let mut question = Question::default();
        question.add(parts);
        self.spend(question.parts.iter().map(|p| p.len() / 16).sum())?;
        self.desk
            .tx
            .prepare_cached(
                "INSERT INTO thinks (work, model, request, state) VALUES (?1, ?2, ?3, 'asked')",
            )?
            .execute(params![work, model.unwrap_or_default(), json(&question)])?;
        Ok(self.desk.tx.last_insert_rowid())
    }

    pub(super) fn start(&mut self, place: usize, inputs: &[Value]) -> Res<()> {
        let who = self.who()?;
        let program = self.program;
        let Some(work) = program.agent(who.kind).and_then(|a| a.works.get(place)) else {
            return error("The program is damaged: unknown work");
        };
        let saved = json(&inputs);
        self.spend(64 + saved.len() / 16)?;
        self.desk
            .tx
            .prepare_cached(
                "INSERT INTO work (agent, name, base, is_on, place, policy, program, state, event,
                                   turn, by_case, inputs)
                 VALUES (?1, ?2, ?2, 0, ?3, 'Queue', ?4, 'queued', ?5, ?6, ?7, ?8)",
            )?
            .execute(params![
                who.agent,
                work.name,
                place,
                program.hash(),
                who.event,
                who.turn,
                who.work.is_none(),
                saved
            ])?;
        self.touched.push(work.name.clone());
        Ok(())
    }
}

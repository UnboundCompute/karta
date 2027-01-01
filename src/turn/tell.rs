//! What one agent says to another. It is saved as an event, in the transaction of the turn.

use rusqlite::{OptionalExtension, params};

use super::frame::Frame;
use super::undo::Undo;
use super::{End, Res, Turn, error};
use crate::records::private;
use crate::store::json;
use crate::value::Value;

const MAX_PAYLOAD: usize = 2 << 20;
/// Agents that answer a question by asking the next one would never come to an end.
const MAX_ASKS: i64 = 100;

impl<'a> Turn<'a> {
    /// Takes the key of an agent, and then the event if there is one.
    pub(super) fn tell(&mut self, f: &mut Frame, agent: &str, event: Option<&str>) -> Res<()> {
        let payload = match event {
            Some(_) => f.pop()?,
            None => Value::Unit,
        };
        let key = f.pop()?;
        let to = (agent.to_string(), key);
        let seq = self.save_told(&to, "tell", event.unwrap_or(""), payload, 0)?;
        self.changed(f, Undo::Event(seq));
        Ok(())
    }

    /// Asks another agent, and waits until it has answered. If there are too many questions
    /// inside each other, the code goes on with that as the result.
    pub(super) fn ask_agent(&mut self, f: &mut Frame, agent: &str) -> Res<Option<End>> {
        let (text, key) = (f.pop()?, f.pop()?);
        let who = self.who()?;
        let Some(work) = who.work else {
            return error("A case cannot use `ask`");
        };
        let depth = self.asked_before()? + 1;
        if depth > MAX_ASKS {
            let why = format!("This is question {depth} that came from another question");
            self.desk.report(who.agent, &why)?;
            f.push(Value::variant("Failed", Some(Value::Text(why))));
            return Ok(None);
        }
        let asker = self.desk.address(who.agent)?;
        let question = Value::Record(vec![
            ("from".into(), Value::Person(asker.clone())),
            ("text".into(), text),
        ]);
        let to = (agent.to_string(), key);
        let seq = self.save_told(&to, "ask", "Message", question, depth)?;
        self.desk.add_ask(work, seq, &asker)?;
        self.changed(f, Undo::Event(seq));
        Ok(Some(End::Wait(None)))
    }

    /// How many questions inside each other have led to this work. One that was told
    /// something answers nobody, so it counts anew.
    fn asked_before(&self) -> Res<i64> {
        let sql = "SELECT COALESCE(depth, 0) FROM karta_events WHERE seq = ?1";
        let mut stmt = self.desk.tx.prepare_cached(sql)?;
        let found = stmt.query_row([self.who()?.event], |r| r.get(0));
        Ok(found.optional()?.unwrap_or(0))
    }

    fn save_told(
        &mut self,
        to: &(String, Value),
        how: &str,
        event: &str,
        mut payload: Value,
        depth: i64,
    ) -> Res<i64> {
        let who = self.who()?;
        let tx = self.desk.tx;
        let id: String = tx.query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))?;
        let id = format!("{how}-{id}");
        if let (Value::Record(fields), "Message") = (&mut payload, event)
            && !fields.iter().any(|(n, _)| n == "id")
        {
            fields.insert(0, ("id".into(), Value::Id(id.clone())));
        }
        let saved = json(&payload);
        self.spend(64 + saved.len() / 16)?;
        if saved.len() > MAX_PAYLOAD {
            return error(format!("`{}` was told more than 2 MB", to.0));
        }
        // It happens for the same person, so the other agent shows no more than this one may.
        let sender = self.viewer()?.unwrap_or_default();
        tx.prepare_cached(
            "INSERT INTO karta_events (id, kind, sender, payload, at, stage, target, turn, depth)
             VALUES (?1, ?2, ?3, ?4, ?5, 'new', ?6, ?7, ?8)",
        )?
        .execute(params![
            id,
            event,
            sender,
            saved,
            self.desk.now,
            json(to),
            who.turn,
            depth
        ])?;
        let seq = tx.last_insert_rowid();
        if let Some(from) = self.secret_keeper() {
            private::hand_on(tx, from, -seq, &saved)?;
        }
        Ok(seq)
    }
}

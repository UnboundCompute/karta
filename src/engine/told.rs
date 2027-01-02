//! Events that one agent has sent to another.

use rusqlite::params;

use super::events::{Event, end_event};
use super::gone::{Piece, is_missing};
use super::{Engine, Res};
use crate::ast::RouteKind;
use crate::records::outside::{Key, Whose};
use crate::store::{unjson, write_report};
use crate::value::Value;
use crate::work::{Answer, Desk};

impl Engine {
    /// Gives the event to its agent, and makes that one if it is not there. What the agent
    /// asks of events from outside, such as `receives ... if`, was decided by who sent this.
    pub(super) fn route_told(&self, e: &Event, target: &str) -> Res<()> {
        let (hash, program) = self.newest.borrow().clone();
        self.write("where an event goes", |desk| {
            let (kind, key): (String, Value) = unjson(target)?;
            let name = format!("{kind}({})", key.show());
            let Some(def) = program.agent(&kind) else {
                let why = format!("The program has no agent `{kind}` any more");
                return not_given(desk, e, &name, &why);
            };
            let starts = |r: &&crate::program::Route| r.kind == RouteKind::StartsOn;
            let on: Vec<_> = def.routes.iter().filter(starts).collect();
            let fits = on.iter().any(|r| r.event == e.kind);
            let agent = match desk.find_agent(&kind, &key)? {
                Some(agent) => {
                    let mut others = def.routes.iter().filter(|r| r.event == e.kind);
                    if fits && others.all(|r| r.kind == RouteKind::StartsOn) {
                        let why = format!("It only starts on `{}`, and is running", e.kind);
                        if desk.fail_ask(e.seq, &format!("`{name}` cannot be asked. {why}"))? {
                            return end_event(desk, e.seq, "repeat");
                        }
                        let text =
                            format!("The event {} came again for an agent that is running", e.id);
                        desk.log(agent, &text)?;
                        return end_event(desk, e.seq, "repeat");
                    }
                    agent
                }
                None if !on.is_empty() && !fits => {
                    let events: Vec<_> = on.iter().map(|r| format!("`{}`", r.event)).collect();
                    let why = format!("It has not started, and starts on {}", events.join(" or "));
                    if e.kind.is_empty() || desk.is_ask(e.seq)? {
                        return not_given(desk, e, &name, &why);
                    }
                    // As for a message that comes too early.
                    desk.tx
                        .prepare_cached("UPDATE karta_events SET stage = 'held' WHERE seq = ?1")?
                        .execute([e.seq])?;
                    return Ok(());
                }
                None => {
                    let agent = desk.make_agent(def, &key, &e.payload, &e.sender)?;
                    release(desk)?;
                    agent
                }
            };
            desk.tx
                .prepare_cached("UPDATE karta_events SET agent = ?2 WHERE seq = ?1")?
                .execute([e.seq, agent])?;
            if e.kind.is_empty() {
                return end_event(desk, e.seq, "started");
            }
            desk.ask_reached(e.seq, agent)?;
            let from = match e.payload.field("from") {
                Some(Value::Person(from)) => from,
                _ => &e.sender,
            };
            give(desk, e, agent, &hash, from)
        })
    }

    /// An answer goes to the agent that has asked, and not to the chat. Says if this was one.
    pub(super) fn send_to_agent(
        &self,
        desk: &Desk,
        id: i64,
        agent: i64,
        action: &str,
        inputs: &[(String, Value)],
    ) -> Res<bool> {
        let ("send", [(_, Value::Person(to)), (_, Value::Text(text))]) = (action, inputs) else {
            return Ok(false);
        };
        if !desk.is_agent(to) {
            return Ok(false);
        }
        let (event, work) = desk
            .tx
            .prepare_cached("SELECT event, work FROM karta_actions WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let answer = Answer {
            event,
            work,
            to,
            text,
        };
        if !desk.answer_ask(&answer)? {
            let why = Value::Text(format!("`{to}` does not wait for an answer"));
            let failed = Value::variant("Failed", Some(why));
            desk.end_action(id, "failed", Some(failed), "")?;
            return Ok(true);
        }
        crate::ai::said(desk, agent, to, text, work.or(event.map(|e| -e)))?;
        desk.tx
            .prepare_cached("UPDATE karta_places SET at = ?2 WHERE action = ?1")?
            .execute([id, desk.now])?;
        let done = Value::variant("Done", Some(Value::variant("Sent", None)));
        desk.end_action(id, "done", Some(done), "")?;
        Ok(true)
    }

    /// Ends questions that can have no answer any more.
    pub(super) fn step_asks(&self) -> Res<bool> {
        let any: bool = self
            .conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM karta_asks WHERE look = 1)")?
            .query_row([], |r| r.get(0))?;
        if any {
            let key = Key::new("question", 0);
            let done = self.apart(&key, || Ok(Whose::default()), || self.check_ask())?;
            return Ok(done.is_some());
        }
        Ok(false)
    }

    fn check_ask(&self) -> Res<()> {
        let done = self.write("an open question", |desk| desk.check_ask());
        if !done.as_ref().is_err_and(is_missing) {
            return done.map(|_| ());
        }
        let sql = "SELECT MIN(work) FROM karta_asks WHERE look = 1";
        let work = self.conn.query_row(sql, [], |r| r.get(0))?;
        self.end_piece(Piece::Work(work))?;
        // Nothing may be left that is looked at again.
        self.write_only("an open question", |desk| -> Res<()> {
            let sql = "DELETE FROM karta_asks WHERE work = ?1";
            desk.tx.execute(sql, [work])?;
            Ok(())
        })
    }
}

/// From here on the event belongs to its agent. `from` is whom the chat is with.
pub(super) fn give(desk: &Desk, e: &Event, agent: i64, hash: &str, from: &str) -> Res<()> {
    desk.tx
        .prepare_cached(
            "UPDATE karta_events SET stage = 'cases', agent = ?2, program = ?3 WHERE seq = ?1",
        )?
        .execute(params![e.seq, agent, hash])?;
    if let Some(Value::Text(text)) = e.payload.field("text")
        && !from.is_empty()
    {
        let text = with_files(text, &e.payload);
        crate::ai::heard(desk, agent, from, &text, e.seq)?;
    }
    Ok(())
}

/// The words of a message and the names of its files, for the chat that `reply` reads later.
fn with_files(text: &str, message: &Value) -> String {
    let files = match message.field(crate::adapters::FILES) {
        Some(Value::List(files)) if !files.is_empty() => files.iter().map(Value::show),
        _ => return text.into(),
    };
    let names = files.collect::<Vec<_>>().join(", ");
    format!("{text} [with {names}]").trim_start().into()
}

/// An event that came too early may belong to an agent that is there now.
pub(super) fn release(desk: &Desk) -> Res<()> {
    let sql = "UPDATE karta_events SET stage = 'new' WHERE stage = 'held'";
    desk.tx.prepare_cached(sql)?.execute([])?;
    Ok(())
}

/// Who has asked hears of it. Otherwise it is a report.
fn not_given(desk: &Desk, e: &Event, name: &str, why: &str) -> Res<()> {
    if !desk.fail_ask(e.seq, &format!("`{name}` cannot be asked. {why}"))? {
        let what = match e.kind.as_str() {
            "" => "be started".into(),
            event => format!("be told `{event}`"),
        };
        let text = format!("`{name}` could not {what}. {why}");
        write_report(desk.tx, desk.now, "", false, &text)?;
    }
    end_event(desk, e.seq, "no agent")
}

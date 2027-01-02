//! Between the chat and the engine: hands over what was typed, and keeps what agents send.

use std::time::Duration;

use rusqlite::{Row, params};

use super::files;
use super::group::GROUP;
use super::names::clean_name;
use super::{No, Res, WebChat, enter};
use crate::adapters::{
    Chat, Clock, Happened, Incoming, SendRequest, SendResult, SystemClock, lock,
};
use crate::engine::Handle;
use crate::value::Value;
use crate::work::QUOTES;

impl WebChat {
    /// Gives typed messages to the engine in their order, until `close` is called or the
    /// engine has stopped. Only one thread may do this, or the order is lost.
    pub fn hand_over(&self, engine: &Handle) -> Res<()> {
        loop {
            let reader = lock(&self.reader);
            let next: Vec<Happened> = reader
                .prepare_cached(&format!(
                    "{INCOMING} WHERE m.taken = 0 ORDER BY m.seq LIMIT ?1"
                ))?
                .query_map([GROUP], happened)?
                .collect::<Result<_, _>>()?;
            let next = files::add(&reader, next)?;
            drop(reader);
            if lock(&self.open).1 {
                return Ok(());
            }
            if !next.is_empty() {
                let ids: Vec<String> = next.iter().map(|e| e.id.clone()).collect();
                self.hook("before handing over");
                // Comes back once all of them are saved there.
                engine.events(next)?;
                self.hook("after handing over");
                let marked = self.write("that it was taken", move |tx| {
                    let mut mark =
                        tx.prepare_cached("UPDATE karta_messages SET taken = 1 WHERE event = ?1")?;
                    for id in ids {
                        files::taken(tx, &id)?;
                        mark.execute([id])?;
                    }
                    Ok(())
                });
                if let Err(No::Broken(e)) = marked {
                    return Err(e);
                }
                continue;
            }
            let open = lock(&self.open);
            // Looks again now and then, for what another process saved here while it was
            // being replaced by this one.
            let (mut open, _) = self
                .changed
                .wait_timeout_while(open, Duration::from_secs(2), |o| !o.0 && !o.1)
                .unwrap_or_else(|e| e.into_inner());
            open.0 = false;
        }
    }

    /// Ends `hand_over`. What is not handed over yet waits in the file for the next run.
    pub fn close(&self) {
        lock(&self.open).1 = true;
        self.changed.notify_all();
    }

    pub fn is_closed(&self) -> bool {
        lock(&self.open).1
    }
}

const INCOMING: &str =
    "SELECT m.event, p.name, m.text, COALESCE(q.action, q.event) FROM karta_messages m
     JOIN karta_people p ON p.id = m.person LEFT JOIN karta_messages q ON q.seq = m.about";

fn incoming(r: &Row) -> Result<Incoming, rusqlite::Error> {
    Ok(Incoming {
        id: r.get(0)?,
        from: r.get(1)?,
        text: r.get(2)?,
    })
}

/// With the message that it quotes, by the name that the engine knows it by.
fn happened(r: &Row) -> Result<Happened, rusqlite::Error> {
    let mut all = Happened::from(incoming(r)?);
    if let (Some(id), Value::Record(fields)) = (r.get(3)?, &mut all.payload) {
        fields.push((QUOTES.into(), Value::Id(id)));
    }
    Ok(all)
}

impl WebChat {
    /// What an agent is writing to this person right now.
    pub fn live(&self, person: &str) -> Option<String> {
        self.live.of(person)
    }
}

impl Chat for WebChat {
    fn live(&self, to: &str, answer: i64, text: Option<&str>) {
        self.live.show(to, answer, text);
    }

    fn live_end(&self, answer: i64) {
        self.live.end(answer);
    }

    /// `raw` is the ID of a saved message. Who sent it was settled when it was saved.
    fn receive(&self, raw: &str) -> Option<Incoming> {
        lock(&self.reader)
            .prepare_cached(&format!("{INCOMING} WHERE m.event = ?1"))
            .and_then(|mut s| s.query_row([raw], incoming))
            .ok()
    }

    /// A message to a name that is not in the list is kept too, in a chat that can only be
    /// read. It happens when this file was deleted and the one of the engine was not. Failing
    /// would hide from a tester what the agent wanted to say, and to whom. Only a name that
    /// could never be in the list fails.
    fn send(&self, request: &SendRequest) -> SendResult {
        let failed = |why: String, every_attempt| SendResult::Failed { why, every_attempt };
        let Some(letter) = request.letter() else {
            return failed("The request cannot be read".into(), true);
        };
        if clean_name(&letter.to).as_ref() != Ok(&letter.to) {
            return failed("Nobody in this chat can have that name".into(), true);
        }
        let key = request.key.clone();
        let to = letter.to.clone();
        let saved = self.write("a delivery", move |tx| {
            let person = enter(tx, &letter.to, false)?;
            tx.prepare_cached(
                "INSERT INTO karta_messages (person, mine, text, at, action) VALUES (?1, 0, ?2, ?3, ?4)
                 ON CONFLICT (action) DO NOTHING",
            )?
            .execute(params![person, letter.text, SystemClock.now(), key])?;
            Ok(())
        });
        match saved {
            Ok(()) => {
                self.live.arrived(&to);
                SendResult::Done
            }
            Err(No::Wrong(why) | No::Clash(why)) => failed(why, false),
            // It may have failed after the disk had it. The same key makes a retry safe.
            Err(No::Broken(_)) => SendResult::Lost,
        }
    }

    /// The messages go. The name stays only if it is in the list of those who use this chat.
    fn forget(&self, person: &str) -> Result<(), String> {
        let name = person.to_string();
        let done = self.write("that a person is forgotten", move |tx| {
            tx.execute(
                "DELETE FROM karta_messages WHERE taken <> 0
                 AND person = (SELECT id FROM karta_people WHERE name = ?1)",
                [&name],
            )?;
            tx.execute(
                "DELETE FROM karta_attached WHERE message NOT IN (SELECT seq FROM karta_messages)",
                [],
            )?;
            tx.execute(
                "DELETE FROM karta_people WHERE name = ?1 AND NOT member",
                [&name],
            )?;
            Ok(())
        });
        done.map_err(|no| match no {
            No::Wrong(why) | No::Clash(why) => why,
            No::Broken(e) => e.to_string(),
        })
    }
}

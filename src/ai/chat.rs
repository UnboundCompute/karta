//! What each agent and each person said to each other, kept by Karta for `reply`.

use rusqlite::params;

use crate::records::private;
use crate::store::{EngineError, unjson};
use crate::work::Desk;

type Res<T> = Result<T, EngineError>;

/// A message that an agent received.
pub fn heard(desk: &Desk, agent: i64, person: &str, text: &str, event: i64) -> Res<()> {
    desk.tx
        .prepare_cached(
            "INSERT INTO karta_chat (agent, person, mine, text, at, event)
             VALUES (?1, ?2, 0, ?3, ?4, ?5)",
        )?
        .execute(params![agent, person, text, desk.now, event])?;
    Ok(())
}

/// A message of the agent that has reached the chat, and the work or event (with a minus)
/// that sent it.
pub fn said(desk: &Desk, agent: i64, person: &str, text: &str, by: Option<i64>) -> Res<()> {
    desk.tx
        .prepare_cached(
            "INSERT INTO karta_chat (agent, person, mine, text, at) VALUES (?1, ?2, 1, ?3, ?4)",
        )?
        .execute(params![agent, person, text, desk.now])?;
    if let Some(by) = by {
        private::tag_message(desk.tx, by, desk.tx.last_insert_rowid())?;
    }
    Ok(())
}

/// The chat before one message of a person.
pub struct History<'a> {
    pub agent: i64,
    pub person: &'a str,
    /// The event of that message. It and what the person wrote after it are left out.
    pub event: i64,
    /// How many of the last messages.
    pub last: usize,
    /// The work that reads it, or its event with a minus. Private values in the chat are
    /// private for it too.
    pub keeper: Option<i64>,
}

/// One line for each message, oldest first. More lines of one message are moved in, so that
/// nobody can write a line that looks like one of the agent.
pub fn history(desk: &Desk, of: &History) -> Res<String> {
    let mut stmt = desk.tx.prepare_cached(
        "SELECT mine, text, private FROM karta_chat WHERE agent = ?1 AND person = ?2
           AND (mine OR event IS NULL OR event < ?3) ORDER BY id DESC LIMIT ?4",
    )?;
    let last = i64::try_from(of.last).unwrap_or(i64::MAX);
    let rows = stmt.query_map(params![of.agent, of.person, of.event, last], |r| {
        let private: Option<String> = r.get(2)?;
        Ok((r.get::<_, bool>(0)?, r.get::<_, String>(1)?, private))
    })?;
    let mut lines = Vec::new();
    for row in rows {
        let (mine, text, private) = row?;
        if let (Some(keeper), Some(private)) = (of.keeper, private) {
            for (field, value) in unjson::<Vec<(String, String)>>(&private)? {
                private::note(desk.tx, keeper, &field, &value)?;
            }
        }
        // Not "You:", because somebody may be called that.
        let who = if mine { "Your answer" } else { of.person };
        lines.push(format!("{who}: {}", text.trim().replace('\n', "\n  ")));
    }
    lines.reverse();
    Ok(lines.join("\n"))
}

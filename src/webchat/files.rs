//! Files that a person sends. Their bytes are here only until the engine has them, as the page
//! shows names and no more.

use rusqlite::{Connection, params};

use super::{No, Res};
use crate::adapters::{Attached, Happened};
use crate::ai::MOST_BYTES;

pub const MOST_FILES: usize = 5;
/// Files in the memory at once while typed messages are handed over.
const AT_ONCE: usize = 2 * MOST_BYTES;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS karta_attached (
  message INTEGER NOT NULL, place INTEGER NOT NULL,
  name TEXT NOT NULL, media TEXT NOT NULL, hash TEXT NOT NULL,
  -- nothing once the engine has saved them
  bytes BLOB, PRIMARY KEY (message, place));
";

/// The names of the files of the message `m`, as a JSON list.
pub(super) const NAMES: &str =
    "(SELECT json_group_array(name ORDER BY place) FROM karta_attached WHERE message = m.seq)";

pub(super) fn check(files: &[Attached]) -> Result<(), No> {
    if files.len() > MOST_FILES {
        let why = format!("A message can have at most {MOST_FILES} files");
        return Err(No::Wrong(why));
    }
    if files.iter().map(|f| f.bytes.len()).sum::<usize>() > MOST_BYTES {
        let most = MOST_BYTES / 1_000_000;
        let why = format!("The files of a message can have at most {most} MB together");
        return Err(No::Wrong(why));
    }
    Ok(())
}

/// Were these the files of a message that is saved already?
pub(super) fn are_of(tx: &Connection, message: i64, files: &[Attached]) -> Res<bool> {
    let old: Vec<(String, String)> = tx
        .prepare_cached("SELECT name, hash FROM karta_attached WHERE message = ?1 ORDER BY place")?
        .query_map([message], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let new = files.iter().map(|f| (f.name.clone(), f.point().hash));
    Ok(new.eq(old))
}

pub(super) fn save(tx: &Connection, message: i64, files: &[Attached]) -> Res<()> {
    for (place, f) in files.iter().enumerate() {
        tx.prepare_cached(
            "INSERT INTO karta_attached (message, place, name, media, hash, bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![
            message,
            place as i64,
            f.name,
            f.media,
            f.point().hash,
            f.bytes
        ])?;
    }
    Ok(())
}

/// Puts the files to the messages. Gives only the first of them if the files are many, and
/// the rest comes in the next round.
pub(super) fn add(conn: &Connection, messages: Vec<Happened>) -> Res<Vec<Happened>> {
    let mut stmt = conn.prepare_cached(
        "SELECT a.name, a.media, a.bytes FROM karta_attached a
         JOIN karta_messages m ON m.seq = a.message
         WHERE m.event = ?1 AND a.bytes IS NOT NULL ORDER BY a.place",
    )?;
    let (mut out, mut held) = (Vec::new(), 0);
    for message in messages {
        let file = |r: &rusqlite::Row| {
            Ok(Attached {
                name: r.get(0)?,
                media: r.get(1)?,
                bytes: r.get(2)?,
            })
        };
        let files: Vec<Attached> = stmt
            .query_map([&message.id], file)?
            .collect::<Result<_, _>>()?;
        held += files.iter().map(|f| f.bytes.len()).sum::<usize>();
        out.push(message.with(files));
        if held >= AT_ONCE {
            break;
        }
    }
    Ok(out)
}

/// The engine has the files of this message now.
pub(super) fn taken(tx: &Connection, event: &str) -> Res<()> {
    tx.prepare_cached(
        "UPDATE karta_attached SET bytes = NULL
         WHERE message = (SELECT seq FROM karta_messages WHERE event = ?1)",
    )?
    .execute([event])?;
    Ok(())
}

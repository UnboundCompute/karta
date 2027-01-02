//! Files that come from outside: with a message, in a webhook or from a service. Until the
//! engine saves them, their bytes travel next to the value that points at them.

use base64::Engine;
use base64::alphabet::STANDARD;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use rusqlite::{Connection, params};

use super::files::{FileRef, keep, media};
use crate::adapters::Attached;
use crate::program::hash;
use crate::store::EngineError;
use crate::value::Value;

/// What one message or one webhook may bring, and what the code of an action may hold.
pub const MOST_BYTES: usize = 10_000_000;
const MAX_NAME: usize = 200;

/// Some services leave out the signs at the end.
const PLAIN: GeneralPurpose = GeneralPurpose::new(
    &STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Names what the bytes are. The error is for whoever sent them.
pub fn arrived(name: &str, bytes: Vec<u8>, image: bool) -> Result<Attached, String> {
    // Only the name itself, as for the AI and the page it is a text and no path.
    let name = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME)
        .collect();
    let shown = if name.trim().is_empty() {
        "This file"
    } else {
        &name
    };
    if bytes.is_empty() {
        return Err(format!("{shown} is empty"));
    }
    if bytes.len() > MOST_BYTES {
        return Err(format!(
            "{shown} is larger than {} MB",
            MOST_BYTES / 1_000_000
        ));
    }
    let media = match media(&bytes) {
        Some(m) if !image || m.starts_with("image/") => m,
        _ if image => return Err(format!("{shown} is not a PNG, JPEG, GIF or WebP picture")),
        _ => {
            return Err(format!(
                "{shown} cannot be read by the AI. It can read PNG, JPEG, GIF and WebP pictures, PDF files and plain text"
            ));
        }
    };
    let name = match name.trim() {
        "" => format!("file.{}", ending(media)),
        name => name.into(),
    };
    Ok(Attached {
        name,
        media: media.into(),
        bytes,
    })
}

fn ending(media: &str) -> &str {
    match media.split_once('/') {
        Some((_, "plain")) | None => "txt",
        Some((_, "jpeg")) => "jpg",
        Some((_, kind)) => kind,
    }
}

/// From base64, also with `data:image/png;base64,` in front or with line breaks.
pub fn decoded(name: &str, text: &str, image: bool) -> Result<Attached, String> {
    let text = match text.split_once(";base64,") {
        Some((head, rest)) if head.starts_with("data:") => rest,
        _ => text,
    };
    if text.len() / 4 * 3 > MOST_BYTES + 2 * (MOST_BYTES / 76) {
        let most = MOST_BYTES / 1_000_000;
        return Err(format!("This file is larger than {most} MB"));
    }
    let text: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let bytes = PLAIN
        .decode(text)
        .map_err(|_| "This is not a file in base64".to_string())?;
    arrived(name, bytes, image)
}

impl Attached {
    /// The value for it. Its bytes must be saved with `keep_all` before anybody reads them.
    pub fn point(&self) -> FileRef {
        FileRef {
            name: self.name.clone(),
            media: self.media.clone(),
            hash: hash(&self.bytes),
        }
    }
}

/// Saves what came next to a value, in the same transaction as the value.
pub fn keep_all(tx: &Connection, files: &[Attached]) -> Result<(), EngineError> {
    for file in files {
        keep(tx, file.clone())?;
    }
    Ok(())
}

/// Of these files, the ones that a value points at.
pub fn used(v: &Value, files: Vec<Attached>) -> Vec<Attached> {
    let mut hashes = Vec::new();
    hashes_in(v, &mut hashes);
    let used = |f: &Attached| !hashes.is_empty() && hashes.contains(&f.point().hash);
    files.into_iter().filter(used).collect()
}

/// An event without the fields that hold files.
pub fn without_files(event: &Value) -> Value {
    let mut event = event.clone();
    if let Value::Record(fields) = &mut event {
        fields.retain(|(_, v)| {
            let mut hashes = Vec::new();
            hashes_in(v, &mut hashes);
            hashes.is_empty()
        });
    }
    event
}

/// The hashes of all files in a value.
pub fn hashes_in(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::File(f) => out.push(f.hash.clone()),
        Value::List(all) | Value::Context(all) => all.iter().for_each(|v| hashes_in(v, out)),
        Value::Record(all) => all.iter().for_each(|(_, v)| hashes_in(v, out)),
        Value::Map(all) => all.iter().for_each(|(k, v)| {
            hashes_in(k, out);
            hashes_in(v, out);
        }),
        Value::Variant(_, Some(v)) => hashes_in(v, out),
        _ => {}
    }
}

/// Deletes the files that nothing saved points at any more. One file may have come with
/// several messages, and a record or a piece of work can keep it after its message is gone,
/// so this looks at everything. Without files it costs nothing.
pub fn drop_unused(tx: &Connection) -> Result<(), EngineError> {
    let mut left: std::collections::HashSet<String> = tx
        .prepare_cached("SELECT hash FROM karta_files")?
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    if left.is_empty() {
        return Ok(());
    }
    let places: Vec<(String, String)> = tx
        .prepare(
            "SELECT m.name, c.name FROM sqlite_master m JOIN pragma_table_info(m.name) c
             WHERE m.type = 'table' AND m.name <> 'karta_files' AND m.name NOT LIKE 'sqlite_%'",
        )?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (table, column) in places {
        let quote = crate::records::quote;
        let (table, column) = (quote(&table), quote(&column));
        // The name of the field stays readable however deep the JSON is wrapped.
        let sql = format!(
            "SELECT CAST({column} AS TEXT) FROM {table}
             WHERE typeof({column}) IN ('text','blob') AND instr({column}, 'hash') > 0"
        );
        let mut stmt = tx.prepare(&sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let bytes = row.get_ref(0)?.as_bytes().unwrap_or_default();
            for word in bytes.split(|b| !b.is_ascii_hexdigit()) {
                if word.len() == 64
                    && let Ok(word) = std::str::from_utf8(word)
                {
                    left.remove(word);
                }
            }
        }
        if left.is_empty() {
            return Ok(());
        }
    }
    for hash in left {
        tx.prepare_cached("DELETE FROM karta_files WHERE hash = ?1")?
            .execute(params![hash])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_base64_as_services_write_it() {
        let png = "iVBORw0KGgo=";
        for text in [
            png,
            "iVBORw0KGgo",
            "data:image/png;base64,iVBORw0KGgo=",
            "iVBO\r\nRw0KGgo=",
        ] {
            let file = decoded("", text, true).unwrap();
            assert_eq!((&*file.name, &*file.media), ("file.png", "image/png"));
        }
        assert!(decoded("", "not base64!", false).is_err());
        assert!(decoded("", "", false).is_err());
        let text = decoded("a/../b.txt", "aGVsbG8=", false).unwrap();
        assert_eq!((&*text.name, &text.bytes[..]), ("b.txt", &b"hello"[..]));
        assert!(
            decoded("b.txt", "aGVsbG8=", true)
                .unwrap_err()
                .contains("b.txt is not a PNG")
        );
    }

    #[test]
    fn deletes_only_files_that_nothing_points_at() {
        let tx = Connection::open_in_memory().unwrap();
        tx.execute_batch(
            "CREATE TABLE karta_files (hash TEXT PRIMARY KEY, bytes BLOB NOT NULL);
             CREATE TABLE a (x TEXT, y BLOB);",
        )
        .unwrap();
        let file = |b: &[u8]| keep(&tx, arrived("", b.to_vec(), false).unwrap()).unwrap();
        let (one, two, _) = (file(b"one"), file(b"two"), file(b"three"));
        let saved = crate::store::json(&Value::File(one));
        // As it stands inside another saved text.
        let wrapped = serde_json::to_string(&crate::store::json(&Value::File(two))).unwrap();
        tx.execute(
            "INSERT INTO a VALUES (?1, ?2)",
            params![saved, wrapped.as_bytes()],
        )
        .unwrap();
        drop_unused(&tx).unwrap();
        let left: i64 = tx
            .query_row("SELECT COUNT(*) FROM karta_files", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 2);
    }
}

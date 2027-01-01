//! Pictures and other files for the AI. Their bytes are saved once, and a value only points
//! at them, so work that waits stays small and sees the same bytes after a restart.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::adapters::Attached;
use crate::program::hash;
use crate::prompt;
use crate::settings::Settings;
use crate::store::EngineError;

/// More than any service takes in one call.
const MAX_BYTES: u64 = 30_000_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileRef {
    pub name: String,
    /// Such as `image/png`.
    pub media: String,
    pub hash: String,
}

/// The real path of a file of the project, and what it holds.
pub fn read_bytes(folder: &Path, path: &str) -> Result<(PathBuf, Vec<u8>), String> {
    let real = prompt::find(folder, path)?;
    let missing = |_| format!("There is no file `{path}` that can be read");
    if std::fs::metadata(&real).map_err(missing)?.len() > MAX_BYTES {
        return Err(format!("The file `{path}` is larger than 30 MB"));
    }
    let bytes = std::fs::read(&real).map_err(missing)?;
    Ok((real, bytes))
}

/// Reads a file of the project. The error is for the writer.
pub fn read_file(settings: &Settings, path: &str, image: bool) -> Result<Attached, String> {
    let (real, bytes) = match read_bytes(&settings.folder, path) {
        Ok(found) => found,
        Err(why) => match settings.files.get(path) {
            Some(bytes) => (path.into(), bytes.clone()),
            None => return Err(why),
        },
    };
    let media = match media(&bytes) {
        Some(media) if image && !media.starts_with("image/") => {
            return Err(format!("`{path}` is not a picture. Use `File(...)` for it"));
        }
        None if image => {
            return Err(format!(
                "`{path}` is not a picture of a kind that the AI can read: PNG, JPEG, GIF or WebP"
            ));
        }
        None => {
            return Err(format!(
                "The AI cannot read `{path}`. It can read pictures, PDF files and plain text"
            ));
        }
        Some(media) => media,
    };
    let name = real.file_name().unwrap_or_default().to_string_lossy();
    Ok(Attached {
        name: name.into_owned(),
        media: media.into(),
        bytes,
    })
}

/// What the bytes are. The name of a file can be wrong, and a service then refuses the call.
fn media(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if bytes.starts_with(b"%PDF-") {
        Some("application/pdf")
    } else if std::str::from_utf8(bytes).is_ok() {
        Some("text/plain")
    } else {
        None
    }
}

pub fn keep(tx: &Connection, file: Attached) -> Result<FileRef, EngineError> {
    let hash = hash(&file.bytes);
    tx.prepare_cached("INSERT OR IGNORE INTO karta_files (hash, bytes) VALUES (?1, ?2)")?
        .execute(params![hash, file.bytes])?;
    Ok(FileRef {
        name: file.name,
        media: file.media,
        hash,
    })
}

pub fn attached(conn: &Connection, file: &FileRef) -> Result<Arc<Attached>, EngineError> {
    let bytes = conn
        .prepare_cached("SELECT bytes FROM karta_files WHERE hash = ?1")?
        .query_row([&file.hash], |r| r.get(0))?;
    Ok(Arc::new(Attached {
        name: file.name.clone(),
        media: file.media.clone(),
        bytes,
    }))
}

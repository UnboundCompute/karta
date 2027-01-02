//! Role files: plain text with `{name}` places to fill in, read only when a program is built.

use std::path::{Component, Path, PathBuf};

use crate::lexer::MARK;

const MAX_BYTES: u64 = 1_000_000;

#[derive(Debug, PartialEq)]
pub enum Piece {
    Plain(String),
    Name(String),
}

/// The real path of a file in the project. `folder` is the folder of the source file.
pub fn find(folder: &Path, path: &str) -> Result<PathBuf, String> {
    let given = Path::new(path);
    if path.is_empty() {
        return Err("The path of this file is empty".into());
    }
    let mut level = 0i64;
    for part in given.components() {
        match part {
            Component::Normal(_) => level += 1,
            Component::CurDir => {}
            Component::ParentDir => level -= 1,
            Component::RootDir | Component::Prefix(_) => level = -1,
        }
        if level < 0 {
            return Err(format!("The path `{path}` leaves the project"));
        }
    }
    let missing = |_| format!("There is no file `{path}` that can be read");
    let root = folder.canonicalize().map_err(missing)?;
    // The real path, with every link followed, must still be inside the project. The same real
    // path is then read, so a link cannot lead elsewhere between the two steps.
    let real = root.join(given).canonicalize().map_err(missing)?;
    if !real.starts_with(&root) {
        return Err(format!(
            "The path `{path}` leaves the project through a link"
        ));
    }
    if !real.is_file() {
        return Err(format!("`{path}` is not a file"));
    }
    Ok(real)
}

/// Reads a prompt file.
pub fn load(folder: &Path, path: &str) -> Result<String, String> {
    let missing = |_| format!("There is no file `{path}` that can be read");
    let real = find(folder, path)?;
    let info = std::fs::metadata(&real).map_err(missing)?;
    if info.len() > MAX_BYTES {
        return Err(format!("The file `{path}` is larger than 1 MB"));
    }
    let bytes = std::fs::read(&real).map_err(missing)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("The file `{path}` is not plain UTF-8 text"))?;
    Ok(text.strip_prefix(MARK).map(String::from).unwrap_or(text))
}

/// Splits the text at each `{name}`. `{{` gives one brace. A closing brace alone is plain text.
pub fn split(text: &str) -> Result<Vec<Piece>, String> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('{') {
        plain.push_str(&rest[..i]);
        rest = &rest[i + 1..];
        if let Some(after) = rest.strip_prefix('{') {
            plain.push('{');
            rest = after;
            continue;
        }
        let line = text[..text.len() - rest.len()].matches('\n').count() + 1;
        let name = rest.split('}').next().unwrap_or("");
        let good = !name.is_empty()
            && rest.len() > name.len()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !good {
            return Err(format!(
                "Line {line} of the file has a `{{` that does not begin a `{{name}}`"
            ));
        }
        if !plain.is_empty() {
            out.push(Piece::Plain(std::mem::take(&mut plain)));
        }
        out.push(Piece::Name(name.to_string()));
        rest = &rest[name.len() + 1..];
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        out.push(Piece::Plain(plain));
    }
    Ok(out)
}

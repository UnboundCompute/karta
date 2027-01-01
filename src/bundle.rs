//! One file to run: the `karta` program with a checked program at its end.
//!
//! What is added is a head in JSON, the files it names, and then its length, its checksum and
//! a mark. So the mark is the last thing in the file, except on macOS, where the signature
//! comes after it.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::macho;
use crate::project::Texts;

const MARK: &[u8; 24] = b"karta-program-inside-v01";
/// The length, the checksum and the mark.
const TAIL: usize = 8 + 32 + 24;
/// Signatures begin at such a place.
const STEP: usize = 16;

/// A program with all that belongs to it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    /// The name of its file, without the folder.
    pub name: String,
    pub text: String,
    /// The `config.yaml` that it was built with.
    pub config: Option<String>,
    pub texts: Texts,
    /// Pictures and files for the AI.
    #[serde(skip)]
    pub files: BTreeMap<String, Vec<u8>>,
}

impl Bundle {
    fn write(&self) -> Vec<u8> {
        let sizes: Vec<(&String, usize)> = self.files.iter().map(|(n, b)| (n, b.len())).collect();
        let head = serde_json::to_vec(&(self, sizes)).expect("a bundle is plain data");
        let mut out = (head.len() as u64).to_le_bytes().to_vec();
        out.extend(head);
        self.files.values().for_each(|b| out.extend(b));
        out
    }

    fn read(bytes: &[u8]) -> Option<Bundle> {
        let (size, rest) = bytes.split_at_checked(8)?;
        let size = usize::try_from(u64::from_le_bytes(size.try_into().ok()?)).ok()?;
        let (head, mut rest) = rest.split_at_checked(size)?;
        let (mut bundle, sizes): (Bundle, Vec<(String, usize)>) =
            serde_json::from_slice(head).ok()?;
        for (name, size) in sizes {
            let (file, after) = rest.split_at_checked(size)?;
            bundle.files.insert(name, file.to_vec());
            rest = after;
        }
        Some(bundle)
    }
}

/// The program inside a file, or `None` if it holds none.
pub fn find(path: &Path) -> Result<Option<Bundle>, String> {
    let why = |e| format!("Cannot read {}: {e}", path.display());
    let mut file = File::open(path).map_err(why)?;
    // Nearly every start is that of a plain `karta`, so only the two ends are read at first.
    let mut first = Vec::new();
    let begin = file.by_ref().take(64 << 10).read_to_end(&mut first);
    begin.map_err(why)?;
    let mut part = |from: usize, size: usize| {
        let mut out = vec![0; size];
        file.seek(SeekFrom::Start(from as u64))
            .and_then(|_| file.read_exact(&mut out))
            .map(|()| out)
            .map_err(why)
    };
    let size = std::fs::metadata(path).map_err(why)?.len();
    let end = macho::signature(&first).unwrap_or(usize::try_from(size).unwrap_or(0));
    let Some(tail_at) = end.checked_sub(TAIL) else {
        return Ok(None);
    };
    let tail = part(tail_at, TAIL)?;
    let (size, rest) = tail.split_at(8);
    let (sum, mark) = rest.split_at(32);
    if mark != MARK {
        return Ok(None);
    }
    let damaged = || {
        let shown = path.display();
        format!("The program inside {shown} is damaged. Copy the file again, or build it again")
    };
    let size = u64::from_le_bytes(size.try_into().map_err(|_| damaged())?);
    let from = usize::try_from(size).ok();
    let from = from
        .and_then(|s| tail_at.checked_sub(s))
        .ok_or_else(damaged)?;
    let bytes = part(from, tail_at - from)?;
    if Sha256::digest(&bytes)[..] != *sum {
        return Err(damaged());
    }
    Bundle::read(&bytes).map(Some).ok_or_else(|| {
        "The program inside this file is from another version of Karta. Build it again".into()
    })
}

/// Writes `out`: the file `karta` with the program at its end.
pub fn build(karta: &Path, bundle: &Bundle, out: &Path) -> Result<(), String> {
    let shown = out.display();
    if out.is_dir() {
        return Err(format!("{shown} is a folder. Name a file after -o"));
    }
    if out.exists() && !find(out).is_ok_and(|b| b.is_some()) {
        return Err(format!(
            "{shown} is there already, and `karta build` did not make it. Remove it, or use another name"
        ));
    }
    let name = out.file_name().ok_or("Name a file after -o")?;
    let mut part = name.to_owned();
    part.push(format!(".{}.part", std::process::id()));
    // A running program must keep its own file, so the new one only takes its name at the end.
    let part = out.with_file_name(part);
    let done = write(karta, bundle, &part).and_then(|()| {
        std::fs::rename(&part, out).map_err(|e| format!("Cannot write {shown}: {e}"))
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

fn write(karta: &Path, bundle: &Bundle, out: &Path) -> Result<(), String> {
    let why = |e| format!("Cannot write {}: {e}", out.display());
    let from = |e| format!("Cannot copy {}: {e}", karta.display());
    // Copying the file itself keeps the right to run it.
    std::fs::copy(karta, out).map_err(from)?;
    let mac = std::fs::read(karta).is_ok_and(|b| macho::is(&b));
    if mac {
        codesign(&["--remove-signature"], out)?;
    }
    let mut bytes = std::fs::read(out).map_err(why)?;
    let inside = bundle.write();
    let before = (bytes.len() + inside.len() + TAIL).next_multiple_of(STEP);
    bytes.resize(before - inside.len() - TAIL, 0);
    bytes.extend(&inside);
    bytes.extend((inside.len() as u64).to_le_bytes());
    bytes.extend(Sha256::digest(&inside));
    bytes.extend(MARK);
    if mac {
        macho::grow(&mut bytes).ok_or("This `karta` has a form that cannot be built upon")?;
    }
    std::fs::write(out, bytes).map_err(why)?;
    if mac {
        // "-" signs without a name: enough to run it, and a real signature can replace it.
        let name = bundle.name.replace(['.', ' '], "-");
        codesign(&["--force", "--sign", "-", "--identifier", &name], out)?;
    }
    Ok(())
}

/// A part of every macOS.
fn codesign(what: &[&str], file: &Path) -> Result<(), String> {
    let run = Command::new("/usr/bin/codesign")
        .args(what)
        .arg(file)
        .output()
        .map_err(|e| format!("macOS runs only signed files, and codesign did not start: {e}"))?;
    if run.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&run.stderr);
    Err(format!(
        "macOS runs only signed files, and codesign failed: {}",
        said.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_comes_back_whole() {
        let mut b = Bundle {
            name: "a.kr".into(),
            text: "agent".into(),
            ..Bundle::default()
        };
        b.files.insert("one.png".into(), vec![0, 255, 7]);
        b.files.insert("two.pdf".into(), vec![]);
        let bytes = b.write();
        assert_eq!(Bundle::read(&bytes), Some(b));
        assert_eq!(Bundle::read(&bytes[..bytes.len() - 1]), None);
        assert_eq!(Bundle::read(&[]), None);
    }
}

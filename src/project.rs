//! Where the files of a program come from: its folder, or the one file that was built from it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::prompt;

/// A text of the program, such as an imported file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Inner {
    /// Its real place below the folder, so that two ways to write a path are one file.
    pub real: PathBuf,
    pub text: String,
}

/// By the path that the program uses, as seen from its folder.
pub type Texts = BTreeMap<String, Inner>;

pub struct Project {
    folder: PathBuf,
    /// Set if the files come out of a built file. Then the disk is not read.
    inside: Option<Texts>,
    used: Mutex<Used>,
}

/// What a compilation asked for. This is all that a built file needs.
#[derive(Default)]
pub struct Used {
    pub texts: Texts,
    /// Pictures and files for the AI whose path stands in the code.
    pub files: Vec<String>,
}

impl Project {
    pub fn at(folder: &Path) -> Project {
        Project {
            folder: folder.into(),
            inside: None,
            used: Mutex::default(),
        }
    }

    pub fn inside(texts: Texts) -> Project {
        Project {
            inside: Some(texts),
            ..Project::at(Path::new("."))
        }
    }

    /// The real place of a file, to tell if two paths are the same one. Without the folder of
    /// the program, which is nobody's business where a built file goes.
    pub fn real(&self, path: &Path) -> PathBuf {
        if self.inside.is_some() {
            return path.into();
        }
        let real = self.folder.join(path).canonicalize().unwrap_or_default();
        match self.folder.canonicalize() {
            Ok(root) => real.strip_prefix(&root).unwrap_or(&real).into(),
            Err(_) => real,
        }
    }

    pub fn read(&self, path: &str) -> Result<Inner, String> {
        if let Some(texts) = &self.inside {
            let text = texts.get(path).cloned();
            return text.ok_or_else(|| format!("The file `{path}` is not inside this program"));
        }
        let text = prompt::load(&self.folder, path)?;
        let real = self.real(Path::new(path));
        let inner = Inner { real, text };
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        used.texts.insert(path.into(), inner.clone());
        Ok(inner)
    }

    pub fn names(&self, file: &str) {
        let mut used = self.used.lock().unwrap_or_else(PoisonError::into_inner);
        used.files.push(file.into());
    }

    pub fn used(self) -> Used {
        self.used
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

//! Reads a program with all files it imports.
//!
//! The texts are put behind each other and read as one. So a place in any of them is one
//! number, and everything after this needs no idea of files, until an error is shown.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ast::File;
use crate::diag::{Diag, Source, Span};
use crate::project::{Inner, Project};

const MAX_FILES: usize = 200;

/// One file, and where it begins in the whole text.
pub struct At {
    start: usize,
    source: Arc<Source>,
    /// Where its lines begin.
    lines: Vec<usize>,
    /// From the folder of the program to the folder of this file.
    folder: PathBuf,
    real: PathBuf,
}

impl At {
    /// A path in this file, as seen from the folder of the program.
    pub fn path(&self, path: &str) -> String {
        match self.folder.as_os_str().is_empty() {
            true => path.into(),
            false => self.folder.join(path).to_string_lossy().into_owned(),
        }
    }

    /// The path of an imported file, and nothing for the file that was started.
    pub fn name(&self) -> Option<&str> {
        (self.start > 0).then_some(&self.source.name)
    }

    pub fn line(&self, at: usize) -> usize {
        let at = at.saturating_sub(self.start);
        self.lines.partition_point(|begin| *begin <= at).max(1)
    }

    /// Its name, as seen from the folder of the program.
    pub fn shown(&self) -> String {
        let name = Path::new(&self.source.name).file_name().unwrap_or_default();
        self.path(&name.to_string_lossy())
    }
}

pub struct Loaded {
    pub source: Source,
    pub places: Vec<At>,
    pub file: File,
    pub errors: Vec<Diag>,
}

fn lines(text: &str) -> Vec<usize> {
    let after = text.match_indices('\n').map(|(i, _)| i + 1);
    std::iter::once(0).chain(after).collect()
}

/// The file that holds this place.
pub fn find(places: &[At], at: usize) -> &At {
    let n = places.partition_point(|p| p.start <= at);
    &places[n.saturating_sub(1)]
}

pub fn load(source: &Source, project: &Project) -> Loaded {
    let name = Path::new(&source.name).file_name().unwrap_or_default();
    let main = At {
        start: 0,
        source: Arc::new(source.clone()),
        lines: lines(&source.text),
        folder: PathBuf::new(),
        real: project.real(Path::new(name)),
    };
    let (file, errors) = crate::parser::parse(&source.text, 0);
    let mut all = Loaded {
        source: source.clone(),
        places: vec![main],
        file: File::default(),
        errors,
    };
    all.add(file, project, &mut vec![0]);
    all
}

impl Loaded {
    /// `open` are the files that are being read now, each imported by the one before it.
    fn add(&mut self, mut file: File, project: &Project, open: &mut Vec<usize>) {
        let imports = std::mem::take(&mut file.imports);
        self.file.extend(file);
        for (path, span) in imports {
            if let Err(why) = self.import(&path, project, open) {
                self.errors.push(Diag::new(span, why));
            }
        }
    }

    fn import(
        &mut self,
        path: &str,
        project: &Project,
        open: &mut Vec<usize>,
    ) -> Result<(), String> {
        let from = &self.places[open.last().copied().unwrap_or(0)];
        let path = from.path(path);
        let Inner { real, text } = project.read(&path)?;
        if let Some(i) = self.places.iter().position(|p| p.real == real) {
            if !open.contains(&i) {
                return Ok(());
            }
            let from = open.iter().position(|o| *o == i).unwrap_or(0);
            let ring = open[from..].iter().chain([&i]);
            let ring: Vec<String> = ring
                .map(|i| format!("`{}`", self.places[*i].source.name))
                .collect();
            return Err(format!(
                "These files import each other: {}",
                ring.join(" -> ")
            ));
        }
        if self.places.len() >= MAX_FILES {
            return Err(format!("A program can have at most {MAX_FILES} files"));
        }
        self.source.text.push('\n');
        let start = self.source.text.len();
        self.source.text.push_str(&text);
        let folder = Path::new(&path).parent().unwrap_or(Path::new(""));
        self.places.push(At {
            start,
            folder: folder.into(),
            lines: lines(&text),
            source: Arc::new(Source {
                name: path.clone(),
                text,
            }),
            real,
        });
        let (file, errors) = crate::parser::parse(&self.source.text, start);
        self.errors.extend(errors);
        open.push(self.places.len() - 1);
        self.add(file, project, open);
        open.pop();
        Ok(())
    }

    /// Ties an error to its own file.
    pub fn place(&self, mut d: Diag) -> Diag {
        let at = find(&self.places, d.span.start);
        if at.start > 0 {
            d.span = Span::new(d.span.start - at.start, d.span.end - at.start);
            d.source = Some(at.source.clone());
        }
        d
    }
}

impl File {
    fn extend(&mut self, other: File) {
        self.uses.extend(other.uses);
        self.history.extend(other.history);
        self.models.extend(other.models);
        self.lost_model |= other.lost_model;
        self.data.extend(other.data);
        self.forbids.extend(other.forbids);
        self.agents.extend(other.agents);
        self.types.extend(other.types);
        self.fns.extend(other.fns);
        self.tools.extend(other.tools);
        self.parts.extend(other.parts);
        self.told.extend(other.told);
        let outside = other.outside;
        self.outside.actions.extend(outside.actions);
        self.outside.hooks.extend(outside.hooks);
        self.outside.told.extend(outside.told);
        self.outside.servers.extend(outside.servers);
    }
}

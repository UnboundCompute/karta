//! One question for the AI, as it is saved before it is asked.

use serde::{Deserialize, Serialize};

use super::{FileRef, Shape};
use crate::adapters::ToolInfo;
use crate::moves::{Act, GUIDE, Offered};
use crate::records::private::Pairs;
use crate::store::{EngineError, unjson};
use crate::value::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Piece {
    Text(String),
    File(FileRef),
}

/// What an AI call is given. Everything but `role` and `parts` is left out when it is not
/// used, so older files read the same.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub role: String,
    pub parts: Vec<Piece>,
    #[serde(default, skip_serializing_if = "Shape::is_text")]
    pub answer: Shape,
    /// The tools that the AI is shown, in the order of the program.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolInfo>,
    /// What else the AI may do with the message that is answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<Offered>,
    /// Tools of MCP servers: `Files.` for all of one, `Files.read` for one tool.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub served: Vec<String>,
    /// Those of them that the rules forbid whatever the inputs are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
    /// How many answers the AI may give before it must be done. `None` is no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turns: Option<i64>,
    /// Who sees the answer while it is being written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<String>,
}

fn has_file(values: &[Value]) -> bool {
    values.iter().any(|v| match v {
        Value::File(_) => true,
        Value::Context(all) => has_file(all),
        _ => false,
    })
}

/// The files inside a value, each once.
fn files_in(v: &Value, out: &mut Vec<FileRef>) {
    match v {
        Value::File(f) if out.contains(f) => {}
        Value::File(f) => out.push(f.clone()),
        Value::List(all) | Value::Context(all) => all.iter().for_each(|v| files_in(v, out)),
        Value::Record(all) => all.iter().for_each(|(_, v)| files_in(v, out)),
        Value::Map(all) => all.iter().for_each(|(_, v)| files_in(v, out)),
        Value::Variant(_, Some(v)) => files_in(v, out),
        _ => {}
    }
}

impl Question {
    /// A question of Karta itself. `purpose` says what to do and stands where instructions
    /// stand. What people wrote belongs in `fact`, which the AI gets as plain content.
    ///
    /// ```ignore
    /// let q = Question::about("Say which of these topics the message belongs to.")
    ///     .fact("topics", "damaged, late, other")
    ///     .fact("message", &text)
    ///     .answer(Shape::of(&ty)?);
    /// let id = desk.ask(Asker { agent, work: None }, &q)?;
    /// ```
    pub fn about(purpose: &str) -> Question {
        Question {
            role: purpose.into(),
            ..Question::default()
        }
    }

    pub fn fact(mut self, name: &str, text: &str) -> Question {
        self.parts.push(Piece::Text(format!("{name}:\n{text}")));
        self
    }

    pub fn file(mut self, file: FileRef) -> Question {
        self.parts.push(Piece::File(file));
        self
    }

    pub fn answer(mut self, answer: Shape) -> Question {
        self.answer = answer;
        self
    }

    /// Offers moves, with the words on how to use them and on what is open now.
    pub fn offer(&mut self, moves: Vec<Offered>, now: String) {
        if !self.role.is_empty() {
            self.role.push_str("\n\n");
        }
        self.role.push_str(GUIDE);
        self.moves = moves;
        self.parts.push(Piece::Text(now));
    }

    /// All tools as the AI gets them. What stays the same from one message to the next comes
    /// first, so a service can use its work on it again.
    pub fn shown(&self) -> Vec<ToolInfo> {
        let moves = |late| {
            let moves = self.moves.iter().filter(move |m| m.act.is_late() == late);
            moves.map(|m| m.info.clone())
        };
        let own = self.tools.iter().cloned();
        moves(false).chain(own).chain(moves(true)).collect()
    }

    /// The move of this name. A tool of an open case is run like all other tools.
    pub fn act(&self, name: &str) -> Option<&Act> {
        let found = self.moves.iter().find(|m| m.info.name == name);
        found.map(|m| &m.act)
    }

    /// Adds the values of a `Context`. It may hold another one, whose role is a role too.
    pub fn add(&mut self, values: &[Value]) {
        // A picture can come without words, and services refuse an empty text.
        let files = has_file(values);
        for v in values {
            match v {
                Value::Text(t) if files && t.trim().is_empty() => {}
                Value::Context(inner) => self.add(inner),
                Value::Role(text) => {
                    if !self.role.is_empty() {
                        self.role.push_str("\n\n");
                    }
                    self.role.push_str(text);
                }
                Value::File(file) => self.parts.push(Piece::File(file.clone())),
                // The text says where in it the files belong, by their names.
                other => {
                    self.parts.push(Piece::Text(other.show()));
                    let mut files = Vec::new();
                    files_in(other, &mut files);
                    self.parts.extend(files.into_iter().map(Piece::File));
                }
            }
        }
    }

    /// Reads a saved call. Older files hold a plain list, with no mark on the role.
    pub fn read(saved: &str) -> Result<Question, EngineError> {
        if saved.starts_with('[') {
            return Ok(Question {
                parts: unjson(saved)?,
                ..Question::default()
            });
        }
        unjson(saved)
    }

    /// The same without private values. Every question goes through this before it is saved.
    pub fn hidden(&self, pairs: &Pairs) -> Question {
        let mut q = self.clone();
        q.role = pairs.hide(&q.role);
        for part in &mut q.parts {
            match part {
                Piece::Text(text) => *text = pairs.hide(text),
                Piece::File(file) => file.name = pairs.hide(&file.name),
            }
        }
        q
    }

    /// About how much there is to read, for the limit on steps.
    pub fn weight(&self) -> usize {
        let texts = self.parts.iter().map(|p| match p {
            Piece::Text(t) => t.len(),
            Piece::File(_) => 0,
        });
        texts.sum::<usize>() / 16
    }
}

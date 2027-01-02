//! What a case does, kept as data: for going on with it, and for drawing it.

use serde::{Deserialize, Serialize};

use super::{Code, Detail, Tool};
use crate::value::Type;

/// A case that can take days. Each time it runs, it runs from its top.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    /// What the case is called in saved flows: how it matches, never where it stands.
    pub name: String,
    /// The whole case as it is written, without comments and line breaks.
    #[serde(default)]
    pub text: String,
    pub when: Takes,
    /// The `if` of the case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<Code>,
    /// Runs once the case has ended, in whatever way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<Code>,
    /// False for `transaction off`.
    pub transaction: bool,
    /// `cancel off`: its person cannot end it by a message.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_cancel: bool,
    pub steps: Vec<StepPlan>,
    /// The name of the case that this one stands in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<String>,
    /// The steps of that case whose values it uses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
    /// It holds nothing but other cases.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub only_cases: bool,
    /// What the AI fills in to begin it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<Detail>,
    /// No two open cases may have the same values for the details of one of these.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unique: Vec<Vec<String>>,
    /// Tools that are there only while the case is open.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
}

impl Plan {
    /// It stands by itself, and code alone can tell if a message is for it.
    pub fn needs_no_ai(&self) -> bool {
        self.within.is_none() && matches!(self.when, Takes::Exact(_) | Takes::If)
    }
}

/// Which messages a case takes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Takes {
    /// The message says just this.
    Exact(Vec<String>),
    /// Its condition decides.
    If,
    /// The AI decides if this is what the message means.
    Meaning(String),
    /// Time does. It reminds the people that the case around it waits for.
    Time,
}

/// Waits for the next message that belongs to its case, and gives its text.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hearing {
    /// The slot of the person.
    pub who: usize,
    /// What it is about, as it is written.
    pub about: String,
    /// An inner case ends the wait, and not the message itself.
    pub inner: bool,
}

/// What a reminder says. The numbers are slots.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reminding {
    pub who: usize,
    pub purpose: usize,
    pub facts: usize,
    /// No AI finds the words.
    pub exact: bool,
}

/// One step, as it can be shown to a person.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepPlan {
    pub name: String,
    /// The line as it is written.
    pub text: String,
    /// The condition as it is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
    /// It has an `else`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub other: bool,
    /// It has an `except`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub except: bool,
    /// Whom it asks, as written.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asks: Vec<String>,
    /// The actions it can do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub acts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepOp {
    pub name: String,
    /// What a saved value must be.
    pub ty: Type,
    pub slot: usize,
    /// The values from outside the step that it has set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sets: Vec<(String, usize, Type)>,
    /// Where the code goes on after the step.
    pub to: usize,
}

/// Something that is told to a person or asked of them. The numbers are slots.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Asking {
    /// A person, or a list of them, of whom the first answer counts.
    pub who: usize,
    /// The same as it is written.
    pub whom: String,
    pub purpose: usize,
    /// A `Context` with the facts.
    pub facts: usize,
    /// How the facts are written in the code.
    pub names: Vec<String>,
    /// The purpose is the text itself.
    pub exact: bool,
    pub tries: Option<usize>,
    /// The last fact is a list, and the answer is one value for each thing in it.
    pub items: bool,
    /// The form of the answer. `None` if nothing is asked.
    pub answer: Option<crate::ai::Shape>,
    /// The inputs of `send` if it is an action of the program, with the values of those
    /// after the text.
    pub send: Option<(Vec<String>, Vec<crate::value::Value>)>,
}

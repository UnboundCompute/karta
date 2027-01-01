//! What a case does, kept as data: for going on with it, and for drawing it.

use serde::{Deserialize, Serialize};

use super::Code;
use crate::value::Type;

/// A case that can take days. Each time it runs, it runs from its top.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    /// What the case is called in saved flows: how it matches, never where it stands.
    pub name: String,
    pub when: When,
    /// The `if` of the case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cond: Option<Code>,
    /// False for `transaction off`.
    pub transaction: bool,
    pub steps: Vec<StepPlan>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum When {
    /// The message says just this.
    Exact(Vec<String>),
    /// Its condition decides.
    If,
    /// The AI decides if this is what the message means.
    Meaning(String),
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

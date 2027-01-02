//! What the AI fills in to begin a case, and what the tools of a case may see.

use serde::{Deserialize, Serialize};

use crate::value::Type;

/// One of the details of a case. The case can begin without it if its type ends with `?`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Detail {
    pub name: String,
    pub ty: Type,
    /// What it means, for the AI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub what: Option<String>,
}

impl Detail {
    pub fn is_needed(&self) -> bool {
        !matches!(self.ty, Type::Option(_))
    }
}

/// A value of a case that the code of its tool gets after the inputs of the AI.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sight {
    pub name: String,
    pub ty: Type,
    /// How many cases further out it belongs. 0 is the case of the tool.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub up: usize,
    /// The value of a step, and not a detail.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub step: bool,
    /// The code of the tool reads it. Such a step must have its value before the tool is open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub used: bool,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A text for the AI on a field of a type of the program.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Note {
    /// The type, or `Type.Choice` for a field of one of its choices.
    pub of: String,
    pub field: String,
    pub text: String,
}

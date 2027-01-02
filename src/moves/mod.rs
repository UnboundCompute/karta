//! All moves that the AI can have in an agent, worked out from the compiled program alone.
//!
//! A move is a tool as AI services know it: a name, a text and a schema for its inputs. Most
//! are open only at some places, such as while a case is open or at one of its steps. This
//! list says where, and never whether that is so now: only the engine knows what is saved.
//!
//! The same program always gives the same list in the same order, so that an AI service can
//! keep the start of a request. Two moves that can be open at the same place never share a
//! name. Cases that stand beside each other may each have a tool with the same name, and then
//! both are in the list: only the case that is worked on shows its tools.
//!
//! The engine has two moves that are not in the list, `ANSWER` and `OPEN`, as they belong to
//! no program.

mod find;
mod names;

use serde_json::Value as Json;

use crate::program::Program;

/// Gives the answer to a question that is open. No tool can have this name.
pub const ANSWER: &str = "answer";
/// Shows the tools of another open case. No tool can have this name.
pub const OPEN: &str = "open";

/// The longest name that AI services take.
const LONGEST: usize = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    /// Has only letters, digits, `_` and `-`, and at most 64 of them.
    pub name: String,
    /// What the writer says that it is for.
    pub what: String,
    /// The JSON schema of its inputs.
    pub schema: Json,
    pub does: Does,
    /// It is open at each of these places. There is always at least one.
    pub open: Vec<Open>,
    /// Steps that must have a value before it is open.
    pub needs: Vec<Need>,
}

/// What the engine does when the AI makes a move.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Does {
    /// Runs the tool with this name in the program. `of` is the case that it stands in.
    Tool { tool: String, of: Option<String> },
    /// Asks an MCP server: `Files.read` for one tool, and `Files.` for all that it has. The
    /// texts and schemas are known only once the server was asked, and so are the names of all.
    Server { tool: String },
    /// Begins the case whose plan has this name, with the inputs as its details. Its `for` and
    /// its `if` must hold too, which code checks.
    Start { case: String },
}

/// A case is meant by the name of its plan.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Open {
    Always,
    /// While this case is open.
    Case(String),
    /// While this case is at an instruction outside of its steps.
    Outside(String),
    /// While this case is at this step.
    Step {
        case: String,
        step: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Need {
    pub case: String,
    pub step: String,
}

/// The moves of this agent, or nothing if the program has no such agent.
pub fn moves(program: &Program, agent: &str) -> Vec<Move> {
    let Some(agent) = program.agent(agent) else {
        return Vec::new();
    };
    let mut all = find::all(program, agent);
    names::give(&mut all);
    for m in &mut all {
        m.open.sort();
        m.open.dedup();
    }
    all.sort_by(|a, b| (&a.open, &a.does, &a.name).cmp(&(&b.open, &b.does, &b.name)));
    all
}

/// The move that begins this case, by the name of its plan.
pub fn start_of<'m>(all: &'m [Move], case: &str) -> Option<&'m Move> {
    let of = |m: &&Move| matches!(&m.does, Does::Start { case: c } if c == case);
    all.iter().find(of)
}

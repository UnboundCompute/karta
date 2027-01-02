//! The moves: what the AI may do with a message besides writing a text and using the tools of
//! `reply tools [...]`. Each is offered to it as a tool, checked by code, and done by code.
//!
//! 1. `all` lists the moves of a program. It knows no person and no database.
//! 2. `Desk::offer` picks those that are open to one person now (`offer.rs`), and
//!    `Desk::open_now` says in words what is open (`now.rs`).
//! 3. An answer of the AI is saved with all its calls before any of them runs (`ai/calls.rs`).
//! 4. `Desk::run_move` checks one call again and does it (`run.rs`).

mod answer;
mod begin;
mod now;
mod offer;
mod quote;
mod run;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::adapters::ToolInfo;
use crate::ai::{Shape, object};
use crate::program::{DataDef, Program, Takes};
use crate::value::Type;

pub(crate) use answer::is_bare;
pub(crate) use begin::{holds, says};
pub use offer::Message;
pub use run::Ran;

/// Something that the AI may do in a program.
#[derive(Clone, Debug)]
pub struct Move {
    /// What the AI calls it by. It stays the same as long as the program does.
    pub name: String,
    /// What it does and when it fits, in words for the AI.
    pub about: String,
    /// What the AI must give with it, for `Start` and `Tool`. The other two have fixed inputs.
    pub inputs: Vec<(String, Type)>,
    pub place: Place,
    pub run: Run,
}

/// Where a move can be made.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Anywhere,
    /// While a case of this name is the one in use, and if there is a step, while it is there.
    In {
        case: String,
        step: Option<String>,
    },
}

/// What a move does.
#[derive(Clone, Debug, PartialEq)]
pub enum Run {
    /// Starts the case of this name. One that stands in another case starts inside that.
    Start(String),
    /// Gives a value to an open question.
    Answer,
    /// Makes an open case the one in use.
    Open,
    /// Runs the tool of the agent that has this name.
    Tool(String),
}

/// A move as it was offered for one message, saved with the AI call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offered {
    pub info: ToolInfo,
    pub act: Act,
}

/// The program may be another one when the move is made, so a case is kept by its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Act {
    Answer,
    Open,
    /// Starts these cases, each inside the one before it, and the first one inside this open
    /// case.
    Start(Option<i64>, Vec<String>),
    /// Runs a tool that belongs to this open case.
    Tool(i64),
}

impl Act {
    /// The order in which the moves of one answer are made. Tools of the agent come last.
    pub fn order(&self) -> u8 {
        match self {
            Act::Answer => 0,
            Act::Start(..) => 1,
            Act::Open => 2,
            Act::Tool(_) => LAST,
        }
    }

    /// Does it belong to an open case. Such moves change often, so they stand behind all that
    /// stays the same.
    pub fn is_late(&self) -> bool {
        matches!(self, Act::Start(Some(_), _) | Act::Tool(_))
    }
}

/// How the moves are used, in words for the AI. It is the same for every message, and stands
/// behind the `role` of the writer.
pub const GUIDE: &str = "Besides writing, you can act on the message with tools. `answer` gives the answer \
    to an open question, `open` goes to another open case, and each tool whose name begins with `start_` \
    starts a case. \"Open now\" is a note of the program, not something that the person said.\n\
    - One message may need several tools. Then call all of them in one answer.\n\
    - Start a case only if the person really wants or says what stands there. If the message is about a \
    case that is open already, do not start it again. If it asks for the same with another thing, start \
    a new one.\n\
    - If the message could answer more than one open question and nothing in it tells which, such as a \
    bare \"yes\", answer none of them, not even the newest.\n\
    - Cases go on by themselves and write to the person themselves. A text that you write together with \
    these tools is sent only if all of them were accepted. If there is nothing to add, write none.";

/// The order of all that is no move.
pub const LAST: u8 = 3;

/// The longest name that every service takes is 64. The end is for a number.
const LONGEST: usize = 56;

/// The moves of an agent, always in the same order.
pub fn all(program: &Program, kind: &str) -> Vec<Move> {
    let Some(agent) = program.agent(kind) else {
        return Vec::new();
    };
    let mut taken: Vec<String> = agent.tools.iter().map(|t| t.name.clone()).collect();
    let mut all = vec![
        general(&mut taken, "answer", ANSWER, Run::Answer),
        general(&mut taken, "open", OPEN, Run::Open),
    ];
    for plan in agent.cases.iter().filter_map(|c| c.plan.as_ref()) {
        let Takes::Meaning(text) = &plan.when else {
            continue;
        };
        let part = match &plan.within {
            Some(outer) => format!(" It is a part of the case \"{outer}\"."),
            None => String::new(),
        };
        all.push(Move {
            name: free(&mut taken, &format!("start_{}", plain(text))),
            about: format!("Starts the case \"{text}\".{part}"),
            inputs: Vec::new(),
            place: match &plan.within {
                Some(outer) => Place::In {
                    case: outer.clone(),
                    step: None,
                },
                None => Place::Anywhere,
            },
            run: Run::Start(plan.name.clone()),
        });
    }
    all
}

const ANSWER: &str = "Gives the person's answer to an open question, by its number under \"Open now\". Put it \
    in `value`, in the form that stands there, and take it only from what the person wrote. A \"no\" to a \
    yes or no question is an answer. If the person clearly tries to answer that question but the value \
    cannot be told from it, leave `value` out and put a short message that asks again into `unclear`, in \
    the person's language. It is sent for you.";

const OPEN: &str = "Goes to another open case of the person, by its number under \"Open now\". You then see \
    what can be done there. It is not needed to answer a question or to start something new.";

fn general(taken: &mut Vec<String>, name: &str, about: &str, run: Run) -> Move {
    Move {
        name: free(taken, name),
        about: about.into(),
        inputs: Vec::new(),
        place: Place::Anywhere,
        run,
    }
}

impl Move {
    /// As the AI sees it.
    pub fn info(&self, data: &[DataDef]) -> ToolInfo {
        let number = json!({ "type": "integer", "description": "its number, without `#`" });
        let (inputs, loose) = match self.run {
            Run::Answer => {
                // The form depends on the question, so code checks it and not the service.
                let value =
                    json!({ "description": "the answer, in the form that the question has" });
                let unclear = json!({ "type": "string", "description": "only without `value`" });
                let fields = [("question", number), ("value", value), ("unclear", unclear)];
                let mut all = object(fields);
                all["required"] = json!(["question"]);
                (all, true)
            }
            Run::Open => (object([("case", number)]), false),
            Run::Start(_) | Run::Tool(_) => (Shape::inputs(&self.inputs, data).schema(), false),
        };
        ToolInfo {
            name: self.name.clone(),
            what: self.about.clone(),
            inputs,
            loose,
        }
    }
}

/// The words of a case as a name that services take.
fn plain(text: &str) -> String {
    let mut name = String::new();
    for c in text.chars() {
        match c.is_ascii_alphanumeric() {
            true => name.push(c.to_ascii_lowercase()),
            false if !name.is_empty() && !name.ends_with('_') => name.push('_'),
            false => {}
        }
    }
    let name: String = name.chars().take(LONGEST - "start_".len()).collect();
    match name.trim_end_matches('_') {
        "" => "case".into(),
        name => name.into(),
    }
}

/// Two cases can look the same once their names are cut or cleaned.
fn free(taken: &mut Vec<String>, name: &str) -> String {
    let mut free = name.to_string();
    let mut n = 2;
    while taken.contains(&free) {
        free = format!("{name}_{n}");
        n += 1;
    }
    taken.push(free.clone());
    free
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_each_is_there_once() {
        let mut taken = vec!["start_refund".to_string()];
        assert_eq!(plain("They ask: \"when?\""), "they_ask_when");
        assert_eq!(plain("पैसे"), "case");
        assert!(plain(&"long ".repeat(30)).len() < LONGEST);
        assert_eq!(free(&mut taken, "start_refund"), "start_refund_2");
        assert_eq!(free(&mut taken, "start_refund"), "start_refund_3");
    }
}

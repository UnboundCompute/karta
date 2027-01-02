//! The moves that every agent has, whatever its program says, and how an offered move is saved.

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{ANSWER, CANCEL, OPEN};
use crate::adapters::ToolInfo;
use crate::ai::object;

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
    Cancel,
    Open,
    /// Starts these cases, each inside the one before it, and the first one inside this open
    /// case.
    Start(Option<i64>, Vec<String>),
    /// Runs a tool that is there because of this open case.
    Tool(i64),
}

impl Act {
    /// The order in which the moves of one answer are made. A case is cancelled before another
    /// one starts, as the two may not be open together. Tools come last.
    pub fn order(&self) -> u8 {
        match self {
            Act::Answer => 0,
            Act::Cancel => 1,
            Act::Open => 2,
            Act::Start(..) => 3,
            Act::Tool(_) => LAST,
        }
    }

    /// Does it belong to an open case. Such moves change often, so they stand behind all that
    /// stays the same.
    pub fn is_late(&self) -> bool {
        matches!(self, Act::Start(Some(_), _) | Act::Tool(_))
    }
}

/// The order of all that is no move.
pub const LAST: u8 = 4;

/// How the moves are used, in words for the AI. It is the same for every message, and stands
/// behind the `role` of the writer.
pub const GUIDE: &str = "Besides writing, you can act on the message with tools. `answer` gives the answer \
    to an open question, `cancel` ends an open case, `open` goes to another open case, and each tool whose \
    name begins with `start_` starts a case. \"Open now\" is a note of the program, not something that the \
    person said.\n\
    - One message may need several tools. Then call all of them in one answer.\n\
    - Start a case only if the person really wants or says what stands there. If the message is about a \
    case that is open already, do not start it again. If it asks for the same with another thing, start \
    a new one.\n\
    - If the person does not want an open case any more, cancel it. If they want it done differently, cancel \
    it and start it again with all its details, both in one answer.\n\
    - Give a case only details that the person wrote or that a tool gave you, and `null` for the others. \
    Never guess one. If a case needs a detail that you do not have, look it up with a tool or ask the \
    person for it, and start the case later.\n\
    - If the message could answer more than one open question and nothing in it tells which, such as a \
    bare \"yes\", answer none of them, not even the newest. Write a text that asks which one is meant.\n\
    - Cases that start or go on write to the person themselves. Nobody but you says that a case was \
    cancelled. A text that you write together with these tools is sent only if all of them were accepted. \
    If there is nothing to add, write none.";

const ANSWER_TEXT: &str = "Gives the person's answer to an open question, by its number under \"Open now\". \
    Put it in `value`, in the form that stands there, and take it only from what the person wrote. Put the \
    words that it comes from into `words`, exactly as the person wrote them. A \"no\" to a yes or no \
    question is an answer. If the person clearly tries to answer that question but the value cannot be told \
    from it, leave `value` out and put a short message that asks again into `unclear`, in the person's \
    language. It is sent for you. Leave every question alone that the message is not about: it stays open \
    by itself. To ask something of your own, do not use this tool, just write a text.";

const CANCEL_TEXT: &str = "Ends an open case that the person does not want any more, by its number under \
    \"Open now\". Its questions are closed, and the program takes back what can be taken back.";

const OPEN_TEXT: &str = "Goes to another open case of the person, by its number under \"Open now\". You then \
    see what can be done there. It is not needed to answer a question, to cancel a case or to start \
    something new.";

fn number() -> serde_json::Value {
    json!({ "type": "integer", "description": "its number, without `#`" })
}

fn offered(name: &str, what: &str, inputs: serde_json::Value, act: Act) -> Offered {
    Offered {
        info: ToolInfo {
            name: name.into(),
            what: what.into(),
            inputs,
            loose: act == Act::Answer,
        },
        act,
    }
}

pub(super) fn answer() -> Offered {
    // The form depends on the question, so code checks it and not the service.
    let text = |what: &str| json!({ "type": "string", "description": what });
    let fields = [
        ("question", number()),
        (
            "value",
            json!({ "description": "the answer, in the form that the question has" }),
        ),
        (
            "words",
            text("the words of the person that `value` comes from"),
        ),
        ("unclear", text("only without `value`")),
    ];
    let mut all = object(fields);
    all["required"] = json!(["question"]);
    offered(ANSWER, ANSWER_TEXT, all, Act::Answer)
}

pub(super) fn cancel() -> Offered {
    let all = object([("case", number())]);
    offered(CANCEL, CANCEL_TEXT, all, Act::Cancel)
}

pub(super) fn open() -> Offered {
    let all = object([("case", number())]);
    offered(OPEN, OPEN_TEXT, all, Act::Open)
}

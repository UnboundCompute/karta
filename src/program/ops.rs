//! The steps that a program is made of.

use super::*;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Code {
    pub ops: Vec<Op>,
    pub slots: usize,
    /// The file that it was written in, for reports.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// The first step of each line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<(usize, usize)>,
}

impl Code {
    /// The line that a step was written on.
    pub fn line(&self, step: usize) -> Option<usize> {
        let after = self.lines.partition_point(|(first, _)| *first <= step);
        Some(self.lines[after.checked_sub(1)?].1)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Op {
    Const(Value),
    Load(usize),
    Store(usize),
    Pop,
    Bin(BinOp),
    Not,
    Neg,
    Jump(usize),
    JumpIfFalse(usize),
    /// For `and` and `or`: jumps and keeps the value if it equals `when`, else drops it.
    JumpKeep {
        when: bool,
        to: usize,
    },
    List(usize),
    Record(Vec<String>),
    Join(usize),
    /// Keeps the parts of a text apart until it is known who will read it.
    Parts(usize),
    Context(usize),
    Some,
    Field(String),
    Method(String, usize),
    /// Runs the code up to `end` for each item of the list on the stack.
    Each {
        how: Each,
        param: usize,
        end: usize,
    },
    EndEach,
    /// Tests a value against a pattern and binds its names, or jumps.
    Match {
        slot: usize,
        pattern: Pat,
        fail: usize,
    },
    NoMatch,
    /// Takes the next item of a list, or jumps when there is none.
    Next {
        list: usize,
        index: usize,
        item: usize,
        end: usize,
    },
    Try,
    Role,
    /// Marks the text on the stack as the role, for a `Context`.
    AsRole,
    Now,
    /// Takes two numbers and gives one of their range, or takes a list and gives one of it.
    Random {
        range: bool,
    },
    Data {
        table: usize,
        op: DataOp,
    },
    /// Works with the records of `data`.
    Rows {
        table: usize,
        op: RowOp,
    },
    /// Takes a record with the new values, and the record to change.
    Change,
    Remove,
    Changes,
    /// Takes a person, and deletes what is saved about them.
    Forget,
    /// Takes the time window, if there is one, then the values of `inputs`.
    Count {
        action: String,
        inputs: Vec<String>,
        window: bool,
    },
    /// Asks for an action. With `read`, the work pauses until it has ended.
    Act {
        action: String,
        read: bool,
        /// The names of its inputs. `None` for the `send` of the built-in chat.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        inputs: Option<Vec<String>>,
    },
    /// Reaches another service from inside the code of an action. An empty name marks an
    /// input without one.
    Reach {
        what: String,
        names: Vec<String>,
    },
    Think,
    Ask(Box<Ask>),
    /// Reads the file at the path on the stack.
    File {
        image: bool,
    },
    /// The name and the base64 on the stack to a file.
    Decode {
        image: bool,
    },
    /// A list of files, or one that may be missing, to what a `Context` takes.
    Files,
    /// The chat before the message that is the first value of this code.
    Chat,
    /// A value and the people of a group in `config.yaml`, read each time.
    Config(String),
    Group(String),
    /// An id and the name of a service to the person who has it there, or `back`.
    /// Uses the tool of an MCP server whose name and inputs as JSON are on the stack.
    Served,
    Service {
        back: bool,
    },
    /// Gives the words of something that a person is told or asked, as the answer of an AI call.
    Words(Box<Asking>),
    /// Takes those words, and gives `Done(answer)` or `Failed(why)`.
    AskPerson(Box<Asking>),
    /// Gives `Done(text)` or `Failed(why)`.
    Hear(Box<Hearing>),
    /// Notes whether the `until` of an instruction holds.
    Until,
    /// The chat up to now.
    ChatNow,
    /// Takes a time, after which the case closes.
    Remember,
    /// Takes some times and a text or `None`.
    Remind(usize),
    /// Finds out whom to remind of what. Gives false if nothing is waited for any more.
    Reminding(Box<Reminding>),
    /// The value of a step of the case around this one, or nothing if it has none yet.
    Outer(String, Type),
    /// A detail of this case, or of one so many cases further out. `None` if it is not given
    /// and need not be, and nothing if a case has none although it is needed.
    Detail(String, Type, usize),
    /// Fails if the needed detail in this slot is not there.
    Given(usize, String),
    /// Takes a reason and a person, and goes back to what this person has answered last.
    FailAsk,
    Wait,
    /// Begins a step, or jumps over it if its value is saved and still fits.
    Step(Box<StepOp>),
    /// Saves the value on the stack as that of the step.
    StepEnd {
        slot: usize,
        /// What was done so far is final: messages go out, and it is never taken back.
        last: bool,
        /// The values from outside the step that it has set, by name.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        sets: Vec<(String, usize)>,
    },
    /// The message goes on to others, as if the case had not matched.
    Pass,
    CancelAll,
    CancelName(String),
    CancelSelf,
    Handled,
    Report,
    Do {
        work: usize,
        inputs: usize,
    },
    /// Ends the call that runs now. Its value is on top of its stack, if it has one.
    Return,
    /// Calls `fns[func]` with its inputs from the stack. Its value comes back on the stack.
    Call {
        func: usize,
        inputs: usize,
    },
    /// Takes the keys and values of `n` pairs.
    Map(usize),
    /// Makes a variant that holds the value on the stack.
    Variant(String),
    /// Takes the place, then the list, map or text.
    Index,
    /// Like `Index` for a JSON value, where something that is not there is `null`.
    Find,
    /// Takes a JSON value and gives this field of it, or `None` if it is `null`.
    Maybe(Option<String>),
    /// Takes the place, and reads from a local value without copying all of it.
    Item(usize),
    /// Reads a field of a local value without copying all of it.
    Part(usize, String),
    /// Moves a local value to the stack.
    Take(usize),
    /// Adds the value on the stack to the list in a local value.
    Append(usize),
    /// Takes the list of keys, then the list to sort by them.
    SortBy,
    /// The lines from here on are a test, or no longer one.
    Quiet(bool),
    /// Changes a part of a local value. A `None` in the path takes its place from the stack,
    /// where the new value is on top.
    Put {
        slot: usize,
        path: Vec<Option<String>>,
        op: Option<BinOp>,
    },
    /// Ends the call as failed, with the text on the stack as the reason.
    Fail,
    /// What fails from here on is taken back, and goes on at `to` with the reason.
    TryBegin {
        to: usize,
        /// Local values from here on are only used inside.
        inner: usize,
    },
    TryEnd,
    /// Runs `fns[func]` once for each item of the list on the stack, all at the same time.
    /// `captured` copies local values: from here, to there.
    Parallel {
        func: usize,
        captured: Vec<(usize, usize)>,
    },
    /// Waits for an event that fits `fns[cond.0]`, which gets copies of local values. The
    /// longest time is on the stack if `timed`. Puts the event there, or `None`.
    WaitEvent {
        event: String,
        cond: Option<(usize, Vec<(usize, usize)>)>,
        timed: bool,
    },
    /// Takes the event out of what `WaitEvent` gave, or fails.
    Came(String),
    /// Takes the key of an agent, and the event if there is one. Without one, the agent only
    /// starts.
    Tell {
        agent: String,
        event: Option<String>,
    },
    /// Takes the key of an agent and the question, and waits for how it ends.
    AskAgent(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Each {
    Any,
    All,
    Filter,
    Map,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataOp {
    Add,
    Set,
    All,
    Latest,
    Size,
    Has,
    Get,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Pat {
    Any,
    Bind(usize),
    Equals(Value),
    Variant(String, Option<Box<Pat>>),
    /// The fields of a record, in their order.
    Parts(Vec<Pat>),
}

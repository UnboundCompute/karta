//! Runs instructions until the work pauses, ends or fails.
//!
//! One run is one turn. Everything it does goes into the caller's transaction, so an error
//! undoes the whole turn. The limits on steps and time are here too, so that a loop in one
//! handler cannot keep a "stop" from being seen.

use crate::adapters::Letter;
use crate::ast::BinOp;
use crate::gate;
use crate::program::{Code, DataOp, Each, FIRST_SLOT, KEY_SLOT, Op, Pat, Program, START_SLOT};
use crate::store::{EngineError, Fault, json, unjson};
use crate::value::Value;
use crate::work::{Desk, Spare};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const STEPS: u64 = 2_000_000;
const TIME: Duration = Duration::from_secs(1);
/// Keeps saved values far below the nesting that the reader of saved values accepts.
const MAX_DEPTH: usize = 24;
const MAX_FRAME: usize = 8_000_000;

/// The place where work stands. This is all there is, and it is saved at each pause.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Frame {
    pc: usize,
    stack: Vec<Value>,
    locals: Vec<Value>,
    /// What this work has read, and how new the data was then. Used to find a `Conflict`.
    reads: BTreeMap<String, i64>,
}

impl Frame {
    pub fn new(slots: usize, key: Value, start: Value) -> Frame {
        let mut locals = vec![Value::Unit; slots.max(FIRST_SLOT)];
        locals[KEY_SLOT] = key;
        locals[START_SLOT] = start;
        Frame {
            locals,
            ..Frame::default()
        }
    }
    pub fn set(&mut self, slot: usize, v: Value) {
        if self.locals.len() <= slot {
            self.locals.resize(slot + 1, Value::Unit);
        }
        self.locals[slot] = v;
    }
    pub fn push(&mut self, v: Value) {
        self.stack.push(v);
    }
    /// The value a condition or a role has left.
    pub fn result(&mut self) -> Value {
        self.stack.pop().unwrap_or(Value::Unit)
    }
}

/// What an AI call is given, as it is saved.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Question {
    pub role: String,
    pub parts: Vec<String>,
}

impl Question {
    /// A `Context` may hold another one, whose role is a role too.
    fn add(&mut self, values: &[Value]) {
        for v in values {
            match v {
                Value::Context(inner) => self.add(inner),
                Value::Role(text) => {
                    if !self.role.is_empty() {
                        self.role.push_str("\n\n");
                    }
                    self.role.push_str(text);
                }
                other => self.parts.push(other.show()),
            }
        }
    }

    /// Reads a saved call. Older files hold a plain list, with no mark on the role.
    pub fn read(saved: &str) -> Result<Question, EngineError> {
        if saved.starts_with('[') {
            return Ok(Question {
                role: String::new(),
                parts: unjson(saved)?,
            });
        }
        unjson(saved)
    }
}

/// Points at the code of some work inside a program.
#[derive(Clone, Copy, Debug)]
pub struct WorkRef {
    pub is_on: bool,
    pub place: usize,
}

impl WorkRef {
    pub fn code<'p>(&self, program: &'p Program, kind: &str) -> Result<&'p Code, EngineError> {
        program
            .agent(kind)
            .and_then(|a| {
                if self.is_on {
                    a.ons.get(self.place).map(|o| &o.code)
                } else {
                    a.works.get(self.place).map(|w| &w.code)
                }
            })
            .ok_or_else(|| EngineError::Other("saved work has lost its code".into()))
    }
}

/// Who runs the code, for data, rules and what it asks for.
#[derive(Clone, Copy, Debug)]
pub struct Who<'a> {
    pub agent: i64,
    pub kind: &'a str,
    pub work: Option<i64>,
    pub event: Option<i64>,
    pub turn: i64,
}

/// How `count` counts.
#[derive(Clone, Copy, Debug)]
pub struct Counting {
    /// An action never counts itself.
    pub except: Option<i64>,
    /// `None` counts for the whole program.
    pub agent: Option<i64>,
    /// The moment for which it counts.
    pub at: i64,
    /// Every count is zero. Used to find out if only a count is in the way.
    pub zero: bool,
}

#[derive(Debug, PartialEq)]
pub enum End {
    Done,
    /// The work asked the AI. The request is saved.
    Think(i64),
    /// The work waits for this action.
    Act(i64),
    /// The result is known at once, because the action was blocked.
    Again,
    Wait(i64),
    /// The code cancelled the work it is in.
    Cancelled,
}

pub struct Turn<'a> {
    pub desk: &'a Desk<'a>,
    /// Whose code runs.
    pub program: &'a Program,
    /// Whose rules apply.
    pub newest: &'a Program,
    pub who: Option<Who<'a>>,
    pub counting: Counting,
    /// When places taken by a `count` with a time window end, if asked for.
    pub ends: Option<Vec<i64>>,
    pub handled: bool,
    /// Names that may have become free or have new work.
    pub touched: Vec<String>,
    steps: u64,
    since: Instant,
}

type Res<T> = Result<T, Fault>;

pub fn error<T>(message: impl Into<String>) -> Res<T> {
    Err(Fault::Error(message.into()))
}

/// Number of parts and depth.
fn weigh(v: &Value) -> (usize, usize) {
    let many = |items: &mut dyn Iterator<Item = &Value>| {
        items.fold((1, 1), |(n, d), v| {
            let (vn, vd) = weigh(v);
            (n + vn, d.max(vd + 1))
        })
    };
    match v {
        Value::Text(s) | Value::Person(s) | Value::Id(s) | Value::Role(s) => (1 + s.len() / 16, 1),
        Value::List(items) | Value::Context(items) => many(&mut items.iter()),
        Value::Record(fields) => many(&mut fields.iter().map(|(_, v)| v)),
        Value::Variant(_, Some(v)) => many(&mut std::iter::once(&**v)),
        _ => (1, 1),
    }
}

impl<'a> Turn<'a> {
    pub fn new(
        desk: &'a Desk<'a>,
        program: &'a Program,
        newest: &'a Program,
        who: Option<Who<'a>>,
    ) -> Turn<'a> {
        Turn {
            desk,
            program,
            newest,
            who,
            counting: Counting {
                except: None,
                agent: who.map(|w| w.agent),
                at: desk.now,
                zero: false,
            },
            ends: None,
            handled: false,
            touched: Vec::new(),
            steps: 0,
            since: Instant::now(),
        }
    }

    /// Runs a condition, a key or a role to its end and gives its value.
    pub fn eval(&mut self, code: &Code, frame: &mut Frame) -> Res<Value> {
        match self.run(code, frame)? {
            End::Done => Ok(frame.result()),
            _ => error("A condition tried to pause"),
        }
    }

    pub fn test(&mut self, code: &Code, frame: &mut Frame) -> Res<bool> {
        match self.eval(code, frame)? {
            Value::Bool(b) => Ok(b),
            other => error(format!(
                "A condition gave `{}`, not true or false",
                other.show()
            )),
        }
    }

    fn spend(&mut self, n: usize) -> Res<()> {
        let before = self.steps;
        self.steps += n as u64;
        if self.steps > STEPS {
            return error("This turn did too much. A turn must be short");
        }
        if before / 256 != self.steps / 256 && self.since.elapsed() > TIME {
            return error("This turn took longer than one second");
        }
        Ok(())
    }

    fn who(&self) -> Res<Who<'a>> {
        match self.who {
            Some(w) => Ok(w),
            None => error("This code belongs to no agent"),
        }
    }

    fn spare(&self) -> Res<Spare> {
        let who = self.who()?;
        Ok(Spare {
            turn: Some(who.turn),
            event: who.event,
        })
    }

    fn checked(&mut self, v: Value) -> Res<Value> {
        let (parts, depth) = weigh(&v);
        self.spend(parts)?;
        if depth > MAX_DEPTH {
            return error("This value has too many levels");
        }
        Ok(v)
    }

    pub fn run(&mut self, code: &Code, f: &mut Frame) -> Res<End> {
        let pop = |f: &mut Frame| match f.stack.pop() {
            Some(v) => Ok(v),
            None => error("The program is damaged: a value is missing"),
        };
        let pop_many = |f: &mut Frame, n: usize| match f.stack.len().checked_sub(n) {
            Some(at) => Ok(f.stack.split_off(at)),
            None => error("The program is damaged: values are missing"),
        };
        loop {
            self.spend(1)?;
            let Some(op) = code.ops.get(f.pc) else {
                return Ok(End::Done);
            };
            f.pc += 1;
            match op {
                Op::Const(v) => {
                    let v = self.checked(v.clone())?;
                    f.push(v);
                }
                Op::Load(slot) => {
                    let v = f.locals.get(*slot).cloned().unwrap_or(Value::Unit);
                    self.spend(weigh(&v).0)?;
                    f.push(v);
                }
                Op::Store(slot) => {
                    let v = pop(f)?;
                    f.set(*slot, v);
                }
                Op::Pop => {
                    pop(f)?;
                }
                Op::Bin(op) => {
                    let r = pop(f)?;
                    let l = pop(f)?;
                    let v = binary(*op, l, r)?;
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Not => match pop(f)? {
                    Value::Bool(b) => f.push(Value::Bool(!b)),
                    _ => return error("`not` needs true or false"),
                },
                Op::Neg => {
                    let v = match pop(f)? {
                        Value::Int(n) => n.checked_neg().map(Value::Int),
                        Value::Duration(n) => n.checked_neg().map(Value::Duration),
                        _ => return error("`-` needs a number"),
                    };
                    match v {
                        Some(v) => f.push(v),
                        None => return error(TOO_LARGE),
                    }
                }
                Op::Jump(to) => f.pc = *to,
                Op::JumpIfFalse(to) => match pop(f)? {
                    Value::Bool(true) => {}
                    Value::Bool(false) => f.pc = *to,
                    _ => return error("A condition must be true or false"),
                },
                Op::JumpKeep { when, to } => match pop(f)? {
                    Value::Bool(b) if b == *when => {
                        f.push(Value::Bool(b));
                        f.pc = *to;
                    }
                    Value::Bool(_) => {}
                    _ => return error("`and` and `or` need true or false"),
                },
                Op::List(n) => {
                    let v = Value::List(pop_many(f, *n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Record(names) => {
                    let values = pop_many(f, names.len())?;
                    let v = Value::Record(names.iter().cloned().zip(values).collect());
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Context(n) => {
                    let v = Value::Context(pop_many(f, *n)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Join(n) => {
                    let text: String = pop_many(f, *n)?.iter().map(Value::show).collect();
                    let v = self.checked(Value::Text(text))?;
                    f.push(v);
                }
                Op::Some => {
                    let v = Value::some(pop(f)?);
                    let v = self.checked(v)?;
                    f.push(v);
                }
                Op::Field(name) => {
                    let v = field(pop(f)?, name)?;
                    f.push(v);
                }
                Op::Method(name, n) => {
                    let args = pop_many(f, *n)?;
                    let of = pop(f)?;
                    self.spend(weigh(&of).0)?;
                    f.push(method(of, name, &args)?);
                }
                Op::Each { how, param, end } => {
                    let Value::List(items) = pop(f)? else {
                        return error(NOT_A_LIST);
                    };
                    let body = f.pc;
                    let v = self.each(code, f, *how, *param, items)?;
                    debug_assert!(body <= *end);
                    let v = self.checked(v)?;
                    f.push(v);
                    f.pc = *end;
                }
                Op::EndEach => return Ok(End::Done),
                Op::Match {
                    slot,
                    pattern,
                    fail,
                } => {
                    let v = f.locals.get(*slot).cloned().unwrap_or(Value::Unit);
                    self.spend(weigh(&v).0)?;
                    if !matches(pattern, v, f) {
                        f.pc = *fail;
                    }
                }
                Op::NoMatch => return error("Nothing in this `match` fits the value"),
                Op::Next {
                    list,
                    index,
                    item,
                    end,
                } => {
                    let i = match f.locals.get(*index) {
                        Some(Value::Int(i)) => *i,
                        _ => 0,
                    };
                    let found = match f.locals.get(*list) {
                        Some(Value::List(items)) => {
                            usize::try_from(i).ok().and_then(|i| items.get(i)).cloned()
                        }
                        _ => return error(NOT_A_LIST),
                    };
                    match found {
                        Some(v) => {
                            self.spend(weigh(&v).0)?;
                            f.set(*item, v);
                            f.set(*index, Value::Int(i + 1));
                        }
                        None => f.pc = *end,
                    }
                }
                Op::Try => match pop(f)? {
                    Value::Variant(n, Some(v)) if matches!(&*n, "Some" | "Done" | "Answer") => {
                        f.push(*v);
                    }
                    Value::Variant(n, None) if n == "None" => {
                        return error("A value was missing");
                    }
                    other => return error(format!("It ended as {}", other.show())),
                },
                Op::Role => {
                    let v = self.role(f)?;
                    f.push(v);
                }
                Op::AsRole => {
                    let Value::Text(text) = pop(f)? else {
                        return error("A `role` must be a text");
                    };
                    f.push(Value::Role(text));
                }
                Op::Now => f.push(Value::Time(self.desk.now)),
                Op::Data { table, op } => self.data(f, *table, *op)?,
                Op::Count {
                    action,
                    inputs,
                    window,
                } => {
                    let window = match window {
                        true => match pop(f)? {
                            Value::Duration(ms) if ms >= 0 => Some(ms),
                            _ => return error("The time after `in:` must not be negative"),
                        },
                        false => None,
                    };
                    let values = pop_many(f, inputs.len())?;
                    let n = self.count(action, inputs, &values, window)?;
                    f.push(Value::Int(n));
                }
                Op::Act { action, read } => {
                    let args = pop_many(f, 2)?;
                    let (id, blocked) = self.act(action, args, *read)?;
                    match (read, blocked) {
                        (false, _) => f.push(Value::Unit),
                        (true, None) => return Ok(End::Act(id)),
                        (true, Some(result)) => {
                            f.push(result);
                            return Ok(End::Again);
                        }
                    }
                }
                Op::Think => {
                    let Value::Context(parts) = pop(f)? else {
                        return error("`think` needs a `Context`");
                    };
                    return self.think(&parts).map(End::Think);
                }
                Op::Wait => match pop(f)? {
                    Value::Duration(ms) if ms >= 0 => return Ok(End::Wait(ms)),
                    _ => return error("The time to wait must not be negative"),
                },
                Op::CancelAll => {
                    let who = self.who()?;
                    let names = self.desk.cancel_all(who.agent, who.work, self.spare()?)?;
                    self.touched.extend(names);
                    if who.work.is_some() {
                        return Ok(End::Cancelled);
                    }
                }
                Op::CancelName(base) => {
                    let who = self.who()?;
                    let desk = self.desk;
                    let names = desk.cancel_name(who.agent, base, who.work, self.spare()?)?;
                    self.touched.extend(names);
                    if let Some(work) = who.work
                        && self.is_cancelled(work)?
                    {
                        return Ok(End::Cancelled);
                    }
                }
                Op::CancelSelf => {
                    if let Some(work) = self.who()?.work {
                        self.desk.cancel_work(work, self.spare()?)?;
                    }
                    return Ok(End::Cancelled);
                }
                Op::Handled => self.handled = true,
                Op::Report => {
                    let text = pop(f)?.show();
                    self.desk.report(self.who()?.agent, &text)?;
                    f.push(Value::Unit);
                }
                Op::Do { work, inputs } => {
                    let inputs = pop_many(f, *inputs)?;
                    self.start(*work, &inputs)?;
                }
                Op::Return => return Ok(End::Done),
            }
        }
    }

    /// The saved form of a paused frame, if it is not too large.
    pub fn save(&self, frame: &Frame) -> Res<String> {
        let text = json(frame);
        if text.len() > MAX_FRAME {
            return error("This work holds too much to be saved");
        }
        Ok(text)
    }

    fn is_cancelled(&self, work: i64) -> Res<bool> {
        Ok(self
            .desk
            .tx
            .prepare_cached("SELECT state = 'cancelled' FROM work WHERE id = ?1")?
            .query_row([work], |r| r.get(0))?)
    }

    fn each(
        &mut self,
        code: &Code,
        f: &mut Frame,
        how: Each,
        param: usize,
        items: Vec<Value>,
    ) -> Res<Value> {
        let body = f.pc;
        let mut out = Vec::new();
        for item in items {
            self.spend(weigh(&item).0)?;
            f.set(param, item.clone());
            f.pc = body;
            self.run(code, f)?;
            match (how, f.result()) {
                (Each::Map, v) => out.push(v),
                (Each::Any, Value::Bool(true)) => return Ok(Value::Bool(true)),
                (Each::All, Value::Bool(false)) => return Ok(Value::Bool(false)),
                (Each::Filter, Value::Bool(true)) => out.push(item),
                (_, Value::Bool(_)) => {}
                _ => return error("This test must be true or false"),
            }
        }
        Ok(match how {
            Each::Any => Value::Bool(false),
            Each::All => Value::Bool(true),
            Each::Filter | Each::Map => Value::List(out),
        })
    }

    fn role(&mut self, f: &Frame) -> Res<Value> {
        let who = self.who()?;
        let program = self.program;
        let Some(code) = program.agent(who.kind).and_then(|a| a.role.as_ref()) else {
            return error("This agent has no role");
        };
        let mut frame = Frame::new(
            code.slots,
            f.locals[KEY_SLOT].clone(),
            f.locals[START_SLOT].clone(),
        );
        self.eval(code, &mut frame)
    }

    // Data

    fn data(&mut self, f: &mut Frame, table: usize, op: DataOp) -> Res<()> {
        let program = self.program;
        let Some(def) = program.data.get(table) else {
            return error("The program is damaged: unknown data");
        };
        let tx = self.desk.tx;
        let owner = if def.private { self.who()?.agent } else { 0 };
        let record = |row: String| -> Res<Value> {
            let values: Vec<Value> = unjson(&row)?;
            let names = def.fields.iter().map(|(n, _)| n.clone());
            Ok(Value::Record(names.zip(values).collect()))
        };
        // The newest record at the time of a read. A later one with a higher number was
        // written after it.
        let newest = || -> Res<i64> {
            Ok(tx
                .prepare_cached("SELECT COALESCE(MAX(seq), 0) FROM data")?
                .query_row([], |r| r.get(0))?)
        };
        let whole = format!("{}/", def.name);
        let one = |key: &str| format!("{}/{key}", def.name);
        let missing = || Fault::Error("The program is damaged: a value is missing".into());
        match op {
            DataOp::All => {
                let mut stmt = tx.prepare_cached(
                    "SELECT row FROM data WHERE name = ?1 AND agent = ?2 ORDER BY seq",
                )?;
                let mut rows = stmt.query(params![def.name, owner])?;
                let mut out = Vec::new();
                while let Some(r) = rows.next()? {
                    let v = record(r.get(0)?)?;
                    // Reading a record costs more than a step.
                    self.spend(8 + weigh(&v).0)?;
                    out.push(v);
                }
                f.reads.insert(whole, newest()?);
                f.push(Value::List(out));
            }
            DataOp::Latest => {
                let row: Option<String> = tx
                    .prepare_cached(
                        "SELECT row FROM data WHERE name = ?1 AND agent = ?2
                         ORDER BY seq DESC LIMIT 1",
                    )?
                    .query_row(params![def.name, owner], |r| r.get(0))
                    .optional()?;
                f.reads.insert(whole, newest()?);
                f.push(match row {
                    Some(r) => Value::some(record(r)?),
                    None => Value::none(),
                });
            }
            DataOp::Size => {
                let n: i64 = tx
                    .prepare_cached("SELECT COUNT(*) FROM data WHERE name = ?1 AND agent = ?2")?
                    .query_row(params![def.name, owner], |r| r.get(0))?;
                self.spend(usize::try_from(n).unwrap_or(0) / 100)?;
                f.reads.insert(whole, newest()?);
                f.push(Value::Int(n));
            }
            DataOp::Has | DataOp::Get => {
                let value = f.stack.pop().ok_or_else(missing)?;
                let row: Option<String> = if def.key.is_some() {
                    let key = json(&value);
                    f.reads.insert(one(&key), newest()?);
                    tx.prepare_cached(
                        "SELECT row FROM data WHERE name = ?1 AND agent = ?2 AND key = ?3",
                    )?
                    .query_row(params![def.name, owner, key], |r| r.get(0))
                    .optional()?
                } else {
                    // Data with one field: the whole saved row is that field.
                    self.spend(64)?;
                    tx.prepare_cached(
                        "SELECT row FROM data WHERE name = ?1 AND agent = ?2 AND row = ?3 LIMIT 1",
                    )?
                    .query_row(params![def.name, owner, json(&vec![value])], |r| r.get(0))
                    .optional()?
                };
                f.push(match (op, row) {
                    (DataOp::Has, row) => Value::Bool(row.is_some()),
                    (_, Some(r)) => Value::some(record(r)?),
                    (_, None) => Value::none(),
                });
            }
            DataOp::Add | DataOp::Set => {
                let who = self.who()?;
                let at = f.stack.len().checked_sub(def.fields.len());
                let values = f.stack.split_off(at.ok_or_else(missing)?);
                let key = def.key.and_then(|k| values.get(k)).map(json);
                if let Some(key) = &key {
                    let old: Option<(i64, Option<i64>)> = tx
                        .prepare_cached(
                            "SELECT seq, work FROM data
                             WHERE name = ?1 AND agent = ?2 AND key = ?3",
                        )?
                        .query_row(params![def.name, owner, key], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()?;
                    let read = f.reads.get(&one(key)).max(f.reads.get(&whole));
                    if let (Some((seq, by)), Some(read)) = (old, read)
                        && seq > *read
                        && (by.is_none() || by != who.work)
                    {
                        let name = def.name.rsplit('.').next().unwrap_or_default();
                        return error(format!(
                            "Conflict: `{name}` was changed by other code after this work read it"
                        ));
                    }
                    tx.prepare_cached(
                        "DELETE FROM data WHERE name = ?1 AND agent = ?2 AND key = ?3",
                    )?
                    .execute(params![def.name, owner, key])?;
                }
                let row = json(&values);
                self.spend(16 + row.len() / 16)?;
                tx.prepare_cached(
                    "INSERT INTO data (name, agent, key, row, work, at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                )?
                .execute(params![
                    def.name,
                    owner,
                    key,
                    row,
                    who.work,
                    self.desk.now
                ])?;
                f.push(Value::Unit);
            }
        }
        Ok(())
    }

    // Actions, AI calls and new work

    fn count(
        &mut self,
        action: &str,
        names: &[String],
        values: &[Value],
        window: Option<i64>,
    ) -> Res<i64> {
        if self.counting.zero {
            return Ok(0);
        }
        // Names of inputs come from the compiler's own list, so they are safe inside a path.
        let filter: String = (0..names.len())
            .map(|i| format!(" AND json_extract(inputs, '$.{}') = ?{}", names[i], i + 5))
            .collect();
        let mut args: Vec<rusqlite::types::Value> = vec![
            action.to_string().into(),
            self.counting.agent.into(),
            self.counting.except.unwrap_or(0).into(),
            // A place that is not sent yet counts as sent now.
            window
                .map(|w| self.counting.at.saturating_sub(w))
                .unwrap_or(i64::MIN)
                .into(),
        ];
        args.extend(values.iter().map(|v| gate::fingerprint(v).into()));
        let from = format!(
            "FROM places WHERE name = ?1 AND (?2 IS NULL OR agent = ?2) AND action <> ?3
             AND (COALESCE(at, {}) > ?4 OR ?4 = {}){filter}",
            self.desk.now,
            i64::MIN
        );
        let tx = self.desk.tx;
        if let (Some(w), Some(ends)) = (window, self.ends.as_mut()) {
            let mut stmt = tx.prepare(&format!("SELECT COALESCE(at, {}) {from}", self.desk.now))?;
            let rows = stmt.query_map(rusqlite::params_from_iter(&args), |r| r.get::<_, i64>(0))?;
            for at in rows {
                ends.push(at?.saturating_add(w));
            }
        }
        let n: i64 = tx
            .prepare(&format!("SELECT COUNT(*) {from}"))?
            .query_row(rusqlite::params_from_iter(&args), |r| r.get(0))?;
        self.spend(16 + usize::try_from(n).unwrap_or(0) / 16)?;
        Ok(n)
    }

    /// Asks for an action. The rules are checked and the place of `count` is taken here, in
    /// the transaction of the turn, so two actions can never share the last place.
    fn act(&mut self, action: &str, args: Vec<Value>, read: bool) -> Res<(i64, Option<Value>)> {
        let who = self.who()?;
        let (to, text) = match args.as_slice() {
            [Value::Person(to), Value::Text(text)] => (to.clone(), text.clone()),
            _ => return error(format!("`{action}` was given something of the wrong kind")),
        };
        self.spend(64 + text.len() / 16)?;
        let bytes =
            serde_json::to_vec(&Letter { to, text }).map_err(|e| Fault::Error(e.to_string()))?;
        let inputs: Vec<(String, Value)> = ["to", "text"]
            .map(String::from)
            .into_iter()
            .zip(args)
            .collect();
        let why = gate::check(
            self.desk,
            self.newest,
            who.agent,
            who.kind,
            action,
            &inputs,
            None,
        )?;
        let tx = self.desk.tx;
        tx.prepare_cached(
            "INSERT INTO actions (key, agent, work, turn, event, by_case, action, inputs, bytes,
                                  read, state)
             VALUES (lower(hex(randomblob(16))), ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'asked')",
        )?
        .execute(params![
            who.agent,
            who.work,
            who.turn,
            who.event,
            who.work.is_none(),
            action,
            json(&inputs),
            bytes,
            read
        ])?;
        let id = tx.last_insert_rowid();
        if let Some(why) = why {
            let result = Value::variant("Blocked", Some(why));
            if read {
                // The code itself gets the result, so it is not handed over as usual.
                tx.prepare_cached(
                    "UPDATE actions SET state = 'blocked', result = ?2 WHERE id = ?1",
                )?
                .execute(params![id, json(&result)])?;
                let text = format!("`{action}` ended as {}", result.show());
                self.desk.log(who.agent, &text)?;
            } else {
                self.desk
                    .end_action(id, "blocked", Some(result.clone()), "")?;
            }
            return Ok((id, Some(result)));
        }
        gate::take_place(self.desk, id, who.agent, action, &inputs)?;
        Ok((id, None))
    }

    fn think(&mut self, parts: &[Value]) -> Res<i64> {
        let who = self.who()?;
        let Some(work) = who.work else {
            return error("A case cannot use the AI");
        };
        let model = self.program.agent(who.kind).and_then(|a| a.model.clone());
        let mut question = Question::default();
        question.add(parts);
        self.spend(question.parts.iter().map(|p| p.len() / 16).sum())?;
        self.desk
            .tx
            .prepare_cached(
                "INSERT INTO thinks (work, model, request, state) VALUES (?1, ?2, ?3, 'asked')",
            )?
            .execute(params![work, model.unwrap_or_default(), json(&question)])?;
        Ok(self.desk.tx.last_insert_rowid())
    }

    fn start(&mut self, place: usize, inputs: &[Value]) -> Res<()> {
        let who = self.who()?;
        let program = self.program;
        let Some(work) = program.agent(who.kind).and_then(|a| a.works.get(place)) else {
            return error("The program is damaged: unknown work");
        };
        let saved = json(&inputs);
        self.spend(64 + saved.len() / 16)?;
        self.desk
            .tx
            .prepare_cached(
                "INSERT INTO work (agent, name, base, is_on, place, policy, program, state, event,
                                   turn, by_case, inputs)
                 VALUES (?1, ?2, ?2, 0, ?3, 'Queue', ?4, 'queued', ?5, ?6, ?7, ?8)",
            )?
            .execute(params![
                who.agent,
                work.name,
                place,
                program.hash(),
                who.event,
                who.turn,
                who.work.is_none(),
                saved
            ])?;
        self.touched.push(work.name.clone());
        Ok(())
    }
}

const TOO_LARGE: &str = "This calculation gives a number that is too large";
const NOT_A_LIST: &str = "This needs a list";

fn matches(p: &Pat, v: Value, f: &mut Frame) -> bool {
    match (p, v) {
        (Pat::Any, _) => true,
        (Pat::Bind(slot), v) => {
            f.set(*slot, v);
            true
        }
        (Pat::Equals(w), v) => *w == v,
        (Pat::Variant(n, inner), Value::Variant(m, payload)) => {
            *n == m
                && match (inner, payload) {
                    (Some(p), Some(v)) => matches(p, *v, f),
                    (Some(_), None) => false,
                    (None, _) => true,
                }
        }
        _ => false,
    }
}

fn binary(op: BinOp, l: Value, r: Value) -> Res<Value> {
    use BinOp::*;
    use Value as V;
    let order = |a: &i64, b: &i64| match op {
        Lt => Some(a < b),
        Le => Some(a <= b),
        Gt => Some(a > b),
        Ge => Some(a >= b),
        _ => None,
    };
    if let (V::Int(a), V::Int(b)) | (V::Duration(a), V::Duration(b)) | (V::Time(a), V::Time(b)) =
        (&l, &r)
        && let Some(b) = order(a, b)
    {
        return Ok(V::Bool(b));
    }
    let done = match (op, l, r) {
        (Eq, l, r) => return Ok(V::Bool(l == r)),
        (Ne, l, r) => return Ok(V::Bool(l != r)),
        (In, l, V::List(items)) => return Ok(V::Bool(items.contains(&l))),
        (Div | Rem, V::Int(_) | V::Duration(_), V::Int(0)) => {
            return error("A number was divided by zero");
        }
        (Add, V::Int(a), V::Int(b)) => a.checked_add(b).map(V::Int),
        (Sub, V::Int(a), V::Int(b)) => a.checked_sub(b).map(V::Int),
        (Mul, V::Int(a), V::Int(b)) => a.checked_mul(b).map(V::Int),
        (Div, V::Int(a), V::Int(b)) => a.checked_div(b).map(V::Int),
        (Rem, V::Int(a), V::Int(b)) => a.checked_rem(b).map(V::Int),
        (Add, V::Duration(a), V::Duration(b)) => a.checked_add(b).map(V::Duration),
        (Sub, V::Duration(a), V::Duration(b)) => a.checked_sub(b).map(V::Duration),
        (Mul, V::Duration(a), V::Int(b)) => a.checked_mul(b).map(V::Duration),
        (Div, V::Duration(a), V::Int(b)) => a.checked_div(b).map(V::Duration),
        (Add, V::Time(a), V::Duration(b)) => a.checked_add(b).map(V::Time),
        (Sub, V::Time(a), V::Duration(b)) => a.checked_sub(b).map(V::Time),
        (Sub, V::Time(a), V::Time(b)) => a.checked_sub(b).map(V::Duration),
        (Add, V::Text(a), V::Text(b)) => Some(V::Text(a + &b)),
        (Add, V::List(mut a), V::List(b)) => {
            a.extend(b);
            Some(V::List(a))
        }
        _ => return error("This calculation does not work with these values"),
    };
    done.map_or_else(|| error(TOO_LARGE), Ok)
}

fn field(v: Value, name: &str) -> Res<Value> {
    let v = match v {
        Value::Variant(n, Some(inner)) if n == "Some" => *inner,
        Value::Variant(n, None) if n == "None" => {
            return error(format!("There is no record to read `{name}` from"));
        }
        other => other,
    };
    let len = |n: usize| Value::Int(i64::try_from(n).unwrap_or(i64::MAX));
    Ok(match (v, name) {
        (v @ Value::Record(_), _) => match v.field(name) {
            Some(v) => v.clone(),
            None => return error(format!("The record has no field `{name}`")),
        },
        (Value::Text(s), "size") => len(s.chars().count()),
        (Value::Text(s), "is_empty") => Value::Bool(s.is_empty()),
        (Value::Text(s), "lower") => Value::Text(s.to_lowercase()),
        (Value::Text(s), "upper") => Value::Text(s.to_uppercase()),
        (Value::Text(s), "trim") => Value::text(s.trim()),
        (Value::List(l), "size") => len(l.len()),
        (Value::List(l), "is_empty") => Value::Bool(l.is_empty()),
        (Value::List(l), "first") => l.into_iter().next().map_or_else(Value::none, Value::some),
        (Value::List(l), "last") => l
            .into_iter()
            .next_back()
            .map_or_else(Value::none, Value::some),
        (Value::Person(p), "address") => Value::Text(p),
        (Value::Int(n), unit) => match crate::parser::unit_ms(unit).map(|ms| n.checked_mul(ms)) {
            Some(Some(ms)) => Value::Duration(ms),
            Some(None) => return error("This length of time is too large"),
            None => return error(format!("A number has no field `{name}`")),
        },
        _ => return error(format!("This value has no field `{name}`")),
    })
}

fn method(of: Value, name: &str, args: &[Value]) -> Res<Value> {
    // Case and outer spaces do not matter: "Stop" typed on a phone is still "stop".
    let fold = |s: &str| s.trim().to_lowercase();
    Ok(match (of, name, args) {
        (Value::Text(s), "is", [Value::Text(t)]) => Value::Bool(fold(&s) == fold(t)),
        (Value::Text(s), "has", [Value::Text(t)]) => {
            Value::Bool(s.to_lowercase().contains(&t.to_lowercase()))
        }
        (Value::Text(s), "has_word", [Value::Text(t)]) => {
            let words = |s: &str| -> Vec<String> {
                s.to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .map(String::from)
                    .collect()
            };
            let wanted = words(t);
            let found = !wanted.is_empty() && words(&s).windows(wanted.len()).any(|w| w == wanted);
            Value::Bool(found)
        }
        (Value::List(l), "has", [v]) => Value::Bool(l.contains(v)),
        (Value::List(mut l), "take", [Value::Int(n)]) => {
            l.truncate(usize::try_from(*n).unwrap_or(0));
            Value::List(l)
        }
        _ => return error(format!("`{name}` does not work with this value")),
    })
}

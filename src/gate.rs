//! The gate: every action passes here when it is asked for, just before it is sent, and
//! before it is sent again. The rules are always those of the newest program.

use crate::program::{Op, Program, Rule, hash};
use crate::store::{EngineError, Fault, json, unjson};
use crate::turn::{Counting, Frame, Turn, Who};
use crate::value::Value;
use crate::work::Desk;
use rusqlite::params;
use std::collections::BTreeMap;

type Res<T> = Result<T, EngineError>;

/// Stands for a value in the table of places, which keeps no content.
pub fn fingerprint(v: &Value) -> String {
    hash(json(v).as_bytes())
}

pub fn take_place(
    desk: &Desk,
    action_id: i64,
    agent: i64,
    action: &str,
    inputs: &[(String, Value)],
) -> Res<()> {
    let prints: BTreeMap<&str, String> = inputs
        .iter()
        .map(|(n, v)| (n.as_str(), fingerprint(v)))
        .collect();
    desk.tx
        .prepare_cached(
            "INSERT INTO karta_places (action, agent, name, inputs) VALUES (?1, ?2, ?3, ?4)",
        )?
        .execute(params![action_id, agent, action, json(&prints)])?;
    Ok(())
}

struct Asked<'a> {
    desk: &'a Desk<'a>,
    program: &'a Program,
    who: Who<'a>,
    key: Value,
    start: Value,
    inputs: &'a [(String, Value)],
    itself: Option<i64>,
}

/// How a rule is tried: at which moment, and with or without counts.
#[derive(Clone, Copy)]
struct Try {
    at: i64,
    zero: bool,
}

impl Asked<'_> {
    /// `inside` is true for rules of the agent, whose `count` covers only that agent.
    /// `Err` means the condition itself went wrong.
    fn matches(
        &self,
        rule: &Rule,
        inside: bool,
        how: Try,
        ends: Option<&mut Vec<i64>>,
    ) -> Res<Result<bool, String>> {
        // A rule outside any agent does not even know which agent acts.
        let who = inside.then_some(self.who);
        let mut turn = Turn::new(self.desk, self.program, self.program, who);
        turn.counting = Counting {
            except: self.itself,
            agent: inside.then_some(self.who.agent),
            at: how.at,
            zero: how.zero,
        };
        turn.ends = ends.is_some().then(Vec::new);
        let (key, start) = if inside {
            (self.key.clone(), self.start.clone())
        } else {
            (Value::Unit, Value::Unit)
        };
        let mut frame = Frame::new(rule.cond.slots, key, start);
        for (i, slot) in rule.inputs.iter().enumerate() {
            let given = match rule.names.get(i) {
                Some(name) => self.inputs.iter().find(|(n, _)| n == name),
                None => self.inputs.get(i),
            };
            if let Some(slot) = slot {
                // A tool may have been asked without this input.
                let none = Value::Json(serde_json::Value::Null);
                frame.set(*slot, given.map_or(none, |(_, v)| v.clone()));
            }
        }
        let result = turn.test(&rule.cond, &mut frame);
        if let (Some(out), Some(found)) = (ends, turn.ends.take()) {
            out.extend(found);
        }
        match result {
            Ok(b) => Ok(Ok(b)),
            Err(Fault::Error(e)) => Ok(Err(e)),
            Err(Fault::Engine(e)) => Err(e),
        }
    }

    /// Is the condition true now and for as long as the program and the settings stay? Only
    /// what cannot change or depend on the inputs counts.
    fn always(&self, rule: &Rule, inside: bool, wanted: bool) -> Res<bool> {
        let changes = |op: &Op| match op {
            Op::Data { .. } | Op::Rows { .. } | Op::Changes | Op::Count { .. } => true,
            Op::Now | Op::Call { .. } => true,
            Op::Load(slot) => rule.inputs.contains(&Some(*slot)),
            _ => false,
        };
        let record = matches!(self.key, Value::Ref(..));
        if record || rule.cond.ops.iter().any(changes) {
            return Ok(false);
        }
        let now = Try {
            at: self.desk.now,
            zero: false,
        };
        Ok(self.matches(rule, inside, now, None)? == Ok(wanted))
    }

    /// Why a ban that matches does so: `Limit(Some(time))`, `Limit(None)` or `Rule`.
    fn reason(&self, rule: &Rule, inside: bool) -> Res<Why> {
        let now = self.desk.now;
        let clear = |how: Try| -> Res<bool> {
            Ok(matches!(self.matches(rule, inside, how, None)?, Ok(false)))
        };
        if !clear(Try {
            at: now,
            zero: true,
        })? {
            return Ok(Why::Rule);
        }
        let mut ends = Vec::new();
        let _ = self.matches(
            rule,
            inside,
            Try {
                at: now,
                zero: false,
            },
            Some(&mut ends),
        )?;
        ends.sort_unstable();
        ends.dedup();
        let at = |t: i64| clear(Try { at: t, zero: false });
        match ends.last() {
            Some(last) if at(*last)? => {}
            _ => return Ok(Why::Never),
        }
        // The first moment at which it is clear. The last one is known to be.
        let (mut low, mut high) = (0, ends.len() - 1);
        while low < high {
            let mid = (low + high) / 2;
            if at(ends[mid])? {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        Ok(Why::Until(ends[high]))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    Until(i64),
    /// Time alone does not clear it, but it is only a count.
    Never,
    Rule,
}

fn asked<'a>(
    desk: &'a Desk<'a>,
    program: &'a Program,
    agent: i64,
    kind: &'a str,
    inputs: &'a [(String, Value)],
    itself: Option<i64>,
) -> Res<Asked<'a>> {
    let (key, start): (String, String) = desk
        .tx
        .prepare_cached("SELECT key, start FROM karta_agents WHERE id = ?1")?
        .query_row([agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(Asked {
        desk,
        program,
        who: Who {
            agent,
            kind,
            work: None,
            event: None,
            turn: 0,
        },
        key: unjson(&key)?,
        start: unjson(&start)?,
        inputs,
        itself,
    })
}

/// Can this tool never pass for this agent, whatever its inputs are? Then the AI does not
/// see it.
pub fn hides(desk: &Desk, program: &Program, agent: i64, kind: &str, tool: &str) -> Res<bool> {
    let asked = asked(desk, program, agent, kind, &[], None)?;
    let own = program.agent(kind).map_or(&[][..], |a| &a.rules);
    let mut allows = own
        .iter()
        .filter(|r| r.allow && r.action == tool)
        .peekable();
    if allows.peek().is_some() {
        let mut open = false;
        for rule in allows {
            open = open || !asked.always(rule, true, false)?;
        }
        if !open {
            return Ok(true);
        }
    }
    let own = own.iter().filter(|r| !r.allow).map(|r| (r, true));
    for (rule, inside) in own.chain(program.forbids.iter().map(|r| (r, false))) {
        if rule.action == tool && asked.always(rule, inside, true)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Gives `None` if the action may go on, or the reason why it is blocked.
///
/// `itself` is the action if it is saved already, so that it does not count itself.
pub fn check(
    desk: &Desk,
    program: &Program,
    agent: i64,
    kind: &str,
    action: &str,
    inputs: &[(String, Value)],
    itself: Option<i64>,
) -> Res<Option<Value>> {
    let asked = asked(desk, program, agent, kind, inputs, itself)?;
    let now = Try {
        at: desk.now,
        zero: false,
    };
    // An agent that the newest program no longer has may do nothing.
    let Some(def) = program.agent(kind) else {
        return Ok(Some(Value::variant("Rule", None)));
    };
    let own = &def.rules;
    // Without an `allow` for it, an action is free. With one, only what matches may pass.
    let mut allows = own.iter().filter(|r| r.allow && r.action == action);
    let mut allowed = allows.clone().next().is_none();
    for rule in allows.by_ref() {
        // An error in the condition means that it does not fit.
        if asked.matches(rule, true, now, None)? == Ok(true) {
            allowed = true;
            break;
        }
    }
    if !allowed {
        return Ok(Some(Value::variant("Rule", None)));
    }
    let bans = own
        .iter()
        .filter(|r| !r.allow)
        .map(|r| (r, true))
        .chain(program.forbids.iter().map(|r| (r, false)));
    let mut worst: Option<Why> = None;
    for (rule, inside) in bans.filter(|(r, _)| r.action == action) {
        // An error in the condition means that it matches.
        let why = match asked.matches(rule, inside, now, None)? {
            Ok(false) => continue,
            Ok(true) => asked.reason(rule, inside)?,
            Err(_) => Why::Rule,
        };
        worst = worst.max(Some(why));
    }
    Ok(worst.map(|w| match w {
        Why::Until(t) => Value::variant("Limit", Some(Value::some(Value::Time(t)))),
        Why::Never => Value::variant("Limit", Some(Value::none())),
        Why::Rule => Value::variant("Rule", None),
    }))
}

/// Does a rule on this action look at its input of this place?
pub fn reads(program: &Program, kind: &str, action: &str, place: usize) -> bool {
    let own = program.agent(kind).map_or(&[][..], |a| &a.rules);
    let mut rules = own.iter().chain(&program.forbids);
    rules.any(|r| {
        let slot = r.inputs.get(place).copied().flatten();
        let loads = |op: &Op| matches!(op, Op::Load(s) if Some(*s) == slot);
        r.action == action && slot.is_some() && r.cond.ops.iter().any(loads)
    })
}

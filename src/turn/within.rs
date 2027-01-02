//! Instructions of a case about the whole case: what it waits for, and its times.

use super::frame::Frame;
use super::{End, Res, Turn, error};
use crate::ai::{self, History, Shape};
use crate::program::{FIRST_SLOT, Hearing, Op, Reminding};
use crate::records::private;
use crate::value::Value;
use crate::work::{Asked, Reminders, TALK_INNER, TALK_TEXT};

impl Turn<'_> {
    pub(super) fn about_case(&mut self, f: &mut Frame, op: &Op) -> Res<()> {
        match op {
            // Its value is saved like that of any instruction, so that the code goes the same
            // way when it runs again.
            Op::Until => {}
            Op::Outer(step, ty) => {
                let v = match f.outer {
                    Some(outer) => self.desk.kept(outer, step, "value", 0)?,
                    None => None,
                };
                let fits = |v: &Value| super::fits::fits(v, ty, self.program);
                let v = self.checked(v.filter(fits).unwrap_or(Value::Unit))?;
                f.push(v);
            }
            Op::Detail(name, ty, up) => {
                let (flow, up) = match (f.flow_id(), f.outer) {
                    (Some(flow), _) => (Some(flow), *up),
                    // The condition of a case that has not begun yet.
                    (None, Some(outer)) => (Some(outer), up.saturating_sub(1)),
                    // A `cleanup`, which is work of its own.
                    (None, None) => (self.desk.flow_of_work(self.who()?.work)?, *up),
                };
                let v = match flow {
                    Some(flow) => self.desk.detail(flow, (name, ty, up), self.program)?,
                    None => Value::Unit,
                };
                let v = self.checked(v)?;
                f.push(v);
            }
            Op::Given(slot, name) => {
                if f.now.local(*slot) == Value::Unit {
                    return error(format!(
                        "This case has no value for `{name}`. It began before the program asked for one"
                    ));
                }
            }
            Op::ChatNow => {
                let person = sender(f)?;
                let who = self.who()?;
                let of = History {
                    agent: who.agent,
                    person: &person,
                    event: i64::MAX,
                    last: self.desk.settings.of(who.kind).chat_context,
                    keeper: self.secret_keeper(),
                };
                let text = ai::history(self.desk, &of)?;
                self.spend(text.len() / 16)?;
                f.push(Value::Context(match text.is_empty() {
                    true => vec![],
                    false => vec![Value::Text(format!("The chat so far:\n{text}"))],
                }));
            }
            Op::Remember => {
                let ms = time(&f.pop()?, "`remember`")?;
                if let Some(flow) = f.flow_id() {
                    self.desk.remember(flow, ms)?;
                }
            }
            Op::Remind(n) => {
                let text = f.pop()?.show();
                let after = f.pop_many(*n)?;
                let after: Res<Vec<i64>> = after.iter().map(|v| time(v, "`remind`")).collect();
                let mut after = after?;
                after.sort_unstable();
                if let Some(flow) = f.flow_id() {
                    self.desk.remind(flow, &Reminders { after, text })?;
                }
            }
            Op::Reminding(r) => {
                let there = self.reminding(f, r)?;
                f.push(Value::Bool(there));
            }
            _ => return error("The program is damaged: unknown instruction"),
        }
        Ok(())
    }

    /// What this person was asked and has not answered, and their cases that go on.
    pub(super) fn still_open(&mut self, f: &Frame, person: &str) -> Res<Option<Value>> {
        let mut text = String::new();
        for q in self
            .desk
            .open_questions(person)?
            .iter()
            .filter(|q| q.talk == 0)
        {
            if let Some(keeper) = self.secret_keeper() {
                private::hand_on(self.desk.tx, q.work, keeper, &q.text)?;
            }
            let at = self.desk.local_time(q.at);
            text.push_str(&format!(
                "- Asked at {at} and not answered yet: {}\n",
                q.text
            ));
        }
        for flow in self.desk.open_flows(self.who()?.agent, person)? {
            if Some(flow.id) != f.flow_id() {
                let (at, first) = (
                    self.desk.local_time(flow.started),
                    self.desk.first_words(&flow)?,
                );
                text.push_str(&format!(
                    "- A case that is open since {at}, \"{}\". It began with: {first}\n",
                    flow.name
                ));
            }
        }
        self.spend(text.len() / 16)?;
        let text = Value::Text(format!("What is still open with this person:\n{text}"));
        Ok((!matches!(&text, Value::Text(t) if t.ends_with(":\n"))).then_some(text))
    }

    /// Finds what the person of this reminder still has to answer.
    fn reminding(&mut self, f: &mut Frame, r: &Reminding) -> Res<bool> {
        let (Some(outer), Some(flow)) = (f.outer, f.flow_id()) else {
            return Ok(false);
        };
        let person = self.desk.flow(flow)?.map_or(String::new(), |f| f.person);
        let open = self.desk.open_questions(&person)?;
        let of = |q: &Asked| q.place.as_ref().is_some_and(|(flow, ..)| *flow == outer);
        let (Some(q), Some(all)) = (open.iter().find(|q| of(q)), self.desk.reminders(outer)?)
        else {
            return Ok(false);
        };
        let purpose = match r.exact && all.text.is_empty() {
            true => q.text.clone(),
            false => all.text,
        };
        // Words that are sent as they are need no facts.
        let facts = if r.exact {
            vec![]
        } else {
            vec![Value::text(&q.text)]
        };
        f.set(r.who, Value::Person(person));
        f.set(r.purpose, Value::Text(purpose));
        f.set(r.facts, Value::Context(facts));
        Ok(true)
    }

    /// Waits for a message, or waits on. Nothing is sent: the text before it was the last.
    pub(super) fn hear(&mut self, f: &mut Frame, h: &Hearing) -> Res<End> {
        let who = self.who()?;
        let (Some(work), Some(place)) = (who.work, f.asks_at()) else {
            return error("Only a case can wait for a message");
        };
        if h.inner && self.desk.has_done_inner(place.0)? {
            f.push(Value::variant("Done", Some(Value::text(""))));
            return Ok(End::Again);
        }
        let talk = if h.inner { TALK_INNER } else { TALK_TEXT };
        if let Some(open) = self.desk.question_at(&place)? {
            if open.talk == talk {
                return Ok(End::Ask(open.id));
            }
            self.desk.close_questions(work, None)?;
        }
        let Value::Person(person) = f.now.local(h.who) else {
            return error("There is nobody whose message could come");
        };
        let flow = place.0;
        let id = self.desk.save_question(&Asked {
            id: 0,
            agent: who.agent,
            work,
            place: Some(place),
            purpose: h.about.clone(),
            text: h.about.clone(),
            shape: Shape::Text,
            items: None,
            exact: true,
            send: None,
            parts: Vec::new(),
            tries: None,
            changes: f.changes,
            at: self.desk.now,
            talk,
        })?;
        self.desk.sent_question(id, &person, 0, false)?;
        // What the person should react to must be out.
        self.desk.let_go(flow, Some(&person))?;
        f.asked(id);
        Ok(End::Ask(id))
    }
}

fn sender(f: &Frame) -> Res<String> {
    match f.now.local(FIRST_SLOT).field("from") {
        Some(Value::Person(person)) => Ok(person.clone()),
        _ => error("There is no message to answer here"),
    }
}

fn time(v: &Value, what: &str) -> Res<i64> {
    match v {
        Value::Duration(ms) if *ms > 0 => Ok(*ms),
        _ => error(format!("A time after {what} must be more than 0")),
    }
}

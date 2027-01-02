//! What a case can hold besides steps: cases, instructions for the AI, and its times.

use super::steps::Outer;
use super::{Checker, Place};
use crate::ai::Shape;
use crate::ast::*;
use crate::diag::Span;
use crate::parser::ROLE;
use crate::program::*;
use crate::value::{Type, Value};
use crate::{ast, program};

/// What stands around an instruction that is written in a case.
const TASK: &str = "Do this now, for the person in this chat";
const HOW: &str = "Use the tools that you have for it, if it needs any. Your answer is sent to the \
    person as it is, so write only one chat message to them, in their language. Use only facts that \
    you were given or got from a tool, and say that something is done only if a tool has done it.";

/// The purpose of a reminder that has no text.
const REMINDER: &str = "Remind them that an answer to this is still missing";

impl<'a> Checker<'a> {
    /// `for WHO` and `if COND` of a case, as one value that is true or false.
    pub(super) fn holds_for(&mut self, c: &ast::Case) {
        let Some(who) = &c.who else {
            return self.condition(c.cond.as_ref());
        };
        let list = Type::list(Type::Person);
        let ty = self.value(who);
        let many = !ty.fits(&Type::Person) && ty.fits(&list);
        if !many && !ty.fits(&Type::Person) {
            self.wrong_hint(
                who.span,
                format!(
                    "`for` needs a person, a group or a list of people, and this is {}",
                    super::words::a(&ty)
                ),
                "Write a person such as the key of the agent, or a group from `config.yaml`",
            );
        }
        self.op(Op::Load(FIRST_SLOT));
        self.op(Op::Field("from".into()));
        self.op(match many {
            true => Op::Method("has".into(), 1),
            false => Op::Bin(BinOp::Eq),
        });
        if c.cond.is_some() {
            let end = self.op(Op::JumpKeep { when: false, to: 0 });
            self.condition(c.cond.as_ref());
            self.patch(end);
        }
    }

    pub(super) fn needs_model(&mut self, span: Span, what: &str) {
        if self.agent.as_ref().is_some_and(|a| !a.has_model) {
            self.wrong_hint(
                span,
                format!("This agent uses no model, so it cannot {what}"),
                "Add `uses model Main` after the agent's key, or a `model` in `config.yaml`",
            );
        }
    }

    /// Declares the values of the steps around a case. Gives the slots of the steps.
    pub(super) fn outer_values(&mut self, known: &[Outer]) -> Vec<(String, usize)> {
        let one = |o: &Outer| {
            let (name, slot) = self.see(o);
            self.op(match o.detail {
                true => Op::Detail(name.clone(), o.ty.clone(), o.up),
                false => Op::Outer(name.clone(), o.ty.clone()),
            });
            self.op(Op::Store(slot));
            (!o.detail).then_some((name, slot))
        };
        known.iter().filter_map(one).collect()
    }

    /// The same for the details alone, in code that runs once the case is over.
    pub(super) fn outer_details(&mut self, known: &[Outer]) {
        let all: Vec<Outer> = known.iter().filter(|o| o.detail).cloned().collect();
        self.outer_values(&all);
    }

    /// Declares one of them. Gives its name and slot.
    pub(super) fn see(&mut self, o: &Outer) -> (String, usize) {
        let slot = self.declare(&o.name, o.ty.clone(), false);
        let needed = o.detail && !matches!(o.ty, Type::Option(_));
        if let Some(v) = self.scopes.last_mut().and_then(|s| s.last_mut()) {
            v.given = needed;
        }
        (o.name.text.clone(), slot)
    }

    /// Adds the names of those that the code reads.
    pub(super) fn used(&self, known: &[(String, usize)], needs: &mut Vec<String>) {
        for (name, slot) in known {
            let reads = |op: &Op| match op {
                Op::Load(s) | Op::Part(s, _) | Op::Item(s) => s == slot,
                Op::Match { slot: s, .. } | Op::Next { list: s, .. } => s == slot,
                Op::WaitEvent {
                    cond: Some((_, captured)),
                    ..
                }
                | Op::Parallel { captured, .. } => captured.iter().any(|(s, _)| s == slot),
                _ => false,
            };
            if self.code.ops.iter().any(reads) && !needs.contains(name) {
                needs.push(name.clone());
            }
        }
    }

    /// The cases in a case, and its reminder.
    pub(super) fn within(
        &mut self,
        c: &'a ast::Case,
        all: &mut Vec<program::Case>,
        name: &str,
        values: &[Outer],
        last: Option<&str>,
    ) {
        for s in &c.body.stmts {
            if let StmtKind::Inner(inner) = &s.kind {
                // Only steps that are written above it.
                let above = values.iter();
                let above = above.filter(|v| v.detail || v.name.span.start < inner.span.start);
                let further = |v: &Outer| Outer {
                    up: v.up + 1,
                    ..v.clone()
                };
                let above: Vec<Outer> = above.map(further).collect();
                let first = all.len();
                self.case_in(inner, all, Some((name, &above)));
                let plan = all.get(first).and_then(|c| c.plan.as_ref());
                if let Some(last) = last
                    && plan.is_some_and(|p| p.needs.iter().any(|n| n == last))
                {
                    self.wrong_hint(
                        inner.span,
                        format!("This case uses `{last}`, and the case around it ends as soon as `{last}` has a value, so it can never be used"),
                        format!("Write a step after `{last}` that waits for something, or do this in a step after `{last}`"),
                    );
                }
            }
        }
        if has_remind(&c.body) {
            all.push(self.reminder(c, name));
        }
    }

    /// The message that reminds a person, as a small case of its own.
    fn reminder(&mut self, c: &ast::Case, name: &str) -> program::Case {
        self.begin(Place::Work);
        let message = self.event_type("Message");
        self.bind_event(&c.pattern, message);
        let exact = self.agent.as_ref().is_some_and(|a| !a.has_model);
        let asking = Asking {
            who: self.slot(),
            whom: String::new(),
            purpose: self.slot(),
            facts: self.slot(),
            names: vec!["What an answer is still missing for".into()],
            exact,
            tries: None,
            items: false,
            answer: None,
            send: self.sends(c.span, "remind"),
        };
        self.op(Op::Reminding(Box::new(Reminding {
            who: asking.who,
            purpose: asking.purpose,
            facts: asking.facts,
            exact,
        })));
        let end = self.op(Op::JumpIfFalse(0));
        self.send_words(asking);
        self.op(Op::Pop);
        self.patch(end);
        self.op(Op::Return);
        program::Case {
            event: "Message".into(),
            code: self.finish(),
            text: String::new(),
            line: self.line(c.span.start),
            plan: Some(Plan {
                name: format!("{name} > reminder"),
                text: String::new(),
                when: Takes::Time,
                cond: None,
                cleanup: None,
                transaction: true,
                no_cancel: false,
                steps: Vec::new(),
                within: Some(name.into()),
                needs: Vec::new(),
                only_cases: false,
                details: Vec::new(),
                unique: Vec::new(),
                tools: Vec::new(),
            }),
        }
    }

    /// A case of other cases is open until one of them is done.
    pub(super) fn wait_for_inner(&mut self, name: &str) {
        self.hear(name.to_string(), true);
        self.op(Op::Pop);
    }

    /// Waits for a message of the person, and leaves its text.
    fn hear(&mut self, about: String, inner: bool) {
        let who = self.slot();
        self.op(Op::Load(FIRST_SLOT));
        self.op(Op::Field("from".into()));
        self.op(Op::Store(who));
        self.op(Op::Hear(Box::new(Hearing { who, about, inner })));
        self.op(Op::Try);
    }

    pub(super) fn instruct(&mut self, span: Span, i: &Instruct) {
        if !self.in_case(span, "An instruction in quotes") {
            return;
        }
        self.pauses(span, "an instruction");
        self.notes(super::fns::does::THINK | super::fns::does::CHANGE);
        self.needs_model(span, "follow an instruction");
        let (heard, text) = (self.slot(), self.slot());
        self.op(Op::Const(Value::text("The message that this is about")));
        self.op(Op::Load(FIRST_SLOT));
        self.op(Op::Field("text".into()));
        self.op(Op::Context(2));
        self.op(Op::Store(heard));
        let top = self.here();
        self.name(ROLE, span);
        self.op(Op::ChatNow);
        self.op(Op::Load(heard));
        self.op(Op::Const(Value::text(TASK)));
        self.value(&i.text);
        self.op(Op::Const(Value::text(HOW)));
        self.op(Op::Context(6));
        let tools = match &i.tools {
            Some(tools) => {
                self.free_moves(tools);
                self.tool_names(tools)
            }
            None => Vec::new(),
        };
        self.op(match tools.is_empty() {
            true => Op::Think,
            false => Op::Ask(Box::new(Ask {
                answer: Shape::Text,
                tools,
                turns: false,
                stream: false,
            })),
        });
        self.op(Op::Try);
        self.op(Op::Store(text));
        self.send_text(span, text);
        let Some(until) = &i.until else { return };
        self.condition(Some(until));
        self.op(Op::Until);
        let more = self.op(Op::JumpIfFalse(0));
        let end = self.op(Op::Jump(0));
        self.patch(more);
        self.op(Op::Const(Value::text("The newest message of the person")));
        self.hear(self.as_written(i.text.span), false);
        self.op(Op::Context(2));
        self.op(Op::Store(heard));
        self.op(Op::Jump(top));
        self.patch(end);
    }

    /// Sends the text in this slot to the person of the case.
    fn send_text(&mut self, span: Span, text: usize) {
        let send = self.sends(span, "an instruction");
        self.op(Op::Load(FIRST_SLOT));
        self.op(Op::Field("from".into()));
        self.op(Op::Load(text));
        self.act_send(send, false);
        self.op(Op::Pop);
    }

    pub(super) fn remember(&mut self, span: Span, time: &Expr) {
        if self.in_case(span, "`remember`") {
            self.want(time, &Type::Duration, "The time after `remember`");
            self.op(Op::Remember);
        }
    }

    pub(super) fn remind(&mut self, span: Span, times: &[Expr], text: Option<&Expr>) {
        if !self.in_case(span, "`remind`") {
            return;
        }
        if self.scopes.len() > 2 {
            self.wrong(span, "`remind` is for the whole case. Write it at its top");
        }
        for time in times {
            self.want(time, &Type::Duration, "Each time after `remind`");
        }
        match text {
            Some(t) => {
                self.want(t, &Type::Text, "What a reminder says");
            }
            None => {
                let model = self.agent.as_ref().is_none_or(|a| a.has_model);
                let text = if model { REMINDER } else { "" };
                self.op(Op::Const(Value::text(text)));
            }
        }
        self.op(Op::Remind(times.len()));
    }

    /// The code of a case inside this one is made once this one is done.
    pub(super) fn inner_case(&mut self, c: &ast::Case) {
        if self.in_case(c.span, "A case inside other code") && self.scopes.len() > 2 {
            self.wrong_hint(
                c.span,
                "A case can only stand at the top of another case",
                "To use it only sometimes, write an `if` after its words",
            );
        }
    }

    fn in_case(&mut self, span: Span, what: &str) -> bool {
        if self.flow.case.is_none() {
            self.wrong_hint(
                span,
                format!("{what} can only be used in a case"),
                "Write it in a `case \"...\"`, `case exact ...` or `case if ...`",
            );
        }
        self.flow.case.is_some()
    }
}

fn has_remind(b: &Block) -> bool {
    b.stmts
        .iter()
        .any(|s| matches!(s.kind, StmtKind::Remind(..)))
}

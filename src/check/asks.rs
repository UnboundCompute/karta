//! What is told to or asked of a person, in words that the AI finds: `ask<T>` and `say`.

use super::Checker;
use super::deeds::From;
use super::fns::does;
use super::words::a;
use crate::ai::Shape;
use crate::ast::*;
use crate::diag::Span;
use crate::program::{Asking, Op, Pat};
use crate::value::{Type, Value};

impl Checker<'_> {
    /// `ask<T>(PERSON, "purpose", facts...)` gives a T.
    pub(super) fn ask(&mut self, span: Span, ty: &TypeName, args: &[Arg]) -> Type {
        let gives = self.type_of(ty);
        let answer = self.shape(&gives, ty.name.span);
        if !can_say(&answer) {
            self.wrong_hint(
                ty.name.span,
                "A person cannot give a saved record",
                "Ask for its id, as a Text or an Int, and look for it with that",
            );
        }
        let asking = self.addressed(span, "ask", args, Some((answer, &gives)));
        self.op(Op::Words(Box::new(asking.clone())));
        self.op(Op::AskPerson(Box::new(asking)));
        self.op(Op::Try);
        gives
    }

    /// `say(PERSON, "purpose", facts...)`. With `read`, its result is used.
    pub(super) fn say(&mut self, span: Span, args: &[Arg], read: bool) -> Type {
        let asking = self.addressed(span, "say", args, None);
        if !read {
            self.send_words(asking);
            return Type::Unit;
        }
        let (who, send) = (asking.who, asking.send.clone());
        let text = self.slot();
        self.op(Op::Words(Box::new(asking)));
        self.op(Op::Store(text));
        let written = self.op(Op::Match {
            slot: text,
            pattern: Pat::Variant("Answer".into(), Some(Box::new(Pat::Bind(text)))),
            fail: 0,
        });
        self.op(Op::Load(who));
        self.op(Op::Load(text));
        self.act_send(send, true);
        let end = self.op(Op::Jump(0));
        self.patch(written);
        // Without a text it gives why.
        self.op(Op::Load(who));
        self.op(Op::Load(text));
        self.act_send(None, true);
        self.patch(end);
        let gives = self.deed("send").map_or(Type::Any, |d| d.gives);
        Type::Action(Box::new(gives))
    }

    /// Is this the `say` of Karta, and not something of the program?
    pub(super) fn is_say(&self, f: &Expr) -> bool {
        matches!(&f.kind, ExprKind::Name(n) if n == "say"
            && self.find_var(n).is_none() && self.find_fn(n).is_none())
    }

    /// Finds the words and sends them.
    pub(super) fn send_words(&mut self, asking: Asking) {
        self.op(Op::Load(asking.who));
        let send = asking.send.clone();
        self.op(Op::Words(Box::new(asking)));
        self.op(Op::Try);
        self.act_send(send, false);
    }

    /// Sends the text on the stack to the person under it.
    pub(super) fn act_send(&mut self, send: Option<(Vec<String>, Vec<Value>)>, read: bool) {
        let (inputs, more) = send.map_or((None, vec![]), |(names, more)| (Some(names), more));
        for v in more {
            self.op(Op::Const(v));
        }
        self.op(Op::Act {
            action: "send".into(),
            read,
            inputs,
        });
    }

    pub(super) fn any_of(&mut self, span: Span) -> Type {
        self.op(Op::Const(Value::Unit));
        self.wrong_hint(
            span,
            "`any of` can only be the person of an `ask`",
            "Write `ask<Bool>(any of Staff, \"...\")`",
        )
    }

    fn addressed(
        &mut self,
        span: Span,
        what: &str,
        args: &[Arg],
        answer: Option<(Shape, &Type)>,
    ) -> Asking {
        self.pauses(span, what);
        self.notes(does::CHANGE);
        let mut asking = Asking {
            who: self.slot(),
            whom: String::new(),
            purpose: self.slot(),
            facts: self.slot(),
            names: Vec::new(),
            exact: false,
            tries: None,
            items: false,
            answer: None,
            send: self.sends(span, what),
        };
        let plain: Vec<&Expr> = args
            .iter()
            .filter(|a| a.name.is_none())
            .map(|a| &a.value)
            .collect();
        let [who, purpose, facts @ ..] = plain.as_slice() else {
            self.wrong_hint(
                span,
                format!("`{what}` needs a person and a purpose"),
                "Write the person, in a few words what it is about, and then the facts for it",
            );
            return asking;
        };
        asking.whom = self.as_written(who.span);
        match &who.kind {
            ExprKind::AnyOf(group) if answer.is_some() => {
                let of = Type::list(Type::Person);
                self.want(group, &of, "What stands after `any of`");
            }
            _ => self.want(who, &Type::Person, &format!("The first input of `{what}`")),
        }
        self.op(Op::Store(asking.who));
        self.want(purpose, &Type::Text, "The purpose");
        self.op(Op::Store(asking.purpose));
        let mut last = Type::Unit;
        for fact in facts {
            last = self.value(fact);
            asking.names.push(self.as_written(fact.span));
        }
        self.op(Op::Context(facts.len()));
        self.op(Op::Store(asking.facts));
        for arg in args {
            let Some(n) = &arg.name else { continue };
            match (n.text.as_str(), &arg.value.kind) {
                ("exact", ExprKind::Bool(yes)) => asking.exact = *yes,
                ("exact", _) => {
                    self.wrong(arg.value.span, "`exact` must be `true` or `false`");
                }
                ("tries", _) if answer.is_some() && asking.tries.is_none() => {
                    self.want(&arg.value, &Type::Int, "`tries`");
                    let slot = self.slot();
                    self.op(Op::Store(slot));
                    asking.tries = Some(slot);
                }
                (other, _) => {
                    let takes = match answer {
                        Some(_) => "Besides the facts it takes `exact` and `tries`, each once",
                        None => "Besides the facts it takes `exact`",
                    };
                    self.wrong_hint(n.span, format!("`{other}` does not belong here"), takes);
                }
            }
        }
        if !asking.exact {
            self.notes(does::THINK);
        }
        let no_model = self.agent.as_ref().is_some_and(|a| !a.has_model);
        let items = |ty: &Type| matches!((ty, &last), (Type::List(_), Type::List(_)));
        let by_code = answer.as_ref().is_none_or(|(s, ty)| match s {
            // Answers to numbered things are read one by one.
            Shape::List(of) if items(ty) => of.is_plain(),
            s => s.is_plain(),
        });
        if no_model && !(asking.exact && by_code) {
            let hint = match asking.exact {
                true => {
                    "Add `uses model Main` after the agent's key, or ask for a Text, Int or Bool"
                }
                false => {
                    "Add `uses model Main` after the agent's key, or `exact: true` to send the text as it is"
                }
            };
            self.wrong_hint(
                span,
                format!("This agent uses no model, so it cannot `{what}`"),
                hint,
            );
        }
        if let Some((shape, ty)) = answer {
            asking.items = items(ty);
            asking.answer = Some(shape);
        }
        asking
    }

    /// How a text is sent. Gives the inputs of `send` if it is an action of the program, with
    /// the values of those after the text.
    pub(super) fn sends(&mut self, span: Span, what: &str) -> Option<(Vec<String>, Vec<Value>)> {
        let Some(deed) = self.deed("send") else {
            self.wrong_hint(
                span,
                format!("`{what}` has no way to reach a person"),
                "Add a chat to the program with `use chat`, or write your own `action send(to: Person, text: Text)`",
            );
            return None;
        };
        if deed.from == From::Chat {
            return None;
        }
        let fits = match deed.inputs.as_slice() {
            [(_, to, _), (_, text, _), more @ ..] => {
                *to == Type::Person && *text == Type::Text && more.iter().all(|m| m.2.is_some())
            }
            _ => false,
        };
        if !fits {
            self.wrong(
                span,
                format!(
                    "`{what}` uses `send`, which must take {} and {} here",
                    a(&Type::Person),
                    a(&Type::Text)
                ),
            );
        }
        let names = deed.inputs.iter().map(|i| i.0.clone()).collect();
        let more = deed.inputs.iter().skip(2).filter_map(|i| i.2.clone());
        Some((names, more.collect()))
    }
}

/// Nobody can type a record that is saved in the program.
fn can_say(shape: &Shape) -> bool {
    match shape {
        Shape::Row { .. } => false,
        Shape::List(of) | Shape::Option(of) => can_say(of),
        Shape::Record(all) => all.iter().all(|(_, s)| can_say(s)),
        Shape::Variant(all) => all.iter().all(|(_, s)| s.as_ref().is_none_or(can_say)),
        _ => true,
    }
}

//! Statements that decide what runs next: loops, `if let`, `return`, `fail` and `try`.

use super::code::{Gives, Loop};
use super::words::{a, capital};
use super::{Checker, Place};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// The body of a loop that goes on at `top`. Says whether a `break` leaves it.
    fn turns(&mut self, top: usize, exit: Option<usize>, body: &Block) -> bool {
        self.flow.loops.push(Loop {
            top,
            breaks: Vec::new(),
            tries: self.flow.tries,
        });
        self.block(body);
        self.op(Op::Jump(top));
        if let Some(e) = exit {
            self.patch(e);
        }
        let breaks = self.flow.loops.pop().map_or(Vec::new(), |l| l.breaks);
        for b in &breaks {
            self.patch(*b);
        }
        !breaks.is_empty()
    }

    pub(super) fn while_loop(&mut self, cond: &Expr, body: &Block) -> bool {
        let top = self.here();
        if matches!(cond.kind, ExprKind::Bool(true)) {
            return !self.turns(top, None, body);
        }
        self.condition(Some(cond));
        let exit = self.op(Op::JumpIfFalse(0));
        self.turns(top, Some(exit), body);
        false
    }

    pub(super) fn for_loop(&mut self, name: &Name, list: &Expr, body: &Block) {
        if let ExprKind::Range(from, to) = &list.kind {
            return self.count_loop(name, from, to, body);
        }
        let item = match self.value(list) {
            Type::List(t) => *t,
            Type::Map(k, _) => {
                self.op(Op::Field("keys".into()));
                *k
            }
            Type::Any => Type::Any,
            other => self.wrong(
                list.span,
                format!("`for` needs a list, and this is {}", a(&other)),
            ),
        };
        let (list_slot, index) = (self.slot(), self.slot());
        self.op(Op::Store(list_slot));
        self.op(Op::Const(Value::Int(0)));
        self.op(Op::Store(index));
        self.scopes.push(Vec::new());
        let slot = self.declare(name, item, false);
        let top = self.op(Op::Next {
            list: list_slot,
            index,
            item: slot,
            end: 0,
        });
        self.turns(top, Some(top), body);
        self.scopes.pop();
    }

    /// `for i in a..b` counts, and never builds the list of all numbers.
    fn count_loop(&mut self, name: &Name, from: &Expr, to: &Expr, body: &Block) {
        let (next, end) = (self.slot(), self.slot());
        for (e, slot) in [(from, next), (to, end)] {
            self.want(e, &Type::Int, "Each end of `..`");
            self.op(Op::Store(slot));
        }
        self.scopes.push(Vec::new());
        let slot = self.declare(name, Type::Int, false);
        let top = self.op(Op::Load(next));
        self.op(Op::Load(end));
        self.op(Op::Bin(BinOp::Lt));
        let exit = self.op(Op::JumpIfFalse(0));
        self.op(Op::Load(next));
        self.op(Op::Store(slot));
        self.op(Op::Load(next));
        self.op(Op::Const(Value::Int(1)));
        self.op(Op::Bin(BinOp::Add));
        self.op(Op::Store(next));
        self.turns(top, Some(exit), body);
        self.scopes.pop();
    }

    pub(super) fn leave_loop(&mut self, span: Span, again: bool) {
        let word = if again { "continue" } else { "break" };
        let Some(l) = self.flow.loops.last() else {
            self.wrong(span, format!("`{word}` can only be used in a loop"));
            return;
        };
        let (top, open) = (l.top, self.flow.tries - l.tries);
        for _ in 0..open {
            self.op(Op::TryEnd);
        }
        let jump = self.op(Op::Jump(top));
        if !again && let Some(l) = self.flow.loops.last_mut() {
            l.breaks.push(jump);
        }
    }

    pub(super) fn if_let(
        &mut self,
        pattern: &Pattern,
        value: &Expr,
        then: &Block,
        other: Option<&Block>,
    ) -> bool {
        let ty = self.value(value);
        let slot = self.slot();
        self.op(Op::Store(slot));
        self.scopes.push(Vec::new());
        let pattern = self.pattern(pattern, &ty);
        let skip = self.op(Op::Match {
            slot,
            pattern,
            fail: 0,
        });
        let left = self.block(then);
        self.scopes.pop();
        self.otherwise(skip, left, other)
    }

    /// The `else` after code that `skip` jumps over.
    pub(super) fn otherwise(&mut self, skip: usize, left: bool, other: Option<&Block>) -> bool {
        let Some(b) = other else {
            self.patch(skip);
            return false;
        };
        let end = self.op(Op::Jump(0));
        self.patch(skip);
        let both = self.block(b) && left;
        self.patch(end);
        both
    }

    pub(super) fn return_value(&mut self, span: Span, value: Option<&Expr>) {
        match std::mem::take(&mut self.flow.gives) {
            Gives::Nothing => {
                if let Some(e) = value {
                    self.expr(e);
                    self.wrong_hint(
                        e.span,
                        "Nothing takes this value",
                        "Only a `fn` and a `parallel for` can give a value. Write `return` alone",
                    );
                }
            }
            Gives::This(ty) => {
                match value {
                    Some(e) if ty == Type::Unit => {
                        self.expr(e);
                        self.wrong_hint(
                            e.span,
                            "This function does not say that it gives a value",
                            "Write its type after the inputs: `fn name(...) -> Int`",
                        );
                    }
                    Some(e) => self.want(e, &ty, "What this function gives"),
                    None => {
                        self.op(Op::Const(Value::Unit));
                        if !ty.fits(&Type::Unit) {
                            self.wrong(span, format!("This must give {}", a(&ty)));
                        }
                    }
                }
                self.flow.gives = Gives::This(ty);
            }
            Gives::Found(ty) => {
                let t = match value {
                    Some(e) => self.value(e),
                    None => {
                        self.op(Op::Const(Value::Unit));
                        Type::Unit
                    }
                };
                if !t.fits(&ty) {
                    let message = format!("{} is given here, and {} elsewhere", a(&t), a(&ty));
                    self.wrong(value.map_or(span, |e| e.span), capital(&message));
                }
                self.flow.gives = Gives::Found(ty.join(t));
            }
        }
        self.op(Op::Return);
    }

    pub(super) fn fail(&mut self, why: &Expr) {
        let t = self.value(why);
        self.showable(&t, why.span);
        self.op(Op::Fail);
    }

    pub(super) fn try_block(&mut self, body: &Block, name: Option<&Name>, except: &Block) -> bool {
        // A branch copies values from outside when it first meets them, also in here.
        let inner = match self.outer.is_empty() {
            true => self.code.slots,
            false => usize::MAX,
        };
        let begin = self.op(Op::TryBegin { to: 0, inner });
        self.flow.tries += 1;
        let left = self.block(body);
        self.flow.tries -= 1;
        self.op(Op::TryEnd);
        let end = self.op(Op::Jump(0));
        self.patch(begin);
        self.scopes.push(Vec::new());
        match name {
            Some(n) => {
                let ty = Type::Record("Failure".into(), vec![("why".into(), Type::Text)]);
                let slot = self.declare(n, ty, false);
                self.op(Op::Store(slot));
            }
            None => {
                self.op(Op::Pop);
            }
        }
        let both = self.block(except) && left;
        self.scopes.pop();
        self.patch(end);
        both
    }

    /// `name = value`, `cart.items[0].count += 1` and so on.
    pub(super) fn assign(&mut self, name: &Name, path: &[Step], op: Option<BinOp>, value: &Expr) {
        let found = self.scopes.iter().enumerate().find_map(|(i, s)| {
            let v = s.iter().find(|v| v.name == name.text)?;
            Some((i, v.slot, v.ty.clone(), v.mutable))
        });
        let Some((scope, slot, whole, mutable)) = found else {
            self.expr(value);
            self.unknown(name.span, &name.text, "name");
            return;
        };
        if !mutable {
            let hint = match name.text.as_str() {
                "this" => "Copy it first: `var copy = this`, then change and return the copy",
                _ => "Define it with `var` instead of `let`",
            };
            self.wrong_hint(name.span, format!("`{}` cannot change", name.text), hint);
        } else if self.outer.last().is_some_and(|o| scope < o.start) {
            self.wrong_hint(
                name.span,
                format!(
                    "`{}` belongs to the code around this `parallel for`",
                    name.text
                ),
                "Give the value with `return`, and use the list of results",
            );
        }
        let mut old = whole;
        let mut steps = Vec::new();
        let mut keys = Vec::new();
        for s in path {
            old = match s {
                Step::Field(n) => {
                    steps.push(Some(n.text.clone()));
                    keys.push(Type::Any);
                    self.part_type(&old, n)
                }
                Step::Index(e) => {
                    if old == Type::Text {
                        self.wrong(e.span, "A letter of a text cannot be set");
                    }
                    steps.push(None);
                    let (key, item) = self.index(&old, e);
                    keys.push(key);
                    item
                }
            };
        }
        let new = match op {
            None => {
                if old == Type::Decimal {
                    self.want(value, &old, "This value");
                    Type::Decimal
                } else {
                    self.value(value)
                }
            }
            Some(op) => {
                let t = self.value(value);
                self.combine(op, &old, &t, name.span.to(value.span))
            }
        };
        if !new.fits(&old) {
            self.wrong(
                value.span,
                format!("`{}` holds {}, not {}", name.text, a(&old), a(&new)),
            );
        } else if let Some(v) = self
            .scopes
            .iter_mut()
            .flatten()
            .find(|v| v.name == name.text)
        {
            refine(&mut v.ty, &steps, &keys, new);
        }
        self.op(match (steps.is_empty(), op) {
            (true, None) => Op::Store(slot),
            _ => Op::Put {
                slot,
                path: steps,
                op,
            },
        });
    }

    fn part_type(&mut self, of: &Type, n: &Name) -> Type {
        match of {
            Type::Any => Type::Any,
            Type::Record(_, fields) => match fields.iter().find(|(f, _)| *f == n.text) {
                Some((_, t)) => t.clone(),
                None => {
                    let message = format!("{} has no field `{}`", capital(&a(of)), n.text);
                    self.wrong(n.span, message)
                }
            },
            _ => self.wrong(n.span, format!("A field of {} cannot be set", a(of))),
        }
    }

    /// The type of the place inside `[ ]`, whose value it leaves, and of what is there.
    pub(super) fn index(&mut self, of: &Type, at: &Expr) -> (Type, Type) {
        let (key, item) = match of {
            Type::Any => (Type::Any, Type::Any),
            Type::List(t) => (Type::Int, (**t).clone()),
            Type::Map(k, v) => ((**k).clone(), (**v).clone()),
            Type::Text => (Type::Int, Type::Text),
            _ => {
                self.expr(at);
                let message = format!("`[ ]` does not work on {}", a(of));
                let any = self.wrong(at.span, message);
                return (any, Type::Any);
            }
        };
        let t = self.value(at);
        if !t.fits(&key) {
            let message = format!("The place in {} is {}, not {}", a(of), a(&key), a(&t));
            self.wrong(at.span, message);
        }
        (if key == Type::Any { t } else { key }, item)
    }

    pub(super) fn can_stop(&mut self, span: Span) {
        if self.place == Place::Case {
            self.wrong_hint(
                span,
                "`cancel` alone stops the work it is in, and a case is not work",
                "Write `cancel all`, or `cancel` and a name",
            );
        }
        self.notes(super::fns::does::STOP);
    }
}

/// A list or map that began empty learns what it holds from what is put in.
fn refine(ty: &mut Type, steps: &[Option<String>], keys: &[Type], new: Type) {
    let Some((step, rest)) = steps.split_first() else {
        *ty = std::mem::replace(ty, Type::Any).join(new);
        return;
    };
    match (ty, step) {
        (Type::List(t), None) => refine(t, rest, &keys[1..], new),
        (Type::Map(k, v), None) => {
            **k = std::mem::replace(&mut **k, Type::Any).join(keys[0].clone());
            refine(v, rest, &keys[1..], new);
        }
        (Type::Record(_, fields), Some(n)) => {
            if let Some((_, t)) = fields.iter_mut().find(|(f, _)| f == n) {
                refine(t, rest, &keys[1..], new);
            }
        }
        _ => {}
    }
}

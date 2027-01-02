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
            if again && (self.flow.case.is_some() || self.place == Place::Case) {
                self.op(Op::Pass);
                self.op(Op::Return);
                return;
            }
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
        self.scopes.push(Vec::new());
        let skip = self.if_pattern(pattern, value);
        let left = self.block(then);
        self.scopes.pop();
        self.otherwise(skip, left, other)
    }

    /// The step that goes on only if the value is like the pattern.
    pub(super) fn if_pattern(&mut self, pattern: &Pattern, value: &Expr) -> usize {
        let ty = self.value(value);
        let slot = self.slot();
        self.op(Op::Store(slot));
        let pattern = self.pattern(pattern, &ty);
        self.op(Op::Match {
            slot,
            pattern,
            fail: 0,
        })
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
                            "This code does not say that it gives a value",
                            "Write its type after the inputs, such as `name(...) -> Int`",
                        );
                    }
                    Some(e) => self.want(e, &ty, "What this gives"),
                    None => {
                        self.op(Op::Const(Value::Unit));
                        if !ty.fits(&Type::Unit) {
                            self.wrong(span, format!("This must give {}", a(&ty)));
                        }
                    }
                }
                self.flow.gives = Gives::This(ty);
            }
            Gives::Maybe(ty) => {
                match value {
                    Some(e) => self.want(e, &ty, "What this gives"),
                    None => {
                        self.op(Op::Const(Value::Unit));
                    }
                }
                self.flow.gives = Gives::Maybe(ty);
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

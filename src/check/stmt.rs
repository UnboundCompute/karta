//! Statements.

use super::words::{a, plural};
use super::{Checker, Place};
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// Says whether the block always leaves early.
    pub(super) fn block(&mut self, b: &Block) -> bool {
        self.scopes.push(Vec::new());
        let mut left = false;
        for s in &b.stmts {
            if left {
                self.wrong(s.span, "This line can never run");
                break;
            }
            left = self.stmt(s);
        }
        self.scopes.pop();
        left
    }

    fn stmt(&mut self, s: &Stmt) -> bool {
        if self.place == Place::Outside
            && matches!(
                s.kind,
                StmtKind::CancelAll
                    | StmtKind::CancelName(_)
                    | StmtKind::CancelSelf
                    | StmtKind::Do { .. }
            )
        {
            self.wrong(
                s.span,
                "The code of an action only reaches other services. It has no work",
            );
            return false;
        }
        match &s.kind {
            StmtKind::Let {
                name,
                mutable,
                value,
            } => {
                let t = self.value(value);
                let slot = self.declare(name, t, *mutable);
                self.op(Op::Store(slot));
            }
            StmtKind::Assign { name, value } => {
                let t = self.value(value);
                let found = self
                    .scopes
                    .iter_mut()
                    .flatten()
                    .find(|v| v.name == name.text);
                let (slot, old, mutable) = match found {
                    Some(v) => (v.slot, v.ty.clone(), v.mutable),
                    None => {
                        self.unknown(name.span, &name.text, "name");
                        return false;
                    }
                };
                if !mutable {
                    self.wrong_hint(
                        name.span,
                        format!("`{}` cannot change", name.text),
                        "Define it with `var` instead of `let`",
                    );
                } else if !t.fits(&old) {
                    self.wrong(
                        value.span,
                        format!("`{}` holds {}, not {}", name.text, a(&old), a(&t)),
                    );
                } else if let Some(v) = self
                    .scopes
                    .iter_mut()
                    .flatten()
                    .find(|v| v.name == name.text)
                {
                    v.ty = old.join(t);
                }
                self.op(Op::Store(slot));
            }
            StmtKind::If { cond, then, other } => {
                self.condition(Some(cond));
                let skip = self.op(Op::JumpIfFalse(0));
                let mut left = self.block(then);
                match other {
                    Some(b) => {
                        let end = self.op(Op::Jump(0));
                        self.patch(skip);
                        left &= self.block(b);
                        self.patch(end);
                    }
                    None => {
                        self.patch(skip);
                        left = false;
                    }
                }
                return left;
            }
            StmtKind::For { name, list, body } => {
                let item = match self.value(list) {
                    Type::List(t) => *t,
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
                self.block(body);
                self.op(Op::Jump(top));
                self.patch(top);
                self.scopes.pop();
            }
            StmtKind::Return => {
                if let Some((ty, false)) = &self.known.gives
                    && *ty != Type::Unit
                {
                    let what = a(ty);
                    self.wrong(s.span, format!("`return` must give {what} here"));
                }
                self.op(Op::Return);
                return true;
            }
            StmtKind::Give(e) => {
                match self.known.gives.clone() {
                    Some((Type::Unit, _)) => {
                        self.value(e);
                        self.wrong_hint(
                            s.span,
                            "This code gives nothing, so `return` takes no value here",
                            "An action that gives something says so: `action NAME(...) -> Text`",
                        );
                    }
                    Some((ty, _)) => self.want(e, &ty, "What this gives"),
                    None => {
                        self.value(e);
                        self.wrong(s.span, "`return` takes no value here");
                    }
                }
                self.op(Op::Give);
                return true;
            }
            StmtKind::Fail(e) => {
                self.want(e, &Type::Text, "The reason after `fail`");
                self.op(Op::Fail);
                return true;
            }
            StmtKind::Wait(e) => {
                self.pauses(s.span, "wait");
                self.want(e, &Type::Duration, "The time to wait");
                self.op(Op::Wait);
            }
            StmtKind::CancelAll => {
                self.op(Op::CancelAll);
            }
            StmtKind::CancelName(n) => {
                let known = self
                    .agent
                    .as_ref()
                    .is_some_and(|a| a.work_names.contains(&n.text));
                if !known {
                    self.wrong_hint(
                        n.span,
                        format!("No work is called `{}`", n.text),
                        "`cancel` takes the name after `as`, or the name of a `work`",
                    );
                }
                self.op(Op::CancelName(n.text.clone()));
            }
            StmtKind::CancelSelf => {
                if self.place == Place::Case {
                    self.wrong_hint(
                        s.span,
                        "`cancel` alone stops the work it is in, and a case is not work",
                        "Write `cancel all`, or `cancel` and a name",
                    );
                }
                self.op(Op::CancelSelf);
                return true;
            }
            StmtKind::Handled => {
                if self.place != Place::Case {
                    self.wrong(s.span, "`handled` can only be used in a case");
                }
                self.op(Op::Handled);
            }
            StmtKind::Do { name, args } => {
                let works = self.agent.iter().flat_map(|a| &a.works);
                let found = works
                    .enumerate()
                    .find(|(_, (n, _))| *n == name.text)
                    .map(|(i, (_, t))| (i, t.clone()));
                let Some((work, types)) = found else {
                    self.wrong_hint(
                        name.span,
                        format!("There is no work called `{}`", name.text),
                        "`do` starts something written as `work NAME(...) { ... }` in this agent",
                    );
                    return false;
                };
                if types.len() != args.len() {
                    self.wrong(
                        name.span,
                        format!(
                            "`{}` takes {} but {} given",
                            name.text,
                            plural(types.len(), "input"),
                            args.len()
                        ),
                    );
                }
                for (i, e) in args.iter().enumerate() {
                    let ty = types.get(i).cloned().unwrap_or(Type::Any);
                    self.want(e, &ty, "This input");
                }
                self.op(Op::Do {
                    work,
                    inputs: args.len(),
                });
            }
            StmtKind::Expr(e) => return self.discard(e) == Type::Never,
        }
        false
    }

    /// An expression used as a statement. An action here is asked for without waiting for its
    /// result.
    pub(super) fn discard(&mut self, e: &Expr) -> Type {
        let t = match &e.kind {
            ExprKind::Call(f, args) if self.as_action(f).is_some() => {
                let name = self.as_action(f).unwrap_or_default();
                self.action(&name, f, args, false)
            }
            ExprKind::Match(subject, arms) => self.match_expr(e.span, subject, arms, false),
            ExprKind::Think(..) => {
                self.expr(e);
                self.wrong_hint(
                    e.span,
                    "The answer of this AI call is not used",
                    "Keep it: `let answer = think<Text>(...)?`",
                )
            }
            ExprKind::Call(..) | ExprKind::Try(_) => self.expr(e),
            _ => {
                let before = self.errors.len();
                let t = self.expr(e);
                if self.errors.len() == before {
                    self.wrong(e.span, "This line does nothing");
                }
                t
            }
        };
        if let ExprKind::Call(f, _) = &e.kind
            && !matches!(t, Type::Unit | Type::Any)
        {
            match t {
                Type::Action(_) => self.wrong_hint(
                    f.span,
                    "Nothing looks at how this ends",
                    "Add `?` to fail with it, or use `match`",
                ),
                _ => self.wrong(f.span, "The value this gives is not used"),
            };
        }
        self.op(Op::Pop);
        t
    }
}

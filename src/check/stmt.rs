//! Statements.

use super::fns::does::CHANGE;
use super::words::plural;
use super::{Checker, Place};
use crate::ast::*;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    /// Says whether the block always leaves early.
    pub(super) fn block(&mut self, b: &Block) -> bool {
        self.scopes.push(Vec::new());
        let left = self.stmts(&b.stmts);
        self.scopes.pop();
        left
    }

    pub(super) fn stmts(&mut self, all: &[Stmt]) -> bool {
        let mut left = false;
        for s in all {
            if left {
                self.wrong(s.span, "This line can never run");
                break;
            }
            left = self.stmt(s);
        }
        left
    }

    fn stmt(&mut self, s: &Stmt) -> bool {
        self.go_to(s.span.start);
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
                ty,
                mutable,
                value,
            } => {
                let t = match ty {
                    Some(ty) => {
                        let t = self.type_of(ty);
                        self.want(value, &t, "This value");
                        t
                    }
                    None => self.value(value),
                };
                let slot = self.declare(name, t, *mutable);
                self.op(Op::Store(slot));
            }
            StmtKind::Assign {
                name,
                path,
                op,
                value,
            } => self.assign(name, path, *op, value),
            StmtKind::If { cond, then, other } => {
                self.condition(Some(cond));
                let skip = self.op(Op::JumpIfFalse(0));
                let left = self.block(then);
                return self.otherwise(skip, left, other.as_ref());
            }
            StmtKind::For { name, list, body } => self.for_loop(name, list, body),
            StmtKind::While { cond, body } => return self.while_loop(cond, body),
            StmtKind::IfLet {
                pattern,
                value,
                then,
                other,
            } => return self.if_let(pattern, value, then, other.as_ref()),
            StmtKind::Break => {
                self.leave_loop(s.span, false);
                return true;
            }
            StmtKind::Continue => {
                self.leave_loop(s.span, true);
                return true;
            }
            StmtKind::Return(value) => {
                self.return_value(s.span, value.as_ref());
                return true;
            }
            StmtKind::Fail(why) => {
                self.fail(why);
                return true;
            }
            StmtKind::Try { body, name, except } => {
                return self.try_block(body, name.as_ref(), except);
            }
            StmtKind::Wait(e) => {
                self.pauses(s.span, "wait");
                self.want(e, &Type::Duration, "The time to wait");
                self.op(Op::Wait);
            }
            StmtKind::Step(step) => self.step(step),
            StmtKind::Unique(names) => self.unique_details(s.span, names),
            StmtKind::Tool(_) => self.inner_tool(s.span),
            StmtKind::Remember(time) => self.remember(s.span, time),
            StmtKind::Remind(times, text) => self.remind(s.span, times, text.as_ref()),
            StmtKind::Instruct(i) => self.instruct(s.span, i),
            StmtKind::Inner(c) => self.inner_case(c),
            StmtKind::TransactionOff => self.transaction_off(s.span),
            StmtKind::CancelOff => self.cancel_off(s.span),
            StmtKind::FailAsk(why, who) => {
                self.fail_ask(s.span, why, who);
                return true;
            }
            StmtKind::WaitEvent(w) => self.wait_event(s.span, w),
            StmtKind::Tell { agent, key, event } => self.tell(s.span, agent, key, event.as_ref()),
            StmtKind::Cleanup(_) => {
                self.wrong_hint(
                    s.span,
                    "`cleanup` cannot stand here",
                    "Write it once, as the last thing inside an `on`, a `work`, or a case such as `case if ...`",
                );
            }
            StmtKind::CancelAll => {
                self.notes(CHANGE);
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
                self.notes(CHANGE);
                self.op(Op::CancelName(n.text.clone()));
            }
            StmtKind::CancelSelf => {
                self.can_stop(s.span);
                self.op(Op::CancelSelf);
                return true;
            }
            StmtKind::Handled => {
                if self.place != Place::Case {
                    self.wrong(s.span, "`handled` can only be used in a case");
                }
                // A case that matched takes the message anyway. Older programs still say it.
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
                self.notes(CHANGE);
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
            ExprKind::Call(f, args) if self.is_say(f) => self.say(e.span, args, false),
            ExprKind::Match(subject, arms) => self.match_expr(e.span, subject, arms, None),
            ExprKind::If(s) => {
                let left = self.stmts(std::slice::from_ref(s));
                self.op(Op::Const(Value::Unit));
                if left { Type::Never } else { Type::Unit }
            }
            ExprKind::AskAgent(..) => {
                self.expr(e);
                self.wrong_hint(
                    e.span,
                    "Nothing looks at the answer",
                    "Add `?` to fail without one, use `match`, or write `tell` if you need none",
                )
            }
            ExprKind::Think(..) => {
                self.expr(e);
                self.wrong_hint(
                    e.span,
                    "The answer of this AI call is not used",
                    "Keep it: `let answer = think<Text>(...)?`",
                )
            }
            ExprKind::Call(..) | ExprKind::Try(_) | ExprKind::Parallel(..) => self.expr(e),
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
            && !matches!(t, Type::Unit | Type::Any | Type::Data(_))
            && !matches!(self.code.ops.last(), Some(Op::Call { .. }))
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

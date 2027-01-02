//! `parallel for`: its body becomes a function that runs once for each item.

use super::code::{Flow, Gives, Outer};
use super::fns::FnInfo;
use super::words::a;
use super::{Checker, Param};
use crate::ast::*;
use crate::diag::Span;
use crate::program::*;
use crate::value::{Type, Value};

impl Checker<'_> {
    pub(super) fn parallel(&mut self, span: Span, name: &Name, list: &Expr, body: &Block) -> Type {
        self.pauses(span, "parallel for");
        if self.lambda > 0 {
            self.wrong(span, "`parallel for` cannot be used inside `=>`");
        }
        let item = match self.value(list) {
            Type::List(t) => *t,
            Type::Any => Type::Any,
            other => self.wrong(
                list.span,
                format!("`parallel for` needs a list, and this is {}", a(&other)),
            ),
        };
        let func = self.fns.len();
        self.fns.push(FnInfo {
            tool: false,
            // No name of the program can have a space.
            name: "parallel for".into(),
            params: vec![Param {
                name: name.text.clone(),
                ty: item.clone(),
                default: None,
            }],
            gives: Type::Any,
            does: 0,
            calls: Vec::new(),
            code: Code::default(),
        });
        self.calls_fn(span, func);
        let code = Code {
            ops: Vec::new(),
            slots: FIRST_SLOT,
            ..Code::default()
        };
        let flow = Flow {
            gives: Gives::Found(Type::Any),
            func: Some(func),
            ..Flow::default()
        };
        self.outer.push(Outer {
            code: std::mem::replace(&mut self.code, code),
            flow: std::mem::replace(&mut self.flow, flow),
            start: self.scopes.len(),
            captured: Vec::new(),
        });
        self.scopes.push(Vec::new());
        self.declare(name, item, false);
        let left = self.block(body);
        let mut gives = match std::mem::take(&mut self.flow.gives) {
            Gives::Found(t) => t,
            _ => Type::Any,
        };
        if !left {
            if !matches!(gives, Type::Any | Type::Unit) {
                self.wrong_hint(
                    span,
                    format!("This can end without giving {}", a(&gives)),
                    "End every way through it with `return` and a value, or with `fail`",
                );
            }
            gives = Type::Unit;
            self.op(Op::Const(Value::Unit));
            self.op(Op::Return);
        }
        self.scopes.pop();
        let Some(outer) = self.outer.pop() else {
            return Type::Any;
        };
        self.flow = outer.flow;
        let code = std::mem::replace(&mut self.code, outer.code);
        self.fns[func].gives = gives.clone();
        self.fns[func].code = code;
        self.op(Op::Parallel {
            func,
            captured: outer.captured,
        });
        let all = vec![
            ("Done".into(), Some(gives)),
            ("Failed".into(), Some(Type::Text)),
        ];
        Type::list(Type::Union("Result".into(), all))
    }
}

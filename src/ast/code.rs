//! Statements and expressions.

use super::*;

#[derive(Debug, Default)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub depth: usize,
}

#[derive(Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug)]
pub struct StepDecl {
    pub name: Name,
    pub cond: Option<Expr>,
    pub does: StepDoes,
    /// Runs when the condition does not hold, and when the step fails without an `except`.
    pub other: Option<Block>,
    pub except: Option<(Option<Name>, Block)>,
    /// From `step` to where its block begins, or the whole line.
    pub head: Span,
}

/// What the AI is told to do in a case.
#[derive(Debug)]
pub struct Instruct {
    pub text: Expr,
    pub tools: Option<Expr>,
    pub until: Option<Expr>,
}

#[derive(Debug)]
pub enum StepDoes {
    /// `step NAME: T = "find out why" tools [...]`. Without a type it is a text.
    Find(Option<TypeName>, Box<Instruct>),
    Value(Expr),
    Block(Block),
}

#[derive(Debug)]
pub enum StmtKind {
    Let {
        name: Name,
        ty: Option<TypeName>,
        mutable: bool,
        value: Expr,
    },
    /// `name = value`, `name.field = value`, `name[i] += value` and so on.
    Assign {
        name: Name,
        path: Vec<Step>,
        op: Option<BinOp>,
        value: Expr,
    },
    If {
        cond: Expr,
        then: Block,
        other: Option<Block>,
    },
    For {
        name: Name,
        list: Expr,
        body: Block,
    },
    IfLet {
        pattern: Pattern,
        value: Expr,
        then: Block,
        other: Option<Block>,
    },
    While {
        cond: Expr,
        body: Block,
    },
    Break,
    Continue,
    Return(Option<Expr>),
    Fail(Expr),
    Try {
        body: Block,
        name: Option<Name>,
        except: Block,
    },
    Wait(Expr),
    /// `step NAME = ...` or `step NAME if COND { ... } else { ... }`
    Step(Box<StepDecl>),
    /// `transaction off`
    TransactionOff,
    /// `cancel off`
    CancelOff,
    /// `remember 7.days`
    Remember(Expr),
    /// `remind 1.day, 3.days "what to say"`
    Remind(Vec<Expr>, Option<Expr>),
    /// `"text in quotes" tools [...] until COND`
    Instruct(Box<Instruct>),
    /// `unique order`: details that no two open cases may share.
    Unique(Vec<Name>),
    /// A tool inside a case, which is there only while the case is open.
    Tool(Box<Tool>),
    /// A case inside a case.
    Inner(Box<Case>),
    /// `fail "why" ask PERSON`
    FailAsk(Expr, Expr),
    WaitEvent(WaitEvent),
    /// `tell Agent(key), Event(...)`, or without an event `start Agent(key)`.
    Tell {
        agent: Name,
        key: Expr,
        event: Option<(Name, Vec<Arg>)>,
    },
    /// Only found where it must not stand. See `Parser::work_block`.
    Cleanup(Block),
    CancelAll,
    CancelName(Name),
    CancelSelf,
    Handled,
    Do {
        name: Name,
        args: Vec<Expr>,
    },
    Expr(Expr),
}

impl Stmt {
    /// The value it stands for as the last line of a block that gives one. A text alone is one
    /// there, not a task for the AI.
    pub fn gives(&self) -> Option<&Expr> {
        match &self.kind {
            StmtKind::Expr(e) => Some(e),
            StmtKind::Instruct(i) if i.tools.is_none() && i.until.is_none() => Some(&i.text),
            _ => None,
        }
    }
}

/// A step into a value, for an assignment.
#[derive(Debug)]
pub enum Step {
    Field(Name),
    Index(Expr),
}

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    pub depth: usize,
}

#[derive(Debug)]
pub enum Piece {
    Plain(String),
    Value(Expr),
}

#[derive(Debug)]
pub struct Arg {
    pub name: Option<Name>,
    pub value: Expr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BinOp {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    In,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug)]
pub enum ExprKind {
    Int(i64),
    Decimal(Decimal),
    Bool(bool),
    Text(Vec<Piece>),
    Name(String),
    List(Vec<Expr>),
    Record(Vec<(Name, Expr)>),
    Map(Vec<(Expr, Expr)>),
    Index(Box<Expr>, Box<Expr>),
    /// `a..b`, only after `for x in`.
    Range(Box<Expr>, Box<Expr>),
    /// `parallel for x in list { ... }`.
    Parallel(Name, Box<Expr>, Block),
    Field(Box<Expr>, Name),
    Call(Box<Expr>, Vec<Arg>),
    Lambda(Name, Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Try(Box<Expr>),
    /// `ask<T>(PERSON, "purpose", facts...)`
    Ask(TypeName, Vec<Arg>),
    /// `any of GROUP`
    AnyOf(Box<Expr>),
    Think(TypeName, Vec<Arg>),
    Match(Box<Expr>, Vec<Arm>),
    /// An `if` or `if let` that gives a value.
    If(Box<Stmt>),
    /// `ask Agent(key), "..."`.
    AskAgent(Name, Box<Expr>, Box<Expr>),
}

#[derive(Debug)]
pub struct Arm {
    /// More than one when written `A or B`.
    pub patterns: Vec<Pattern>,
    pub guard: Option<Expr>,
    pub body: ArmBody,
    pub span: Span,
}

#[derive(Debug)]
pub enum ArmBody {
    Expr(Expr),
    Block(Block),
}

#[derive(Debug)]
pub enum Pattern {
    Any,
    Bind(Name),
    Int(i64, Span),
    Bool(bool, Span),
    Text(String, Span),
    /// A variant such as `Done(r)`. The inner patterns may be left out.
    Variant(Name, Vec<Pattern>),
}

/// `wait Message(m) if ... for 2.days`.
#[derive(Debug)]
pub struct WaitEvent {
    pub pattern: EventPattern,
    pub cond: Option<Expr>,
    pub time: Option<Expr>,
}

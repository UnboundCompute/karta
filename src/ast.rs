//! The shape of a parsed program.
//!
//! `Expr` and `Block` know how deep they are. The parser refuses anything too deep, so every
//! later step, and dropping the tree, can use plain recursion without
//! risking the stack.

mod outside;

pub use outside::*;

use crate::diag::Span;
use rust_decimal::Decimal;

#[derive(Clone, Debug)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct File {
    pub uses: Vec<(Name, Vec<Name>)>,
    pub history: Vec<Span>,
    pub models: Vec<ModelDecl>,
    /// A model could not be read, so a missing one is not a mistake of its own.
    pub lost_model: bool,
    pub data: Vec<Data>,
    pub forbids: Vec<Rule>,
    pub agents: Vec<Agent>,
    pub imports: Vec<(String, Span)>,
    pub types: Vec<TypeDecl>,
    pub fns: Vec<Fun>,
    /// Held like agents, whose items they become. Their key may be left out.
    pub parts: Vec<Part>,
    pub outside: Outside,
}

/// `fn name(a: Int, b: Text = "x") -> Type { ... }`.
#[derive(Debug)]
pub struct Fun {
    pub name: Name,
    pub params: Vec<Field>,
    pub gives: Option<TypeName>,
    pub body: Block,
}

/// An input of a function or a field of a type, with the value it has when left out.
#[derive(Debug)]
pub struct Field {
    pub name: Name,
    pub ty: TypeName,
    pub default: Option<Expr>,
}

#[derive(Debug)]
pub struct TypeDecl {
    pub name: Name,
    pub kind: TypeKind,
}

#[derive(Debug)]
pub enum TypeKind {
    Record(Vec<Field>, Vec<Fun>),
    /// `A | B(x: Int)`.
    Variants(Vec<(Name, Vec<Field>)>),
}

/// `part Chasing(person: Person) { ... }`.
#[derive(Debug)]
pub struct Part {
    pub name: Name,
    pub key: Option<(Name, TypeName)>,
    pub items: Items,
}

/// `model Main = claude("...", timeout: 2.minutes)`.
#[derive(Debug)]
pub struct ModelDecl {
    pub name: Name,
    pub provider: Name,
    pub settings: Vec<Setting>,
}

#[derive(Debug)]
pub struct Setting {
    pub name: Option<Name>,
    pub value: Literal,
    pub span: Span,
}

#[derive(Debug)]
pub enum Literal {
    Text(String),
    /// A text with a `{value}` in it.
    Mixed,
    Number(i64),
    /// Milliseconds.
    Time(i64),
}

#[derive(Debug)]
pub struct Agent {
    pub name: Name,
    pub key: (Name, TypeName),
    pub model: Option<Name>,
    /// The parts it is made of, in their order.
    pub parts: Vec<Name>,
    pub items: Items,
}

/// What an agent or a part holds.
#[derive(Debug, Default)]
pub struct Items {
    pub routes: Vec<Route>,
    pub roles: Vec<Role>,
    pub data: Vec<Data>,
    pub rules: Vec<Rule>,
    pub cases: Vec<Case>,
    pub ons: Vec<On>,
    pub works: Vec<Work>,
    pub fns: Vec<Fun>,
    pub tools: Vec<Tool>,
    /// The handler that `reply` stands for. It comes after all others of the agent.
    pub reply: Option<On>,
}

#[derive(Debug)]
pub struct TypeName {
    pub name: Name,
    /// What is between `<` and `>`.
    pub of: Vec<TypeName>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RouteKind {
    StartsOn,
    Receives,
    StartsAndReceives,
}

/// `Message(m)` or `Message(_)`.
#[derive(Debug)]
pub struct EventPattern {
    pub event: Name,
    pub bind: Option<Name>,
}

#[derive(Debug)]
pub struct Route {
    pub kind: RouteKind,
    pub pattern: EventPattern,
    pub cond: Option<Expr>,
    pub span: Span,
}

#[derive(Debug)]
pub enum Role {
    Text(Expr),
    File {
        path: String,
        path_span: Span,
        values: Vec<(Name, Expr)>,
    },
}

#[derive(Debug)]
pub struct Data {
    pub name: Name,
    pub fields: Vec<(Name, TypeName, bool)>,
    pub writers: Vec<Name>,
    pub has_keep: bool,
    pub fns: Vec<Fun>,
}

#[derive(Debug)]
pub struct Rule {
    pub allow: bool,
    pub action: Name,
    /// `None` when the rule has no list of inputs. Inside, `None` stands for `_`.
    pub params: Option<Vec<Option<Name>>>,
    pub cond: Option<Expr>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Case {
    pub pattern: EventPattern,
    pub cond: Option<Expr>,
    pub body: Block,
    pub span: Span,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Policy {
    Queue,
    Merge,
    Interrupt,
}

#[derive(Debug)]
pub struct On {
    pub pattern: EventPattern,
    pub cond: Option<Expr>,
    pub name: Option<(Name, Option<Expr>)>,
    pub policy: Policy,
    pub body: Block,
    pub span: Span,
}

#[derive(Debug)]
pub struct Work {
    pub name: Name,
    pub params: Vec<(Name, TypeName)>,
    pub body: Block,
}

/// Something the AI may call.
#[derive(Debug)]
pub struct Tool {
    pub fun: Fun,
    pub what: String,
}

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
    Think(TypeName, Vec<Arg>),
    Match(Box<Expr>, Vec<Arm>),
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

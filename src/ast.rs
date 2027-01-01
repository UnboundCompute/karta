//! The shape of a parsed program.
//!
//! `Expr` and `Block` know how deep they are. The parser refuses anything too deep, so every
//! later step, and dropping the tree, can use plain recursion without risking the stack.

use crate::diag::Span;

#[derive(Clone, Debug, Default)]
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
    pub routes: Vec<Route>,
    pub roles: Vec<Role>,
    pub data: Vec<Data>,
    pub rules: Vec<Rule>,
    pub cases: Vec<Case>,
    pub ons: Vec<On>,
    pub works: Vec<Work>,
}

#[derive(Debug)]
pub struct TypeName {
    pub name: Name,
    pub of: Option<Box<TypeName>>,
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

#[derive(Debug, Default)]
pub struct Data {
    pub name: Name,
    pub fields: Vec<Field>,
    pub unique: Vec<Vec<Name>>,
    pub seen: Option<Vec<SeenItem>>,
    pub writers: Vec<Name>,
    pub keep: Option<i64>,
    pub outside: Option<OutsideDecl>,
    pub fns: Vec<DataFn>,
    /// Written on one line, with the fields in round brackets.
    pub short: bool,
}

#[derive(Debug)]
pub struct Field {
    pub name: Name,
    pub ty: TypeName,
    pub key: bool,
    pub private: bool,
    pub default: Option<Expr>,
    pub was: Option<Name>,
}

/// One part of `seen by`. Without a name it is a bare `if`.
#[derive(Debug)]
pub struct SeenItem {
    pub name: Option<Name>,
    pub cond: Option<Expr>,
}

#[derive(Debug)]
pub struct OutsideDecl {
    pub span: Span,
    /// The environment variable with the address.
    pub address: String,
    /// `table` and `id`, with what they say.
    pub settings: Vec<(Name, String)>,
}

/// A function on a record. It is read, but nothing can call it yet.
#[derive(Debug)]
pub struct DataFn {
    pub name: Name,
    pub params: Vec<(Name, TypeName, Option<Expr>)>,
    pub gives: Option<TypeName>,
    pub body: Block,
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
        mutable: bool,
        value: Expr,
    },
    Assign {
        name: Name,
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
    Return,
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

#[derive(Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
    pub depth: usize,
}

#[derive(Debug)]
pub enum Part {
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
    Bool(bool),
    Text(Vec<Part>),
    Name(String),
    List(Vec<Expr>),
    Record(Vec<(Name, Expr)>),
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
    /// A variant such as `Done(r)`. The inner pattern may be left out.
    Variant(Name, Option<Box<Pattern>>),
}

//! The shape of a parsed program.
//!
//! `Expr` and `Block` know how deep they are. The parser refuses anything too deep, so every
//! later step, and dropping the tree, can use plain recursion without
//! risking the stack.

mod code;
mod data;
mod outside;

pub use code::*;
pub use data::*;
pub use outside::*;

use crate::diag::Span;
use crate::program::When;
use rust_decimal::Decimal;

#[derive(Clone, Debug, Default)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Default)]
pub struct File {
    pub uses: Vec<(Name, Vec<Name>)>,
    pub history: Vec<(Span, Option<i64>)>,
    pub models: Vec<ModelDecl>,
    /// A model could not be read, so a missing one is not a mistake of its own.
    pub lost_model: bool,
    pub data: Vec<Data>,
    pub forbids: Vec<Rule>,
    pub agents: Vec<Agent>,
    pub imports: Vec<(String, Span)>,
    pub types: Vec<TypeDecl>,
    pub fns: Vec<Fun>,
    /// Every agent that uses a model has these.
    pub tools: Vec<Tool>,
    /// Held like agents, whose items they become. Their key may be left out.
    pub parts: Vec<Part>,
    /// Names of agents, each with an event that some code tells it.
    pub told: Vec<(String, String)>,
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
    /// What it means, for the AI that fills it in.
    pub what: Option<String>,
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
    /// Every event that a `wait` in it names.
    pub waits: Vec<EventPattern>,
    pub every: Vec<Timed>,
    pub whenever: Vec<Whenever>,
}

/// `every 1.hour { }` or `every day at "09:00" { }`. Its code is work that nobody can name.
#[derive(Debug)]
pub struct Timed {
    pub when: When,
    pub work: Work,
}

/// `whenever COND { }` or `whenever Order as o if COND { }`. The name of its work stands where
/// the text before the block is.
#[derive(Debug)]
pub struct Whenever {
    /// The data, and the name of the record in the condition and in the work.
    pub record: Option<(Name, Name)>,
    pub cond: Expr,
    pub work: Work,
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
#[derive(Clone, Debug)]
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
pub struct Rule {
    pub allow: bool,
    pub action: Name,
    /// `None` when the rule has no list of inputs. Inside, `None` stands for `_`.
    pub params: Option<Vec<Option<Name>>>,
    pub cond: Option<Expr>,
    pub span: Span,
}

/// What a case looks at.
#[derive(Debug)]
pub enum CaseKind {
    /// `case Message(m) if ...`, which ends in one go.
    Event,
    /// `case exact "stop", "unsubscribe"`
    Exact(Vec<(String, Span)>),
    /// `case if COND`
    If,
    /// `case "what they want"`
    Meaning(String),
}

#[derive(Debug)]
pub struct Case {
    pub how: CaseKind,
    pub pattern: EventPattern,
    /// `for PERSON`, or a group or a list of people.
    pub who: Option<Expr>,
    /// `(day: Time, note: Text? "only if they said one")`: what the AI fills in to begin it.
    pub details: Vec<Field>,
    pub cond: Option<Expr>,
    pub body: Block,
    pub cleanup: Option<Block>,
    /// How it matches, which is the part before its code.
    pub span: Span,
    pub whole: Span,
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
    pub cleanup: Option<Block>,
    pub span: Span,
}

#[derive(Debug)]
pub struct Work {
    pub name: Name,
    pub params: Vec<(Name, TypeName)>,
    pub body: Block,
    pub cleanup: Option<Block>,
}

/// Something the AI may call.
#[derive(Debug)]
pub struct Tool {
    pub fun: Fun,
    pub what: String,
}

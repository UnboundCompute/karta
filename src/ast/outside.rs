//! What reaches other services: actions, events from webhooks and MCP servers.

use super::{Arg, Block, Expr, Name, TypeName};
use crate::diag::Span;

#[derive(Debug, Default)]
pub struct Outside {
    pub actions: Vec<ActionDecl>,
    pub hooks: Vec<HookDecl>,
    /// Events that only agents tell each other.
    pub told: Vec<ToldDecl>,
    pub servers: Vec<ServerDecl>,
}

/// `action NAME(inputs) -> T within TIME keyed { ... } undo { ... }`.
#[derive(Debug)]
pub struct ActionDecl {
    pub name: Name,
    pub inputs: Vec<(Name, TypeName)>,
    pub gives: Option<TypeName>,
    pub within: Option<i64>,
    pub retry: RetryDecl,
    pub code: Block,
    pub undo: Option<Block>,
    pub span: Span,
}

/// What may be done after a result was lost.
#[derive(Debug, Default)]
pub enum RetryDecl {
    #[default]
    Never,
    Repeatable,
    Keyed,
    Check(Block, Span),
}

/// `event NAME(fields)`.
#[derive(Debug)]
pub struct ToldDecl {
    pub name: Name,
    pub fields: Vec<(Name, TypeName)>,
}

/// `event NAME(fields) from webhook "/path" signed hmac("Header", secret("KEY")) { ... }`.
#[derive(Debug)]
pub struct HookDecl {
    pub name: Name,
    pub fields: Vec<(Name, TypeName)>,
    pub path: (String, Span),
    pub signed: Option<SignedDecl>,
    pub code: Block,
    pub span: Span,
}

/// `hmac("Header", secret("KEY"), form: "t={time},v1={sign}", over: "{time}.{body}",
/// time: "Other-Header", within: 5.minutes)`. Only the first two are needed.
#[derive(Debug)]
pub struct SignedDecl {
    pub header: String,
    pub key: Expr,
    pub form: Option<Expr>,
    pub over: Option<Expr>,
    pub time: Option<String>,
    pub within: Option<i64>,
    pub span: Span,
}

/// `mcp NAME = mcp("command")`.
#[derive(Debug)]
pub struct ServerDecl {
    pub name: Name,
    pub args: Vec<Arg>,
    pub span: Span,
}

impl Outside {
    /// Names that the whole program shares.
    pub fn names(&self) -> impl Iterator<Item = &Name> {
        let actions = self.actions.iter().map(|a| &a.name);
        let hooks = self.hooks.iter().map(|h| &h.name);
        let servers = self.servers.iter().map(|s| &s.name);
        let told = self.told.iter().map(|t| &t.name);
        actions.chain(hooks).chain(told).chain(servers)
    }
}

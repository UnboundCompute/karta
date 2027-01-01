//! `data`, as it is written.

use super::{Expr, Fun, Name, TypeName};
use crate::diag::Span;

#[derive(Debug, Default)]
pub struct Data {
    pub name: Name,
    pub fields: Vec<DataField>,
    pub unique: Vec<Vec<Name>>,
    pub seen: Option<Vec<SeenItem>>,
    pub writers: Vec<Name>,
    pub keep: Option<i64>,
    pub outside: Option<OutsideDecl>,
    pub fns: Vec<Fun>,
    /// Written on one line, with the fields in round brackets.
    pub short: bool,
}

#[derive(Debug)]
pub struct DataField {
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

//! Karta: a small programming language for AI agents.

#![forbid(unsafe_code)]

pub mod ast;
pub mod check;
pub mod diag;
pub mod lexer;
pub mod parser;
pub mod program;
pub mod prompt;
pub mod value;

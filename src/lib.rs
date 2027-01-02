//! Karta: a small programming language for AI agents.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod ai;
pub mod ast;
pub mod check;
mod clock;
pub mod diag;
pub mod http;
mod import;
pub mod lexer;
pub mod model;
pub mod parser;
pub mod program;
pub mod prompt;
pub mod secret;
pub mod settings;
pub mod value;

pub mod engine;
pub mod gate;
pub mod outside;
pub mod records;
pub mod store;
pub mod turn;
pub mod web;
pub mod webchat;
pub mod work;
mod zone;

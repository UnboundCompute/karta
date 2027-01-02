//! Karta: a small programming language for AI agents.

#![forbid(unsafe_code)]

pub mod adapters;
pub mod ai;
pub mod ast;
pub mod bundle;
pub mod check;
mod clock;
pub mod command;
pub mod diag;
pub mod http;
mod import;
pub mod lexer;
mod macho;
pub mod model;
pub mod parser;
pub mod program;
pub mod project;
pub mod prompt;
pub mod secret;
pub mod settings;
pub mod show;
pub mod value;

pub mod engine;
pub mod gate;
pub mod moves;
pub mod outside;
pub mod records;
pub mod store;
pub mod trust;
pub mod turn;
pub mod web;
pub mod webchat;
pub mod work;
mod zone;

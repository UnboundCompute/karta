//! Saved records: one table for each `data`, and everything that is done with them.

mod alone;
pub mod book;
pub mod cells;
mod convert;
pub mod def;
pub mod forget;
pub mod history;
pub mod keep;
pub mod log;
pub mod migrate;
pub mod names;
pub mod outside;
pub mod private;
pub mod shape;
pub mod table;
pub mod undo;
pub mod upgrade;
mod write;

pub use names::quote;

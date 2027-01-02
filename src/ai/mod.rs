//! What Karta keeps and checks for the AI, whichever service answers.

mod begin;
mod calls;
mod chat;
mod files;
mod give;
mod plain;
mod question;
mod served;
mod shape;
mod store;
mod when;

pub(crate) use calls::rounds;
pub use chat::{History, heard, history, said};
pub use files::{FileRef, attached, keep, read_file};
pub use give::{give, number};
pub use question::{Piece, Question};
pub use served::{Served, inputs};
pub use shape::{Shape, object};
pub use store::{Asker, SCHEMA, spent};
pub use when::{read_parts, read_time};

//! What Karta keeps and checks for the AI, whichever service answers.

mod arrived;
mod begin;
mod calls;
mod chat;
mod files;
mod give;
mod notes;
mod plain;
mod question;
mod rounds;
mod served;
mod shape;
mod store;
mod when;

pub use arrived::{MOST_BYTES, arrived, decoded, drop_unused, keep_all, used, without_files};
pub(crate) use calls::rounds;
pub use chat::{History, heard, history, said};
pub use files::{FileRef, attached, keep, read_bytes, read_file};
pub use give::{give, number};
pub use question::{Piece, Question};
pub(crate) use rounds::{Chosen, Ready, next_move};
pub use served::{Served, inputs};
pub use shape::{Shape, object};
pub use store::{Asker, NOTHING, SCHEMA, spent};
pub use when::read_parts;

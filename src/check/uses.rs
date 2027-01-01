//! The `use` lines of a program.

use std::collections::BTreeSet;

use super::{Checker, action_inputs, event_fields};
use crate::ast::*;

impl Checker<'_> {
    pub(super) fn uses(&mut self, file: &File) {
        // A program may bring its own channel in place of the built-in one.
        let own: Vec<&str> = file.outside.names().map(|n| n.text.as_str()).collect();
        let chat = ["Message", "send"].into_iter().filter(|n| !own.contains(n));
        self.used.extend(chat.map(String::from));
        let mut seen = BTreeSet::new();
        for (module, names) in &file.uses {
            if module.text != "chat" {
                self.wrong_hint(
                    module.span,
                    format!("The module `{}` is not supported yet", module.text),
                    "Only the built-in `chat` can be used, with `Message` and `send`",
                );
                // Its names are taken as known, so that one missing module gives one error.
                continue;
            }
            for n in names {
                if event_fields(&n.text).is_none() && action_inputs(&n.text).is_none() {
                    self.wrong_hint(
                        n.span,
                        format!("`chat` has nothing called `{}`", n.text),
                        "It offers `Message` and `send`",
                    );
                } else if !seen.insert(&n.text) {
                    self.wrong(n.span, format!("`{}` is used twice", n.text));
                }
            }
        }
    }
}

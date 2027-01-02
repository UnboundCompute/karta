//! Do the tables in other databases have what the program needs? A database that does not
//! answer at the start is looked at later, so it holds up nobody who does not use it.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::line::Line;
use super::worker::REST;
use super::{Away, Outsides, Res};
use crate::program::{DataDef, Program};
use crate::store::Fault;

/// A database whose tables are not known to fit. Each use looks at its table first.
pub(super) enum Unseen {
    /// It did not answer then.
    Since(Instant),
    /// A table of it does not fit, and that was reported.
    Wrong,
}

impl Outsides {
    /// Are all tables and columns there that the program names? Gives what to report about
    /// the databases that do not answer.
    pub fn check(&self, program: &Program) -> Res<Vec<String>> {
        let used = program.data.iter().any(|d| d.more.outside.is_some());
        self.used.set(used);
        let (mut unseen, mut reports) = (BTreeMap::new(), Vec::new());
        for def in &program.data {
            let Some(o) = &def.more.outside else { continue };
            if unseen.contains_key(&o.address) {
                continue;
            }
            let away = self.away(&o.address);
            away.line(|l| l.forget_columns(&o.table));
            match self.fit(def, &away) {
                Err(Fault::Error(why)) if away.line(|l| l.gone) => {
                    unseen.insert(o.address.clone(), Unseen::Since(Instant::now()));
                    if !self.unseen.borrow().contains_key(&o.address) {
                        reports.push(format!(
                            "{why}. Karta looks at its tables as soon as it answers, and until then only what uses them waits or fails"
                        ));
                    }
                }
                other => other?,
            }
        }
        *self.unseen.borrow_mut() = unseen;
        Ok(reports)
    }

    /// The databases to look at again now.
    pub fn to_look_at(&self) -> Vec<String> {
        let unseen = self.unseen.borrow();
        let due = |u: &Unseen| matches!(u, Unseen::Since(t) if t.elapsed() >= REST);
        let due = unseen.iter().filter(|(_, u)| due(u));
        due.map(|(address, _)| address.clone()).collect()
    }

    /// When to look again.
    pub(super) fn next_look(&self, lines: &BTreeMap<String, Line>) -> Option<Duration> {
        let unseen = self.unseen.borrow();
        let left = unseen.iter().filter_map(|(address, u)| match u {
            Unseen::Since(t) if lines.get(address).is_none_or(Line::is_quiet) => {
                Some(REST.saturating_sub(t.elapsed()))
            }
            _ => None,
        });
        left.min()
    }

    /// Looks at the tables of a database that did not answer before. Gives what does not fit.
    pub fn look_again(&self, program: &Program, address: &str) -> Res<Vec<String>> {
        let away = self.away(address);
        let mut wrong = Vec::new();
        for def in &program.data {
            if def
                .more
                .outside
                .as_ref()
                .is_none_or(|o| o.address != address)
            {
                continue;
            }
            match self.fit(def, &away) {
                Err(Fault::Error(_)) if away.line(|l| l.gone) => {
                    let again = Unseen::Since(Instant::now());
                    self.unseen.borrow_mut().insert(address.into(), again);
                    return Ok(Vec::new());
                }
                Err(Fault::Error(why)) => wrong.push(why),
                other => other?,
            }
        }
        let mut unseen = self.unseen.borrow_mut();
        match wrong.is_empty() {
            true => unseen.remove(address),
            false => unseen.insert(address.into(), Unseen::Wrong),
        };
        Ok(wrong)
    }

    /// Fails if a table lacks what its `data` needs.
    pub(super) fn fit(&self, def: &DataDef, away: &Away) -> Res<()> {
        let Some(o) = &def.more.outside else {
            return Ok(());
        };
        let fits = away.columns(&o.table, |columns| {
            let fields = (0..def.fields.len()).map(|i| def.column(i));
            for name in fields.chain([o.id.clone()]) {
                if !columns.contains_key(&name) {
                    let mut there: Vec<&str> = columns.keys().map(String::as_str).collect();
                    there.sort_unstable();
                    return Err(Fault::Error(format!(
                        "The table `{}` in {} has no column `{name}`, which `{}` needs. It has: {}",
                        o.table,
                        o.address,
                        def.short(),
                        there.join(", ")
                    )));
                }
            }
            let kind = columns[&o.id].to_lowercase();
            if !o.text_id && ["char", "text", "uuid"].iter().any(|k| kind.contains(k)) {
                return Err(Fault::Error(format!(
                    "The records of the table `{}` in {} are told apart by `{}`, which holds {kind} and not a number. Add the field `{}: Text` to `{}`",
                    o.table,
                    o.address,
                    o.id,
                    o.id,
                    def.short(),
                )));
            }
            Ok(())
        });
        if fits.is_err() {
            // Somebody may give it the column, so the next use asks again.
            away.line(|l| l.forget_columns(&o.table));
        }
        fits
    }
}

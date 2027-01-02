//! `whenever`: code that runs when a condition becomes true.

use std::collections::BTreeSet;

use super::whole::Whole;
use super::{Checker, Place};
use crate::ast::{self, *};
use crate::program::{self, *};
use crate::value::Type;

impl<'a> Checker<'a> {
    /// The code of each is work of its own, as that of `every`.
    pub(super) fn whenever(&mut self, w: &Whole<'a>, def: &mut AgentDef) {
        for (key, e) in &w.whenever {
            self.key_as(key);
            let table = e.record.as_ref().map(|(data, _)| {
                let found = self.find_data(&data.text);
                if found.is_none() {
                    self.unknown(data.span, &data.text, "data");
                }
                found
            });
            let row = match table {
                Some(Some(t)) => self.row(t),
                _ => Type::Any,
            };
            let cond = self.becomes(e, row.clone());
            if let Some(a) = &mut self.agent {
                a.works.push((e.work.name.text.clone(), vec![row]));
            }
            let mut work = self.work(&e.work, true);
            let text = &self.source.text[e.work.name.span.start..e.work.name.span.end];
            work.name = text.split_whitespace().collect::<Vec<_>>().join(" ");
            super::time::name(&mut work.name, &def.works);
            def.whenever.push(program::Whenever {
                work: def.works.len(),
                data: table.flatten().map(|t| self.data[t].name.clone()),
                cond,
                reads: Vec::new(),
            });
            def.works.push(work);
        }
    }

    fn becomes(&mut self, e: &ast::Whenever, row: Type) -> Code {
        match &e.record {
            Some((_, name)) => {
                self.begin(Place::Plain(
                    "The condition of a `whenever` about one record",
                ));
                self.declare(name, row, false);
            }
            None => self.begin(Place::Watch),
        }
        self.condition(Some(&e.cond));
        self.finish()
    }

    /// Fills in which data each condition reads, once all functions are known.
    pub(super) fn watched(&mut self, file: &'a File, program: &mut Program) {
        for (i, def) in program.agents.iter_mut().enumerate() {
            let own = file.agents.get(i).map(|a| &a.items.whenever);
            for (n, w) in def.whenever.iter_mut().enumerate() {
                if w.data.is_some() {
                    continue;
                }
                let mut seen = Reads::default();
                seen.code(&w.cond, &program.fns);
                // A field of a record may hold another record, which the condition can follow.
                let mut next: Vec<usize> = seen.tables.iter().copied().collect();
                while let Some(d) = next.pop().and_then(|t| program.data.get(t)) {
                    for (t, other) in program.data.iter().enumerate() {
                        let points = d
                            .fields
                            .iter()
                            .any(|(_, ty)| crate::records::table::holds(ty, &other.name));
                        if points && seen.tables.insert(t) {
                            next.push(t);
                        }
                    }
                }
                let names = seen.tables.iter().filter_map(|t| program.data.get(*t));
                w.reads = names.map(|d| d.name.clone()).collect();
                if w.reads.is_empty()
                    && let Some(e) = own.and_then(|o| o.get(n))
                    // An unknown record has an error already.
                    && e.record.is_some() == w.data.is_some()
                {
                    self.wrong_hint(
                        e.cond.span,
                        "This condition reads no data, so nothing can make it true",
                        "Test something that is saved, such as `whenever Order.size > 10 { ... }`",
                    );
                }
            }
        }
    }
}

#[derive(Default)]
struct Reads {
    tables: BTreeSet<usize>,
    fns: BTreeSet<usize>,
}

impl Reads {
    fn code(&mut self, code: &Code, fns: &[program::Fun]) {
        for op in &code.ops {
            match op {
                Op::Data { table, .. } | Op::Rows { table, .. } => {
                    self.tables.insert(*table);
                }
                Op::Call { func, .. } | Op::Parallel { func, .. } if self.fns.insert(*func) => {
                    if let Some(f) = fns.get(*func) {
                        self.code(&f.code, fns);
                    }
                }
                _ => {}
            }
        }
    }
}

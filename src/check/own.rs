//! Types that hold themselves, such as a tree. Inside a type they stand by name only, so that
//! every type stays small. `open` puts the type in the place of the name.

use std::collections::BTreeSet;

use super::Checker;
use super::types::Decl;
use crate::ast::*;
use crate::diag::Span;
use crate::value::Type;

impl Checker<'_> {
    /// The type itself, where only its name was given.
    pub(super) fn open(&mut self, ty: Type) -> Type {
        match ty {
            Type::Own(name) => self.user_type(&name, Span::default()),
            ty => ty,
        }
    }

    /// Notes which types hold themselves, directly or through others.
    pub(super) fn find_loops(&mut self) {
        let names: Vec<String> = self.types.keys().cloned().collect();
        for name in names {
            let mut seen = BTreeSet::new();
            let mut next = self.held_by(&name);
            while let Some(n) = next.pop() {
                if seen.insert(n.clone()) {
                    next.extend(self.held_by(&n));
                }
            }
            if seen.contains(&name) {
                self.loops.insert(name);
            }
        }
    }

    /// The types of the program that stand in the fields of this one.
    fn held_by(&self, name: &str) -> Vec<String> {
        fn names(t: &TypeName, out: &mut Vec<String>) {
            out.push(t.name.text.clone());
            for t in &t.of {
                names(t, out);
            }
        }
        let mut out = Vec::new();
        for fields in self.ways(name) {
            for f in fields {
                names(&f.ty, &mut out);
            }
        }
        out.retain(|n| self.types.contains_key(n));
        out
    }

    /// The fields of each form that a value of this type can have.
    fn ways(&self, name: &str) -> Vec<&[Field]> {
        match self.types.get(name).map(|t| t.decl) {
            Some(Decl::Type(t)) => match &t.kind {
                TypeKind::Record(fields, _) => vec![fields],
                TypeKind::Variants(all) => all.iter().map(|(_, f)| &**f).collect(),
            },
            _ => Vec::new(),
        }
    }

    /// Finds types of which no value can ever be made, because each needs another one first.
    pub(super) fn can_be_made(&mut self) {
        let mut good: BTreeSet<String> = BTreeSet::new();
        loop {
            let ok = |f: &Field| {
                let n = &f.ty.name.text;
                !self.loops.contains(n) || good.contains(n)
            };
            let found = self.loops.iter().filter(|n| !good.contains(*n));
            let found = found.filter(|n| self.ways(n).iter().any(|fields| fields.iter().all(ok)));
            let more: Vec<String> = found.cloned().collect();
            if more.is_empty() {
                break;
            }
            good.extend(more);
        }
        let bad = self.types.iter();
        let bad = bad.filter(|(n, _)| self.loops.contains(*n) && !good.contains(*n));
        let bad: Vec<(String, Span)> = bad
            .filter_map(|(n, t)| match t.decl {
                Decl::Type(d) => Some((n.clone(), d.name.span)),
                Decl::Data => None,
            })
            .collect();
        for (name, span) in bad {
            self.wrong_hint(
                span,
                format!("No `{name}` can ever be made, because each one needs another one first"),
                "Let one of its fields be left out with `?`, or be a list, or add a form without it",
            );
        }
    }

    /// The types that hold themselves, for code that looks at values while it runs.
    pub(super) fn own_types(&mut self) -> Vec<(String, Type)> {
        let all = self.loops.clone().into_iter();
        all.map(|n| (n.clone(), self.user_type(&n, Span::default())))
            .collect()
    }
}

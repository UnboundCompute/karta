//! Small pieces of the sentences in error messages.

use crate::value::Type;

/// A type with its article, for use in a sentence.
pub(super) fn a(t: &Type) -> String {
    let s = t.show();
    match t {
        Type::Any | Type::Unit | Type::Never => s,
        _ if s.starts_with("the ") => s,
        Type::Id | Type::Int => format!("an {s}"),
        Type::Option(_) => format!("an {s}"),
        Type::Data(_) if s.starts_with(['A', 'E', 'I', 'O', 'U']) => format!("an {s}"),
        _ => format!("a {s}"),
    }
}

pub(super) fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
}

pub(super) fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

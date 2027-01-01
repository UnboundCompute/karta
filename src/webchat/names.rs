//! The names of people.

use crate::diag::is_bidi;

pub const MAX_NAME: usize = 40;

/// A name as it is used everywhere: it is the identity of a sender, so two that look the same
/// must not be two people.
pub fn clean_name(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    let hidden = |c: char| {
        c.is_control()
            || is_bidi(c)
            || matches!(c, '\u{AD}' | '\u{115F}' | '\u{1160}' | '\u{180E}' | '\u{200B}'
                | '\u{2028}' | '\u{2029}' | '\u{2060}'..='\u{2065}' | '\u{206A}'..='\u{206F}'
                | '\u{2800}' | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}')
    };
    if raw.contains(hidden) {
        return Err("A name cannot have control characters or other hidden ones".into());
    }
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if same(&name).is_empty() {
        return Err("A name cannot be empty".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("A name can have at most {MAX_NAME} characters"));
    }
    Ok(name)
}

pub(super) fn same(name: &str) -> String {
    // The two joiners are needed in some scripts, but cannot be seen by themselves.
    let seen = name
        .chars()
        .filter(|c| !matches!(c, '\u{200C}' | '\u{200D}'));
    seen.collect::<String>().to_lowercase()
}

/// Reads names with commas between them.
pub fn names(list: &str) -> Result<Vec<String>, String> {
    let mut all: Vec<String> = Vec::new();
    for raw in list.split(',') {
        let name = clean_name(raw)?;
        if all.iter().any(|n| same(n) == same(&name)) {
            return Err(format!("{name} is named twice"));
        }
        all.push(name);
    }
    Ok(all)
}

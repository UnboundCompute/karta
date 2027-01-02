//! The words of the language, and those that it does not know yet.

/// Parts of the language that this version does not run. Naming one is always an error.
const UNSUPPORTED: &[(&str, &str)] = &[
    ("judge", "Judges, AI questions used in a case, are"),
    ("goal", "Goals are"),
    ("budget", "Budgets are"),
    ("adapter", "Adapters written in Karta are"),
    ("trusted", "Trust labels are"),
    ("deadline", "Deadlines are"),
    ("box", "Boxes are"),
    ("compute", "`compute` is"),
    ("decide", "`decide` is"),
    ("release", "Releasing labels with `release` is"),
    ("endorse", "Raising trust with `endorse` is"),
    ("end", "Ending an agent with `end` is"),
    ("close", "Closing goals is"),
    ("later", "`later` is"),
    ("needs", "Approvals are"),
    ("from", "Trust labels, such as `from untrusted`, are"),
    ("as", "`as service` is"),
    ("touch", "Rules on what an action touches are"),
    ("export", "`export` is"),
    ("suppress", "`suppress` is"),
    ("asker", "Rules about who asked, with `asker`, are"),
];

pub fn unsupported(word: &str) -> Option<String> {
    UNSUPPORTED
        .iter()
        .find(|(w, _)| *w == word)
        .map(|(_, what)| format!("{what} not supported yet"))
}

/// Words that always mean something where a value or a line begins, so no variable can have
/// them as its name.
pub fn reserved(word: &str) -> bool {
    const WORDS: &[&str] = &[
        "let", "var", "if", "else", "match", "for", "return", "wait", "cancel", "handled", "think",
        "true", "false", "and", "or", "not", "in", "is", "Context", "Some", "None", "parallel",
        "while", "break", "continue", "fail", "try", "except",
    ];
    WORDS.contains(&word)
}

/// Words that the language also calls, so what the program calls needs another name.
pub fn called(word: &str) -> bool {
    reserved(word) || ["report", "count", "now", "role", "file", "ask", "all"].contains(&word)
}

/// Words that begin something only if more follows, so a value can have them as its name.
pub(super) fn soft(word: &str) -> bool {
    const WORDS: &[&str] = &["work", "do", "start", "tell", "cleanup", "file", "all"];
    WORDS.contains(&word) || TOP_WORDS.contains(&word) || AGENT_WORDS.contains(&word)
}

pub const TOP_WORDS: &[&str] = &[
    "use", "keep", "model", "agent", "data", "forbid", "allow", "event", "action", "judge", "goal",
    "part", "import", "adapter", "type", "fn", "whenever", "every", "budget", "trusted", "mcp",
];
pub(super) const AGENT_WORDS: &[&str] = &[
    "starts", "receives", "role", "data", "allow", "forbid", "case", "on", "work", "judge", "goal",
    "budget", "whenever", "every", "parts", "deadline", "end", "fn", "let", "trusted", "tool",
    "reply",
];

/// Milliseconds in one of a unit of time.
pub fn unit_ms(unit: &str) -> Option<i64> {
    Some(match unit {
        "millisecond" | "milliseconds" => 1,
        "second" | "seconds" => 1000,
        "minute" | "minutes" => 60_000,
        "hour" | "hours" => 3_600_000,
        "day" | "days" => 86_400_000,
        "year" | "years" => 365 * 86_400_000,
        _ => return None,
    })
}

//! The words of the language, and those that it does not know yet.

/// Parts of the language that this version does not run. Naming one is always an error.
const UNSUPPORTED: &[(&str, &str)] = &[
    ("judge", "Judges, AI questions used in a case, are"),
    ("goal", "Goals are"),
    ("budget", "Budgets are"),
    ("whenever", "`whenever` rules are"),
    ("every", "`every` rules are"),
    ("part", "Parts are"),
    ("parts", "Parts are"),
    ("import", "Importing other modules is"),
    ("adapter", "Adapters written in Karta are"),
    ("event", "Declaring your own events is"),
    ("action", "Declaring your own actions is"),
    ("type", "Declaring your own types is"),
    ("fn", "Functions are"),
    ("trusted", "Trust labels are"),
    ("deadline", "Deadlines are"),
    ("box", "Boxes are"),
    ("parallel", "`parallel` is"),
    ("compute", "`compute` is"),
    ("decide", "`decide` is"),
    ("while", "`while` is"),
    ("break", "`break` is"),
    ("continue", "`continue` is"),
    ("cleanup", "`cleanup` is"),
    ("release", "Releasing labels with `release` is"),
    ("endorse", "Raising trust with `endorse` is"),
    ("start", "Starting other agents is"),
    ("tell", "Sending events to other agents is"),
    ("end", "Ending an agent with `end` is"),
    ("fail", "Ending an agent with `fail` is"),
    ("close", "Closing goals is"),
    ("later", "`later` is"),
    ("needs", "Approvals are"),
    ("from", "Trust labels, such as `from untrusted`, are"),
    ("as", "`as service` is"),
    ("touch", "Rules on what an action touches are"),
    ("export", "`export` is"),
    ("suppress", "`suppress` is"),
    ("asker", "Rules about who asked, with `asker`, are"),
    ("forget", "`forget` is"),
    ("stream", "Streams are"),
];

pub fn unsupported(word: &str) -> Option<String> {
    UNSUPPORTED
        .iter()
        .find(|(w, _)| *w == word)
        .map(|(_, what)| format!("{what} not supported yet"))
}

/// Words that begin a declaration or a statement, so nothing may be named after them.
pub fn reserved(word: &str) -> bool {
    const WORDS: &[&str] = &[
        "use", "keep", "model", "agent", "data", "allow", "forbid", "case", "on", "work", "do",
        "let", "var", "if", "else", "match", "for", "return", "wait", "cancel", "handled",
        "report", "think", "role", "starts", "receives", "count", "now", "file", "true", "false",
        "and", "or", "not", "in", "is", "Context", "Some", "None", "all",
    ];
    WORDS.contains(&word)
        || UNSUPPORTED
            .iter()
            .any(|(w, _)| *w == word && word != "from")
}

pub const TOP_WORDS: &[&str] = &[
    "use", "keep", "model", "agent", "data", "forbid", "allow", "event", "action", "judge", "goal",
    "part", "import", "adapter", "type", "fn", "whenever", "every", "budget", "trusted",
];
pub(super) const AGENT_WORDS: &[&str] = &[
    "starts", "receives", "role", "data", "allow", "forbid", "case", "on", "work", "judge", "goal",
    "budget", "whenever", "every", "parts", "deadline", "end", "fn", "let", "trusted",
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

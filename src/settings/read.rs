//! Reads the tree of `config.yaml` into settings. Every mistake is found, not only the first.

use std::time::Duration;

use super::words::{scaled, time, whole};
use super::yaml::{Kind, Name, Node, tree};
use super::{AfterFailure, Common, Keep, Limits, Mention, Settings};
use crate::diag::{Diag, Span};
use crate::secret;

const COMMON: [&str; 5] = [
    "model",
    "history",
    "chat_context",
    "failure_message",
    "limits",
];
const TOP: [&str; 13] = [
    "model",
    "history",
    "chat_context",
    "failure_message",
    "limits",
    "time_zone",
    "port",
    "prices",
    "certificates",
    "agents",
    "people",
    "groups",
    "values",
];
const LIMITS: [&str; 8] = [
    "turn_time",
    "turn_steps",
    "send_timeout",
    "send_retry_for",
    "ai_timeout",
    "ai_tries",
    "ai_max_tokens",
    "ai_cost_per_day",
];
const DAY: i64 = 24 * 3_600_000;
const YEARS: i64 = 100 * 366 * DAY;

pub fn read(text: &str) -> Result<Settings, Vec<Diag>> {
    let root = tree(text).map_err(|e| vec![e])?;
    let mut r = Reader {
        errors: Vec::new(),
        mentions: Vec::new(),
    };
    r.keys(&root);
    let mut settings = if r.errors.is_empty() {
        r.settings(&root)
    } else {
        Settings::default()
    };
    if r.errors.is_empty() {
        settings.mentions = r.mentions;
        return Ok(settings);
    }
    r.errors.sort_by_key(|e| e.span.start);
    Err(r.errors)
}

pub(super) struct Reader {
    errors: Vec<Diag>,
    pub(super) mentions: Vec<(Mention, Span)>,
}

impl Reader {
    pub(super) fn wrong<T>(
        &mut self,
        span: Span,
        message: impl Into<String>,
        hint: &str,
    ) -> Option<T> {
        self.errors.push(Diag::new(span, message).hint(hint));
        None
    }

    /// A key has no place here, whatever it stands under.
    pub(super) fn keys(&mut self, node: &Node) {
        match &node.kind {
            Kind::Nothing => {}
            Kind::Scalar(text, _) => {
                if text.split_whitespace().any(secret::looks_like_key) {
                    self.wrong::<()>(
                        node.span,
                        "This looks like a key, and keys never stand in this file",
                        "Put it in an environment variable. Replace this key: it has been in a file",
                    );
                }
            }
            Kind::List(items) => items.iter().for_each(|n| self.keys(n)),
            Kind::Map(all) => all.iter().for_each(|(_, n)| self.keys(n)),
        }
    }

    pub(super) fn map<'a>(&mut self, node: &'a Node, example: &str) -> &'a [(Name, Node)] {
        match &node.kind {
            Kind::Map(all) => all,
            Kind::Nothing => &[],
            _ => {
                let hint = format!("Write for example {example}");
                self.wrong::<()>(node.span, "Names with values belong here", &hint);
                &[]
            }
        }
    }

    pub(super) fn unknown(&mut self, name: &Name, known: &[&str]) {
        let hint = format!("The names here are {}", known.join(", "));
        let message = format!("There is no setting `{}` here", name.text);
        self.wrong::<()>(name.span, message, &hint);
    }

    fn settings(&mut self, root: &Node) -> Settings {
        let mut s = Settings::default();
        let all = self.map(root, "`model: openai/gpt-6-luna`");
        // What holds for all comes first, because each agent starts from it.
        for (name, node) in all {
            match &*name.text {
                "time_zone" => s.time_zone = self.zone(node).unwrap_or_default(),
                "port" => {
                    let port = self.number(node, 0, 65535, "`port: 8420`");
                    s.port = port.and_then(|n| u16::try_from(n).ok()).unwrap_or(0);
                }
                "certificates" => {
                    let file = self.text(node, "`certificates: company.pem`");
                    s.certificates = file.map(|f| (f.into(), node.span));
                }
                "prices" => s.prices = self.prices(node),
                "people" => s.people = self.people(node),
                "groups" => s.groups = self.groups(node),
                "agents" | "values" => {}
                n if COMMON.contains(&n) => self.common(name, node, &mut s.common),
                _ => self.unknown(name, &TOP),
            }
        }
        for (name, node) in all {
            match &*name.text {
                "agents" => {
                    for (agent, node) in self.map(node, "`Shop:` and below it `model: ...`") {
                        let mention = Mention::Agent(agent.text.clone());
                        self.mentions.push((mention, agent.span));
                        let mut common = s.common.clone();
                        for (name, node) in self.map(node, "`chat_context: 20`") {
                            if COMMON.contains(&&*name.text) {
                                self.common(name, node, &mut common);
                            } else {
                                self.unknown(name, &COMMON);
                            }
                        }
                        s.agents.insert(agent.text.clone(), common);
                    }
                }
                "values" => {
                    for (name, node) in self.map(node, "`owner: Sam`") {
                        self.identifier(name);
                        if let Some(v) = self.value(node, &s.people) {
                            s.values.insert(name.text.clone(), v);
                        }
                    }
                }
                _ => {}
            }
        }
        s
    }

    fn common(&mut self, name: &Name, node: &Node, c: &mut Common) {
        match &*name.text {
            "model" => c.model = self.model(node),
            "history" => {
                c.history = match self.text(node, "`history: 90d` or `history: forever`") {
                    Some("forever") => Some(Keep::Forever),
                    Some(t) => self.time(node, t, 1000, YEARS, "forever").map(Keep::For),
                    None => None,
                }
            }
            "chat_context" => {
                if let Some(n) = self.number(node, 1, 10_000, "`chat_context: 50`") {
                    c.chat_context = usize::try_from(n).unwrap_or(50);
                }
            }
            "failure_message" => {
                let example =
                    "`failure_message: off` or `failure_message: Sorry, that did not work.`";
                c.failure_message = match &node.kind {
                    Kind::Scalar(text, true) if text == "off" => AfterFailure::Nothing,
                    Kind::Scalar(text, true) if text == "on" => AfterFailure::Told,
                    _ => match self.text(node, example).map(str::trim) {
                        Some("") => {
                            let hint = format!("Write for example {example}");
                            self.wrong::<()>(node.span, "This message has no words", &hint);
                            AfterFailure::Told
                        }
                        Some(words) => AfterFailure::Words(words.into()),
                        None => AfterFailure::Told,
                    },
                }
            }
            _ => {
                for (name, node) in self.map(node, "`ai_tries: 4`") {
                    self.limit(name, node, &mut c.limits);
                }
            }
        }
    }

    fn limit(&mut self, name: &Name, node: &Node, l: &mut Limits) {
        let Some(text) = self.text(node, &format!("`{}: VALUE`", name.text)) else {
            return;
        };
        let none = text == "none";
        match &*name.text {
            "turn_time" => {
                l.turn_time = (!none)
                    .then(|| self.time(node, text, 1, DAY, "none"))
                    .flatten()
                    .and_then(|ms| u64::try_from(ms).ok())
                    .map(Duration::from_millis);
            }
            "turn_steps" => {
                l.turn_steps = (!none)
                    .then(|| self.number(node, 1000, i64::MAX, "`turn_steps: 2000000` or `none`"))
                    .flatten()
                    .and_then(|n| u64::try_from(n).ok());
            }
            "send_timeout" => {
                if let Some(ms) = self.time(node, text, 100, 3_600_000, "") {
                    l.send_timeout = Some(ms);
                }
            }
            "send_retry_for" => {
                let ms = if none {
                    Some(0)
                } else {
                    self.time(node, text, 0, 30 * DAY, "none")
                };
                l.send_retry_for = ms.unwrap_or(0);
            }
            "ai_timeout" => l.ai_timeout = self.time(node, text, 1000, DAY, ""),
            "ai_tries" => {
                if let Some(n) = self.number(node, 1, 100, "`ai_tries: 4`") {
                    l.ai_tries = u32::try_from(n).unwrap_or(4);
                }
            }
            "ai_max_tokens" => {
                l.ai_max_tokens = self.number(node, 1, 1_000_000, "`ai_max_tokens: 4000`");
            }
            "ai_cost_per_day" => {
                self.mentions.push((Mention::Cost, name.span));
                l.ai_cost_per_day = if none {
                    None
                } else {
                    let cost = scaled(text, 9);
                    if cost.is_none() {
                        self.wrong::<()>(
                            node.span,
                            "This must be an amount of money, without a currency",
                            "Write `ai_cost_per_day: 5.00`, in the same currency as `prices`",
                        );
                    }
                    cost
                };
            }
            _ => self.unknown(name, &LIMITS),
        }
    }

    pub(super) fn text<'a>(&mut self, node: &'a Node, example: &str) -> Option<&'a str> {
        match &node.kind {
            Kind::Scalar(text, _) => Some(text),
            _ => self.wrong(
                node.span,
                "One value belongs here",
                &format!("Write for example {example}"),
            ),
        }
    }

    pub(super) fn time(
        &mut self,
        node: &Node,
        text: &str,
        min: i64,
        max: i64,
        word: &str,
    ) -> Option<i64> {
        let other = if word.is_empty() {
            String::new()
        } else {
            format!(", or `{word}`")
        };
        match time(text) {
            Some(ms) if (min..=max).contains(&ms) => Some(ms),
            Some(ms) => {
                let side = if ms < min { "short" } else { "long" };
                self.wrong(
                    node.span,
                    format!("This time is too {side}"),
                    "Times look like `10s`, `30m`, `24h` or `7d`",
                )
            }
            None => self.wrong(
                node.span,
                "This must be a length of time",
                &format!(
                    "Write a number and a unit, such as `500ms`, `10s`, `30m`, `24h` or `7d`{other}"
                ),
            ),
        }
    }

    pub(super) fn number(&mut self, node: &Node, min: i64, max: i64, example: &str) -> Option<i64> {
        let hint = format!("Write for example {example}");
        let text = self.text(node, example)?;
        match whole(text) {
            Some(n) if (min..=max).contains(&n) => Some(n),
            Some(_) if max == i64::MAX => {
                self.wrong(node.span, format!("This must be at least {min}"), &hint)
            }
            Some(_) => self.wrong(
                node.span,
                format!("This must be from {min} to {max}"),
                &hint,
            ),
            None => self.wrong(node.span, "This must be a whole number", &hint),
        }
    }

    fn zone(&mut self, node: &Node) -> Option<String> {
        let text = self.text(node, "`time_zone: Europe/Berlin`")?;
        if crate::zone::find(text).is_some() {
            return Some(text.into());
        }
        self.wrong(
            node.span,
            "There is no time zone with this name",
            "Write it like `Europe/Berlin` or `UTC`",
        )
    }

    pub(super) fn identifier(&mut self, name: &Name) {
        let mut chars = name.text.chars();
        let good = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !good {
            self.wrong::<()>(
                name.span,
                "The program cannot use this name",
                "Use letters, digits and `_`, and begin with a letter",
            );
        }
    }
}

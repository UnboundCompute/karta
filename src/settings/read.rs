//! Reads the tree of `config.yaml` into settings. Every mistake is found, not only the first.

use std::collections::BTreeMap;
use std::time::Duration;

use super::words::{scaled, time, whole};
use super::yaml::{Kind, Name, Node, tree};
use super::{Common, Keep, Limits, Mention, Price, Settings, UseModel, model_def, type_of};
use crate::diag::{Diag, Span};
use crate::program::Provider;
use crate::value::Value;
use crate::{model, secret};

const COMMON: [&str; 4] = ["model", "history", "chat_context", "limits"];
const TOP: [&str; 11] = [
    "model",
    "history",
    "chat_context",
    "limits",
    "time_zone",
    "port",
    "prices",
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

struct Reader {
    errors: Vec<Diag>,
    mentions: Vec<(Mention, Span)>,
}

impl Reader {
    fn wrong<T>(&mut self, span: Span, message: impl Into<String>, hint: &str) -> Option<T> {
        self.errors.push(Diag::new(span, message).hint(hint));
        None
    }

    /// A key has no place here, whatever it stands under.
    fn keys(&mut self, node: &Node) {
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

    fn map<'a>(&mut self, node: &'a Node, example: &str) -> &'a [(Name, Node)] {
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

    fn unknown(&mut self, name: &Name, known: &[&str]) {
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
                    l.send_timeout = ms;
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

    fn text<'a>(&mut self, node: &'a Node, example: &str) -> Option<&'a str> {
        match &node.kind {
            Kind::Scalar(text, _) => Some(text),
            _ => self.wrong(
                node.span,
                "One value belongs here",
                &format!("Write for example {example}"),
            ),
        }
    }

    fn time(&mut self, node: &Node, text: &str, min: i64, max: i64, word: &str) -> Option<i64> {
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

    fn number(&mut self, node: &Node, min: i64, max: i64, example: &str) -> Option<i64> {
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
        let good = |c: char| c.is_ascii_alphanumeric() || "/_+-".contains(c);
        if text == "UTC" || (text.contains('/') && text.chars().all(good)) {
            return Some(text.into());
        }
        self.wrong(
            node.span,
            "This is not the name of a time zone",
            "Write it like `Europe/Berlin` or `UTC`",
        )
    }

    fn identifier(&mut self, name: &Name) {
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

    fn model(&mut self, node: &Node) -> Option<UseModel> {
        let hint = "Write `openai/gpt-6-luna`, `claude/claude-opus-5-6`, or the name of a model in the program. For another service write `address`, `name` and, if it needs one, `key` below `model`";
        let fits = |name: &str| {
            (1..=200).contains(&name.len()) && name.chars().all(|c| c.is_ascii_graphic())
        };
        if let Kind::Map(all) = &node.kind {
            return self.other_service(node, all, fits);
        }
        let text = self.text(node, "`model: openai/gpt-6-luna`")?;
        let Some((provider, name)) = text.split_once('/') else {
            let good = text.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            return if good && !text.is_empty() {
                let mention = Mention::Model(text.into());
                self.mentions.push((mention, node.span));
                Some(UseModel::Declared(text.into()))
            } else {
                self.wrong(node.span, "This is not a model", hint)
            };
        };
        let (provider, key) = match provider {
            "claude" => (Provider::Claude, model::CLAUDE_KEY),
            "openai" => (Provider::OpenAi, model::OPENAI_KEY),
            _ => {
                return self.wrong(
                    node.span,
                    format!("This version does not know the provider `{provider}`"),
                    hint,
                );
            }
        };
        if !fits(name) {
            return self.wrong(node.span, "This cannot be the name of a model", hint);
        }
        Some(UseModel::Own(model_def(provider, name, Some(key.into()))))
    }

    fn other_service(
        &mut self,
        node: &Node,
        all: &[(Name, Node)],
        fits: impl Fn(&str) -> bool,
    ) -> Option<UseModel> {
        let (mut url, mut called, mut key) = (None, None, None);
        for (name, node) in all {
            let text = self.text(node, "`address: https://host/v1`")?;
            match &*name.text {
                "address" => {
                    let text = text.trim_end_matches('/');
                    if let Err((message, hint)) = model::address(text) {
                        return self.wrong(node.span, message, hint);
                    }
                    url = Some(text.to_string());
                }
                "name" if fits(text) => called = Some(text),
                "name" => {
                    return self.wrong(
                        node.span,
                        "This cannot be the name of a model",
                        "Write the name that the service uses",
                    );
                }
                "key" if secret::is_variable(text) => key = Some(text.to_string()),
                "key" => {
                    return self.wrong(
                        node.span,
                        "`key` must be the name of an environment variable, not the key itself",
                        "Write a name in capitals, such as `key: MY_KEY`",
                    );
                }
                _ => {
                    self.unknown(name, &["address", "name", "key"]);
                    return None;
                }
            }
        }
        let (Some(url), Some(called)) = (url, called) else {
            return self.wrong(
                node.span,
                "`address` and `name` are both needed here",
                "Write `address: https://host/v1` and `name: MODEL`",
            );
        };
        let provider = Provider::OpenAiCompatible(url);
        Some(UseModel::Own(model_def(provider, called, key)))
    }

    fn prices(&mut self, node: &Node) -> BTreeMap<String, Price> {
        let example = "`gpt-6-luna:` and below it `input: 0.10` and `output: 0.50`";
        let mut out = BTreeMap::new();
        for (model, node) in self.map(node, example) {
            let mut price = Price::default();
            let mut seen = 0;
            for (name, node) in self.map(node, "`input: 0.10`") {
                let place = match &*name.text {
                    "input" => &mut price.input,
                    "output" => &mut price.output,
                    _ => {
                        self.unknown(name, &["input", "output"]);
                        continue;
                    }
                };
                seen += 1;
                let Some(text) = self.text(node, "`input: 0.10`") else {
                    continue;
                };
                match scaled(text, 6).filter(|p| *p <= 1_000_000_000_000) {
                    Some(p) => *place = p,
                    None => {
                        self.wrong::<()>(
                            node.span,
                            "This must be the price of a million tokens, without a currency",
                            "Write for example `input: 0.10`",
                        );
                    }
                }
            }
            if seen < 2 {
                let hint = format!("Write {example}");
                self.wrong::<()>(model.span, "A price needs `input` and `output`", &hint);
            }
            out.insert(model.text.clone(), price);
        }
        out
    }

    fn people(&mut self, node: &Node) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
        if let Kind::List(items) = &node.kind {
            let names = items.iter().filter_map(|n| self.text(n, "`- Sam`"));
            return names.map(|n| (n.to_string(), BTreeMap::new())).collect();
        }
        let mut out: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
        let mut taken = BTreeMap::new();
        for (person, node) in self.map(node, "`Sam:` and below it `telegram: 12345`") {
            let mut ids = BTreeMap::new();
            for (service, node) in self.map(node, "`telegram: 12345`") {
                let all = self.texts(node, "`telegram: 12345`");
                for id in &all {
                    let key = (service.text.clone(), id.clone());
                    if let Some(other) = taken.insert(key, person.text.clone()) {
                        let message = format!("{other} has this ID already");
                        self.wrong::<()>(node.span, message, "One ID belongs to one person");
                    }
                }
                ids.insert(service.text.clone(), all);
            }
            out.insert(person.text.clone(), ids);
        }
        out
    }

    fn texts(&mut self, node: &Node, example: &str) -> Vec<String> {
        match &node.kind {
            Kind::List(items) => {
                let all = items.iter().filter_map(|n| self.text(n, example));
                all.map(str::to_string).collect()
            }
            _ => self
                .text(node, example)
                .map(str::to_string)
                .into_iter()
                .collect(),
        }
    }

    fn groups(&mut self, node: &Node) -> BTreeMap<String, Vec<String>> {
        let mut out = BTreeMap::new();
        for (group, node) in self.map(node, "`Staff: [Ann, Bo]`") {
            self.identifier(group);
            let people = match node.kind {
                Kind::Nothing => Vec::new(),
                _ => self.texts(node, "`Staff: [Ann, Bo]`"),
            };
            out.insert(group.text.clone(), people);
        }
        out
    }

    /// A text that names one of `people` is that person, so that it can be written to.
    fn value(
        &mut self,
        node: &Node,
        people: &BTreeMap<String, BTreeMap<String, Vec<String>>>,
    ) -> Option<Value> {
        match &node.kind {
            Kind::Nothing => self.wrong(
                node.span,
                "This name has no value",
                "Write one after the colon",
            ),
            Kind::Scalar(text, _) if people.contains_key(text) => Some(Value::Person(text.clone())),
            Kind::Scalar(text, true) => Some(match &**text {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => whole(text).map_or_else(|| Value::Text(text.clone()), Value::Int),
            }),
            Kind::Scalar(text, false) => Some(Value::Text(text.clone())),
            Kind::List(items) => {
                let all: Vec<Value> = items.iter().filter_map(|n| self.value(n, people)).collect();
                let first = all.first().map(type_of);
                if let Some(at) = all.iter().position(|v| Some(type_of(v)) != first) {
                    let span = items.get(at).map_or(node.span, |n| n.span);
                    return self.wrong(
                        span,
                        "All parts of a list must be of one kind",
                        "Put a number or a word like `true` in quotes to make it a text",
                    );
                }
                Some(Value::List(all))
            }
            Kind::Map(all) => {
                let mut fields = Vec::new();
                for (name, node) in all {
                    self.identifier(name);
                    fields.push((name.text.clone(), self.value(node, people)?));
                }
                Some(Value::Record(fields))
            }
        }
    }
}

//! The larger parts of `config.yaml`: models, prices, people, groups and the writer's values.

use std::collections::BTreeMap;

use super::read::Reader;
use super::words::{scaled, whole};
use super::yaml::{Kind, Name, Node};
use super::{Mention, Price, UseModel, model_def, type_of};
use crate::program::Provider;
use crate::value::Value;
use crate::{model, secret};

impl Reader {
    pub(super) fn model(&mut self, node: &Node) -> Option<UseModel> {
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

    pub(super) fn prices(&mut self, node: &Node) -> BTreeMap<String, Price> {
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

    pub(super) fn people(
        &mut self,
        node: &Node,
    ) -> BTreeMap<String, BTreeMap<String, Vec<String>>> {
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

    pub(super) fn groups(&mut self, node: &Node) -> BTreeMap<String, Vec<String>> {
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
    pub(super) fn value(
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

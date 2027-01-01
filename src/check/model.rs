//! Model declarations: the provider, its address and its settings.

use std::collections::BTreeSet;

use super::Checker;
use crate::ast::*;
use crate::program::*;
use crate::{model, secret};

impl Checker<'_> {
    /// Errors here never repeat a value: it may be a key in the wrong place.
    pub(super) fn model(&mut self, m: &ModelDecl) -> Option<ModelDef> {
        let before = self.errors.len();
        let provider = m.provider.text.as_str();
        // A service with a fixed address has a fixed variable for its key too.
        let fixed = match provider {
            "claude" => Some((Provider::Claude, model::CLAUDE_KEY, "claude-opus-5-6")),
            "openai" => Some((Provider::OpenAi, model::OPENAI_KEY, "gpt-6-luna")),
            "openai_compatible" => None,
            _ => {
                self.wrong_hint(
                    m.provider.span,
                    "This version does not know this provider of models",
                    "Use `claude(\"model\")`, `openai(\"model\")` or `openai_compatible(\"address\", \"model\")`",
                );
                return None;
            }
        };
        let mut plain = Vec::new();
        let mut key = fixed.as_ref().map(|f| f.1.to_string());
        let mut max_tokens = if fixed.is_some() { 16_000 } else { 4096 };
        let mut timeout = 5 * 60_000;
        let mut seen = BTreeSet::new();
        for s in &m.settings {
            let Some(name) = &s.name else {
                plain.push(s);
                continue;
            };
            if !seen.insert(&name.text) {
                self.wrong(name.span, "This setting is written twice");
                continue;
            }
            match (name.text.as_str(), &s.value) {
                ("max_tokens", Literal::Number(n)) => {
                    max_tokens = *n;
                    if !(1..=1_000_000).contains(n) {
                        self.wrong(s.span, "`max_tokens` must be from 1 to 1000000");
                    }
                }
                ("max_tokens", _) => {
                    self.wrong_hint(
                        s.span,
                        "`max_tokens` must be a whole number",
                        "Write `max_tokens: 4000`, for example",
                    );
                }
                ("timeout", Literal::Time(ms)) => {
                    timeout = *ms;
                    if !(1000..=3_600_000).contains(ms) {
                        self.wrong(s.span, "`timeout` must be from 1 second to 1 hour");
                    }
                }
                ("timeout", _) => {
                    self.wrong_hint(
                        s.span,
                        "`timeout` must be a length of time",
                        "Write `timeout: 2.minutes`, for example",
                    );
                }
                ("key", _) if fixed.is_some() => {
                    let variable = fixed.as_ref().map_or("", |f| f.1);
                    self.wrong_hint(
                        name.span,
                        format!("`{provider}` takes no `key`"),
                        format!("It always uses the key in the environment variable {variable}"),
                    );
                }
                ("key", Literal::Text(v)) if secret::is_variable(v) => key = Some(v.clone()),
                ("key", _) => {
                    self.wrong_hint(
                        s.span,
                        "`key` must be the name of an environment variable, not the key itself",
                        "Write a name in capitals, such as `key: \"MY_KEY\"`. If a real key was written here, replace it: it has been in a file",
                    );
                }
                _ => {
                    self.wrong_hint(
                        name.span,
                        "A model has no setting with this name",
                        if fixed.is_some() {
                            "The settings are `max_tokens` and `timeout`"
                        } else {
                            "The settings are `key`, `max_tokens` and `timeout`"
                        },
                    );
                }
            }
        }
        let (wanted, hint) = if let Some((_, _, example)) = &fixed {
            (1, format!("Write `{provider}(\"{example}\")`, for example"))
        } else {
            (
                2,
                "Write `openai_compatible(\"https://host/v1\", \"model\")`, for example".into(),
            )
        };
        if plain.len() != wanted {
            let message = if fixed.is_some() {
                format!("`{provider}` takes one text: the name of a model")
            } else {
                "`openai_compatible` takes two texts: an address and the name of a model".into()
            };
            self.wrong_hint(m.provider.span, message, hint);
            return None;
        }
        let mut texts = Vec::new();
        for s in &plain {
            match &s.value {
                Literal::Text(t) => texts.push((t.as_str(), s.span)),
                Literal::Mixed => {
                    self.wrong_hint(
                        s.span,
                        "This must be a plain text, with no value in it",
                        "Write it out in full. Write {{ to get a brace in the text",
                    );
                }
                _ => {
                    self.wrong_hint(s.span, "This must be a text", hint.clone());
                }
            }
        }
        let provider = match (fixed, texts.first()) {
            (Some((provider, ..)), _) => provider,
            (None, Some((url, span))) => {
                let url = url.trim_end_matches('/');
                if let Err((message, hint)) = model::address(url) {
                    self.wrong_hint(*span, message, hint);
                }
                Provider::OpenAiCompatible(url.into())
            }
            (None, None) => return None,
        };
        let (name, span) = *texts.last()?;
        let fits = (1..=200).contains(&name.len()) && name.chars().all(|c| c.is_ascii_graphic());
        if !fits || secret::looks_like_key(name) {
            self.wrong_hint(span, "This cannot be the name of a model", hint);
        }
        (self.errors.len() == before).then(|| ModelDef {
            name: m.name.text.clone(),
            provider,
            model: name.into(),
            key,
            max_tokens,
            timeout,
        })
    }
}

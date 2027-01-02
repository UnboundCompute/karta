//! Everything a writer can set in `config.yaml`, and what holds without it.
//!
//! Settings are no part of the compiled program: changing the file changes no hash, so open
//! work goes on with the code it started with and with the new settings.

mod parts;
mod people;
mod read;
mod words;
mod yaml;

pub use read::read;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::diag::{Diag, Source, Span};
use crate::program::{HIDDEN, ModelDef, Program, Provider};
use crate::trust::Trust;
use crate::value::{Type, Value};

/// The name of the file, next to the program.
pub const FILE: &str = "config.yaml";
const MAX_BYTES: u64 = 1_000_000;

const SECOND: i64 = 1000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;

/// Times are in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Limits {
    /// How long one turn may run, and how many steps it may take. `None` is no limit.
    pub turn_time: Option<Duration>,
    pub turn_steps: Option<u64>,
    /// How long one attempt of `send` may take. `None` leaves what the program says.
    pub send_timeout: Option<i64>,
    /// For how long an action whose result was lost is sent again.
    pub send_retry_for: i64,
    /// `None` leaves what the model in the program says.
    pub ai_timeout: Option<i64>,
    pub ai_max_tokens: Option<i64>,
    /// How often one AI call is made before it has failed.
    pub ai_tries: u32,
    /// In billionths of the unit in which the prices are. `None` is no limit.
    pub ai_cost_per_day: Option<i64>,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            turn_time: None,
            turn_steps: None,
            send_timeout: None,
            // Services forget the key of a send after a day.
            send_retry_for: 24 * HOUR - 10 * MINUTE,
            ai_timeout: None,
            ai_max_tokens: None,
            ai_tries: 4,
            ai_cost_per_day: None,
        }
    }
}

/// Which model runs an agent.
#[derive(Clone, Debug, PartialEq)]
pub enum UseModel {
    /// One that the program declares.
    Declared(String),
    Own(ModelDef),
}

impl UseModel {
    pub fn name(&self) -> &str {
        match self {
            UseModel::Declared(name) => name,
            UseModel::Own(def) => &def.name,
        }
    }
}

/// What can be set for the whole program and for one agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Common {
    pub model: Option<UseModel>,
    /// How long history is kept. `None` leaves it to the program, and then there is no limit.
    pub history: Option<Keep>,
    /// How many of the last messages of a chat the AI gets.
    pub chat_context: usize,
    pub failure_message: AfterFailure,
    pub limits: Limits,
}

/// What people hear who had a message from a case that was taken back.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AfterFailure {
    /// The AI finds the words, or Karta has some for an agent without one.
    #[default]
    Told,
    Words(String),
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Keep {
    Forever,
    For(i64),
}

impl Default for Common {
    fn default() -> Common {
        Common {
            model: None,
            history: None,
            chat_context: 50,
            failure_message: AfterFailure::Told,
            limits: Limits::default(),
        }
    }
}

/// Millionths of the writer's unit of money for a million tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Price {
    pub input: i64,
    pub output: i64,
}

impl Price {
    /// In billionths of the unit, rounded up so that no call looks free.
    pub fn cost(&self, input: i64, output: i64) -> i64 {
        let sum = i128::from(input) * i128::from(self.input)
            + i128::from(output) * i128::from(self.output);
        i64::try_from((sum + 999) / 1000).unwrap_or(i64::MAX)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub common: Common,
    /// Only agents that have something of their own.
    pub agents: BTreeMap<String, Common>,
    pub time_zone: String,
    pub port: u16,
    /// Connections to the chat page at the same time, and how long each may take.
    pub web_connections: usize,
    pub web_timeout: Duration,
    /// By the name of the model at its provider, or by its name in the program.
    pub prices: BTreeMap<String, Price>,
    /// Each person's IDs, by service.
    pub people: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    pub groups: BTreeMap<String, Vec<String>>,
    pub values: BTreeMap<String, Value>,
    /// Where files that the program names are looked for.
    pub folder: PathBuf,
    /// Files that came with the program in a built file, used when the folder has none.
    pub files: Arc<BTreeMap<String, Vec<u8>>>,
    /// A file with authorities to trust next to the usual ones, and what is in it.
    pub certificates: Option<(String, Span)>,
    pub trust: Trust,
    /// The file itself and where it names things of the program, for errors.
    text: String,
    mentions: Vec<(Mention, Span)>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            common: Common::default(),
            agents: BTreeMap::new(),
            time_zone: "UTC".into(),
            port: 8420,
            web_connections: 64,
            web_timeout: Duration::from_secs(5),
            prices: BTreeMap::new(),
            people: BTreeMap::new(),
            groups: BTreeMap::new(),
            values: BTreeMap::new(),
            folder: PathBuf::from("."),
            files: Arc::default(),
            certificates: None,
            trust: Trust::default(),
            text: String::new(),
            mentions: Vec::new(),
        }
    }
}

impl Settings {
    /// Reads the file in this folder, if there is one. The error is ready to be shown.
    pub fn load(folder: &Path) -> Result<Settings, String> {
        Self::load_or(folder, None, Arc::default())
    }

    /// The same, with the text that holds if the folder has no such file, and the files that
    /// hold where the folder has none.
    pub fn load_or(
        folder: &Path,
        inside: Option<&str>,
        files: Arc<BTreeMap<String, Vec<u8>>>,
    ) -> Result<Settings, String> {
        let path = folder.join(FILE);
        let shown = path.display().to_string();
        let Some(text) = text_of(&path)?.or_else(|| inside.map(String::from)) else {
            return Ok(Settings {
                folder: folder.into(),
                files,
                ..Settings::default()
            });
        };
        let source = Source { name: shown, text };
        let mut settings = read(&source.text).map_err(|errors| source.render_all(&errors))?;
        settings.folder = folder.into();
        settings.files = files;
        if let Some((name, span)) = &settings.certificates {
            settings.trust = settings.trusted(name).map_err(|why| {
                let hint = "Name a PEM file next to config.yaml, or with its whole path. It holds the certificate of the authority, and begins with `-----BEGIN CERTIFICATE-----`";
                let wrong = Diag::new(*span, format!("Cannot use the certificates in `{name}`: {why}"));
                source.render_all(&[wrong.hint(hint)])
            })?;
        }
        settings.text = source.text;
        Ok(settings)
    }

    fn trusted(&self, name: &str) -> Result<Trust, String> {
        let bytes = match std::fs::read(self.folder.join(name)) {
            Ok(bytes) => bytes,
            Err(e) => self.files.get(name).cloned().ok_or(e.to_string())?,
        };
        Trust::read(&bytes)
    }

    /// The file as it is written. Empty if there is none.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What holds for an agent, by the name of its kind.
    pub fn of(&self, kind: &str) -> &Common {
        self.agents.get(kind).unwrap_or(&self.common)
    }

    pub fn limits(&self, kind: &str) -> &Limits {
        &self.of(kind).limits
    }

    /// The price of a model, if the writer gave one.
    pub fn cost(&self, model: &ModelDef, input: i64, output: i64) -> Option<i64> {
        Some(self.price(model)?.cost(input, output))
    }

    fn price(&self, model: &ModelDef) -> Option<&Price> {
        let prices = &self.prices;
        prices.get(&model.model).or_else(|| prices.get(&model.name))
    }

    /// A model that counts towards a limit of money, but has no price.
    fn unpriced(&self, program: &Program) -> Option<ModelDef> {
        let common = self.common.limits.ai_cost_per_day;
        let agents = program
            .agents
            .iter()
            .filter(|a| common.or(self.limits(&a.name).ai_cost_per_day).is_some());
        agents
            .filter_map(|a| self.model_of(program, &a.name))
            .find(|m| self.price(m).is_none())
    }

    pub fn type_of(&self, name: &str) -> Option<Type> {
        self.values.get(name).map(type_of)
    }
}

fn text_of(path: &Path) -> Result<Option<String>, String> {
    let shown = path.display();
    let info = match std::fs::metadata(path) {
        Ok(info) => info,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Cannot read {shown}: {e}")),
    };
    if info.len() > MAX_BYTES {
        return Err(format!("{shown} is larger than 1 MB"));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {shown}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{shown} is not plain UTF-8 text"))?;
    Ok(Some(text))
}

/// The type of a value that came from the file.
pub fn type_of(v: &Value) -> Type {
    match v {
        Value::Bool(_) => Type::Bool,
        Value::Int(_) => Type::Int,
        Value::Person(_) => Type::Person,
        Value::List(items) => Type::List(Box::new(items.first().map_or(Type::Any, type_of))),
        Value::Record(fields) => Type::Record(
            String::new(),
            fields
                .iter()
                .map(|(n, v)| (n.clone(), type_of(v)))
                .collect(),
        ),
        _ => Type::Text,
    }
}

/// A model written as `provider/name`.
pub(crate) fn model_def(provider: Provider, name: &str, key: Option<String>) -> ModelDef {
    let shown = match &provider {
        Provider::Claude => "claude",
        Provider::OpenAi => "openai",
        Provider::OpenAiCompatible(_) => "openai_compatible",
    };
    ModelDef {
        // A slash cannot stand in a name of the program, so the two never clash.
        name: format!("{shown}/{name}"),
        max_tokens: if matches!(provider, Provider::OpenAiCompatible(_)) {
            4096
        } else {
            16_000
        },
        provider,
        model: name.into(),
        key,
        timeout: 5 * MINUTE,
    }
}

/// Something the file names that only the program can have.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Mention {
    Agent(String),
    Model(String),
    /// A limit of money, which needs the price of every model that is used.
    Cost,
}

impl Settings {
    /// Finds names of agents and models that the program does not have.
    pub fn check(&self, program: &Program) -> Result<(), String> {
        let mut errors = Vec::new();
        for (mention, span) in &self.mentions {
            let error = match mention {
                Mention::Agent(name) if program.agent(name).is_none() => {
                    let all = program.agents.iter().map(|a| &*a.name);
                    let all: Vec<&str> = all.filter(|a| *a != HIDDEN).collect();
                    Diag::new(*span, format!("The program has no agent `{name}`"))
                        .hint(format!("Its agents are {}", all.join(", ")))
                }
                Mention::Model(name) if !program.models.iter().any(|m| m.name == *name) => {
                    Diag::new(*span, format!("The program has no model `{name}`")).hint(
                        "Write a model as `openai/gpt-6-luna`, or the name of one in the program",
                    )
                }
                Mention::Cost => match self.unpriced(program) {
                    Some(m) => Diag::new(
                        *span,
                        format!("This limit needs the price of `{}`", m.model),
                    )
                    .hint(format!(
                        "Add `{}:` below `prices`, with `input` and `output` for a million tokens",
                        m.model
                    )),
                    None => continue,
                },
                _ => continue,
            };
            errors.push(error);
        }
        if errors.is_empty() {
            return Ok(());
        }
        let source = Source {
            name: self.folder.join(FILE).display().to_string(),
            text: self.text.clone(),
        };
        Err(source.render_all(&errors))
    }

    /// The model that runs an agent now, with the limits that hold for it.
    pub fn model_of(&self, program: &Program, kind: &str) -> Option<ModelDef> {
        let common = self.of(kind);
        let declared = |name: &str| program.models.iter().find(|m| m.name == name).cloned();
        let mut def = match &common.model {
            Some(UseModel::Own(def)) => def.clone(),
            Some(UseModel::Declared(name)) => declared(name)?,
            None => declared(program.agent(kind)?.model.as_ref()?)?,
        };
        let limits = &common.limits;
        def.max_tokens = limits.ai_max_tokens.unwrap_or(def.max_tokens);
        def.timeout = limits.ai_timeout.unwrap_or(def.timeout);
        Some(def)
    }
}

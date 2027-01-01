//! The AI models a program can use, each behind the `Model` trait.
//!
//! Replies are read with care: only an answer that the service itself calls finished counts
//! as one. A refusal and an answer that was cut off are results of their own, and everything
//! this code does not know is `Invalid`.

use crate::adapters::{Model, ModelRequest, ModelResult, Thought, Usage};
use crate::http::Http;
use crate::program::{ModelDef, Program, Provider};
use crate::secret::{Secret, looks_like_key};
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::time::Duration;
use ureq::http::{HeaderValue, Uri};

pub const CLAUDE_KEY: &str = "ANTHROPIC_API_KEY";
pub const OPENAI_KEY: &str = "OPENAI_API_KEY";
const CLAUDE: &str = "https://api.anthropic.com";
const OPENAI: &str = "https://api.openai.com/v1";
const CLAUDE_VERSION: &str = "2026-10-21";

/// Checks the address of a service. Gives what is wrong with it and a hint, neither of which
/// repeats the address: it may hold a password.
pub fn address(url: &str) -> Result<Uri, (&'static str, &'static str)> {
    const EXAMPLE: &str = "Write it like `https://host/v1`";
    let wrong = ("This is not the address of a service", EXAMPLE);
    if !url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\') {
        return Err(wrong);
    }
    let uri: Uri = url.parse().map_err(|_| wrong)?;
    let (Some(scheme), Some(host)) = (uri.scheme_str(), uri.host()) else {
        return Err(wrong);
    };
    if host.is_empty() {
        return Err(wrong);
    }
    // The reader drops what follows a `#`, so the text itself is searched.
    if url.contains(['@', '?', '#']) || url.split('/').any(looks_like_key) {
        return Err((
            "The address must not hold a user name, a password, a key or a query",
            "Put the key in an environment variable, and its name in `key:`",
        ));
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    let local = host.eq_ignore_ascii_case("localhost")
        || bare
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    match scheme {
        "https" => Ok(uri),
        "http" if local => Ok(uri),
        "http" => Err((
            "An address with `http://` is only allowed on this machine",
            "Use `https://`, so that nobody on the way can read the messages",
        )),
        _ => Err(wrong),
    }
}

impl ModelDef {
    /// Who gets the messages.
    pub fn host(&self) -> String {
        let url = match &self.provider {
            Provider::Claude => CLAUDE,
            Provider::OpenAi => OPENAI,
            Provider::OpenAiCompatible(url) => url,
        };
        let host = address(url).ok();
        host.and_then(|u| Some(u.authority()?.to_string()))
            .unwrap_or_default()
    }
}

/// The models that the agents of a program use.
pub struct Providers(HashMap<String, Box<dyn Model>>);

impl Providers {
    /// Takes the keys from `env`. A missing one is an error here, before anything starts.
    pub fn new(program: &Program, env: impl Fn(&str) -> Option<OsString>) -> Result<Self, String> {
        let mut models: HashMap<String, Box<dyn Model>> = HashMap::new();
        for def in used(program) {
            let key = match &def.key {
                None => None,
                Some(variable) => {
                    let text = env(variable).filter(|v| !v.is_empty()).ok_or_else(|| {
                        format!(
                            "The model `{}` needs a key, but {variable} is not set.\nPut the key in the environment variable {variable} and run this again.",
                            def.name
                        )
                    })?;
                    let key = text.into_string().ok().and_then(Secret::new);
                    Some(key.ok_or_else(|| {
                        format!("{variable} does not hold a key: it has a space, a line break or another character that no key has.")
                    })?)
                }
            };
            let model: Box<dyn Model> = match (&def.provider, key) {
                (Provider::Claude, Some(key)) => Box::new(Claude::new(def, key)),
                (Provider::OpenAi, Some(key)) => Box::new(OpenAi::new(def, key)),
                (Provider::Claude | Provider::OpenAi, None) => {
                    return Err(format!("The model `{}` has no key.", def.name));
                }
                (Provider::OpenAiCompatible(url), key) => {
                    Box::new(OpenAiCompatible::new(def, url, key)?)
                }
            };
            models.insert(def.name.clone(), model);
        }
        Ok(Self(models))
    }
}

/// The models that some agent uses, in the order of the program.
pub fn used(program: &Program) -> impl Iterator<Item = &ModelDef> {
    let by = |name: &String| {
        program
            .agents
            .iter()
            .any(|a| a.model.as_ref() == Some(name))
    };
    program.models.iter().filter(move |m| by(&m.name))
}

impl Model for Providers {
    fn think(&self, request: &ModelRequest) -> Thought {
        match self.0.get(&request.model) {
            Some(model) => model.think(request),
            // Work that began with an older program can still ask for a model that is gone.
            None => ModelResult::Failed(format!(
                "No agent of the program uses the model `{}` any more",
                request.model
            ))
            .into(),
        }
    }
}

/// What every service needs to know about a model.
struct Common {
    http: Http,
    key: Option<Secret>,
    model: String,
    max_tokens: i64,
}

impl Common {
    fn new(def: &ModelDef, url: Uri, headers: Headers, key: Option<Secret>) -> Common {
        let within = Duration::from_millis(def.timeout.unsigned_abs());
        Common {
            http: Http::new(url, headers, within),
            key,
            model: def.model.clone(),
            max_tokens: def.max_tokens,
        }
    }

    fn ask(&self, body: &Json, read: fn(&Json) -> Thought) -> Thought {
        let mut thought = match self.http.ask(body) {
            Ok(body) => match serde_json::from_slice(&body) {
                Ok(reply) => read(&reply),
                Err(_) => ModelResult::Invalid.into(),
            },
            Err(why) => ModelResult::Failed(why).into(),
        };
        if let (ModelResult::Answer(text), Some(key)) = (&mut thought.result, &self.key) {
            // The answer is saved and shown, so not even a server that is broken or means
            // harm may put the key in it.
            *text = key.hide_in(text);
        }
        thought
    }
}

type Headers = Vec<(&'static str, HeaderValue)>;

/// The instructions and the question. Services refuse an empty question, so empty parts are
/// left out, and a role that stands alone is the question.
fn split(request: &ModelRequest) -> (Option<&str>, String) {
    let parts: Vec<&str> = request
        .parts
        .iter()
        .map(String::as_str)
        .filter(|p| !p.trim().is_empty())
        .collect();
    let role = Some(request.role.as_str()).filter(|r| !r.trim().is_empty());
    match (role, parts.is_empty()) {
        (Some(role), true) => (None, role.into()),
        _ => (role, parts.join("\n\n")),
    }
}

fn empty() -> Thought {
    ModelResult::Failed("The `Context` was empty, so there was nothing to ask".into()).into()
}

fn finished(text: &str) -> ModelResult {
    if text.trim().is_empty() {
        ModelResult::Invalid
    } else {
        ModelResult::Answer(text.into())
    }
}

/// A count of tokens. The limit keeps a sum over many calls far from the end of the numbers.
fn tokens(v: &Json) -> Option<i64> {
    v.as_i64().filter(|n| (0..=1_000_000_000).contains(n))
}

/// Claude, over the Messages API.
pub struct Claude(Common);

impl Claude {
    pub fn new(def: &ModelDef, key: Secret) -> Claude {
        Self::at(def, key, CLAUDE).expect("a fixed address")
    }

    /// The same service at another address, for a gateway or a test. The key goes there, so
    /// no program, flag or variable leads to this.
    pub fn at(def: &ModelDef, key: Secret, url: &str) -> Result<Claude, String> {
        let url = endpoint(url, "v1/messages")?;
        let headers = vec![
            (
                "anthropic-version",
                HeaderValue::from_static(CLAUDE_VERSION),
            ),
            ("x-api-key", key.header("")),
        ];
        Ok(Claude(Common::new(def, url, headers, Some(key))))
    }
}

fn endpoint(url: &str, path: &str) -> Result<Uri, String> {
    let url = format!("{}/{path}", url.trim_end_matches('/'));
    address(&url).map_err(|(why, _)| why.into())
}

impl Model for Claude {
    fn think(&self, request: &ModelRequest) -> Thought {
        let (role, question) = split(request);
        if question.trim().is_empty() {
            return empty();
        }
        // Nothing else is set. Newer models refuse sampling settings, and older ones refuse
        // the settings for thinking that newer ones take.
        let mut body = json!({
            "model": self.0.model,
            "max_tokens": self.0.max_tokens,
            "messages": [{ "role": "user", "content": question }],
        });
        if let Some(role) = role {
            body["system"] = role.into();
        }
        self.0.ask(&body, read_claude)
    }
}

fn read_claude(reply: &Json) -> Thought {
    let used = &reply["usage"];
    // Cached input is counted apart from the rest.
    let cached = |name: &str| tokens(&used[name]).unwrap_or(0);
    let usage = tokens(&used["input_tokens"])
        .zip(tokens(&used["output_tokens"]))
        .map(|(input, output)| Usage {
            input: input
                + cached("cache_creation_input_tokens")
                + cached("cache_read_input_tokens"),
            output,
        });
    let result = match reply["stop_reason"].as_str() {
        Some("end_turn" | "stop_sequence") => {
            // Thinking may come before the text, and there may be several texts.
            let blocks = reply["content"].as_array().map_or(&[][..], Vec::as_slice);
            let texts = blocks.iter().filter(|b| b["type"] == "text");
            finished(&texts.filter_map(|b| b["text"].as_str()).collect::<String>())
        }
        Some("max_tokens" | "model_context_window_exceeded") => ModelResult::Cut,
        Some("refusal") => ModelResult::Refused,
        _ => ModelResult::Invalid,
    };
    Thought { result, usage }
}

/// OpenAI itself, over Chat Completions.
pub struct OpenAi(Common);

impl OpenAi {
    pub fn new(def: &ModelDef, key: Secret) -> OpenAi {
        Self::at(def, key, OPENAI).expect("a fixed address")
    }

    /// The same service at another address, for a test. Nothing in a program leads to this.
    pub fn at(def: &ModelDef, key: Secret, url: &str) -> Result<OpenAi, String> {
        openai(def, url, Some(key)).map(OpenAi)
    }
}

impl Model for OpenAi {
    fn think(&self, request: &ModelRequest) -> Thought {
        let Some(messages) = messages(request, "developer") else {
            return empty();
        };
        // Its newer models refuse `max_tokens`. This limit counts their reasoning too.
        self.0.ask(
            &json!({
                "model": self.0.model,
                "max_completion_tokens": self.0.max_tokens,
                "messages": messages,
                "stream": false,
                "store": false,
            }),
            read_openai,
        )
    }
}

fn openai(def: &ModelDef, url: &str, key: Option<Secret>) -> Result<Common, String> {
    let url = endpoint(url, "chat/completions")?;
    let bearer = key.iter().map(|k| ("authorization", k.header("Bearer ")));
    let headers = bearer.collect();
    Ok(Common::new(def, url, headers, key))
}

/// The role goes first, under the name the service has for instructions. `None` if there is
/// nothing to ask.
fn messages(request: &ModelRequest, instructions: &str) -> Option<Vec<Json>> {
    let (role, question) = split(request);
    if question.trim().is_empty() {
        return None;
    }
    let role = role.map(|r| json!({ "role": instructions, "content": r }));
    let question = json!({ "role": "user", "content": question });
    Some(role.into_iter().chain([question]).collect())
}

/// Any other service with the chat completions of OpenAI, such as a server on this machine.
pub struct OpenAiCompatible(Common);

impl OpenAiCompatible {
    pub fn new(def: &ModelDef, url: &str, key: Option<Secret>) -> Result<Self, String> {
        openai(def, url, key).map(Self)
    }
}

impl Model for OpenAiCompatible {
    fn think(&self, request: &ModelRequest) -> Thought {
        let Some(messages) = messages(request, "system") else {
            return empty();
        };
        let body = json!({
            "model": self.0.model,
            "max_tokens": self.0.max_tokens,
            "messages": messages,
            "stream": false,
        });
        self.0.ask(&body, read_openai)
    }
}

fn read_openai(reply: &Json) -> Thought {
    let used = &reply["usage"];
    let usage = tokens(&used["prompt_tokens"])
        .zip(tokens(&used["completion_tokens"]))
        .map(|(input, output)| Usage { input, output });
    let choice = &reply["choices"][0];
    let message = &choice["message"];
    let refused = message["refusal"].as_str().is_some_and(|r| !r.is_empty());
    let result = match choice["finish_reason"].as_str() {
        Some("content_filter") => ModelResult::Refused,
        _ if refused => ModelResult::Refused,
        Some("length") => ModelResult::Cut,
        Some("stop") => finished(message["content"].as_str().unwrap_or("")),
        _ => ModelResult::Invalid,
    };
    Thought { result, usage }
}

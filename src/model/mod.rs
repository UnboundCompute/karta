//! The AI models a program can use, each behind the `Model` trait.
//!
//! Replies are read with care: only an answer that the service itself calls finished counts
//! as one. A refusal and an answer that was cut off are results of their own, and everything
//! this code does not know is `Invalid`.

mod claude;
mod openai;
mod stream;

pub use claude::Claude;
pub use openai::{OpenAi, OpenAiCompatible};

use crate::adapters::{Live, Model, ModelRequest, ModelResult, Part, Thought};
use crate::http::Http;
use crate::program::{ModelDef, Program, Provider};
use crate::secret::{Secret, looks_like_key};
use crate::settings::Settings;
use crate::store::json;
use serde_json::Value as Json;
use std::collections::HashMap;
use std::ffi::OsString;
use std::time::Duration;
use stream::Join;
use ureq::http::{HeaderValue, Uri};

pub const CLAUDE_KEY: &str = "ANTHROPIC_API_KEY";
pub const OPENAI_KEY: &str = "OPENAI_API_KEY";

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
            Provider::Claude => claude::ADDRESS,
            Provider::OpenAi => openai::ADDRESS,
            Provider::OpenAiCompatible(url) => url,
        };
        let host = address(url).ok();
        host.and_then(|u| Some(u.authority()?.to_string()))
            .unwrap_or_default()
    }
}

/// The models that the agents of a program use, by the kind of the agent. Two agents may use
/// the same model with different limits.
pub struct Providers(HashMap<String, Box<dyn Model>>);

impl Providers {
    /// Takes the keys from `env`. A missing one is an error here, before anything starts.
    pub fn new(
        program: &Program,
        settings: &Settings,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, String> {
        let mut models: HashMap<String, Box<dyn Model>> = HashMap::new();
        for agent in &program.agents {
            let Some(def) = settings.model_of(program, &agent.name) else {
                continue;
            };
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
            let trust = &settings.trust;
            let tries = settings.limits(&agent.name).ai_tries;
            let model: Box<dyn Model> = match (&def.provider, key) {
                (Provider::Claude, Some(key)) => {
                    Box::new(Claude::new(&def, key).tries(tries).trusting(trust))
                }
                (Provider::OpenAi, Some(key)) => {
                    Box::new(OpenAi::new(&def, key).tries(tries).trusting(trust))
                }
                (Provider::Claude | Provider::OpenAi, None) => {
                    return Err(format!("The model `{}` has no key.", def.name));
                }
                (Provider::OpenAiCompatible(url), key) => Box::new(
                    OpenAiCompatible::new(&def, url, key)?
                        .tries(tries)
                        .trusting(trust),
                ),
            };
            models.insert(agent.name.clone(), model);
        }
        Ok(Self(models))
    }

    fn of(&self, request: &ModelRequest) -> Result<&dyn Model, String> {
        // Work that began with an older program may belong to a kind of agent that is gone.
        self.0.get(&request.agent).map(|m| &**m).ok_or_else(|| {
            format!(
                "No agent of the program uses the model `{}` any more",
                request.model
            )
        })
    }
}

/// The models that some agent uses, each once, in the order of the agents.
pub fn used(program: &Program, settings: &Settings) -> Vec<ModelDef> {
    let mut all: Vec<ModelDef> = Vec::new();
    for agent in &program.agents {
        if let Some(def) = settings.model_of(program, &agent.name)
            && !all.iter().any(|m| m.name == def.name)
        {
            all.push(def);
        }
    }
    all
}

impl Model for Providers {
    fn think(&self, request: &ModelRequest) -> Thought {
        self.of(request)
            .map_or_else(|why| ModelResult::Failed(why).into(), |m| m.think(request))
    }

    fn think_live(&self, request: &ModelRequest, live: Live) -> Thought {
        self.of(request).map_or_else(
            |why| ModelResult::Failed(why).into(),
            |m| m.think_live(request, live),
        )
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

    /// Asks, and reads the whole reply with `read`. With `live`, the reply comes in pieces,
    /// which `join` puts together into what would have come at once.
    fn ask<J: Join>(
        &self,
        mut body: Json,
        live: Option<Live>,
        read: fn(&Json) -> Thought,
    ) -> Thought {
        let reply = match live {
            None => match self.http.ask(&body) {
                Ok(body) => serde_json::from_slice(&body).map_err(|_| ModelResult::Invalid),
                Err(why) => Err(ModelResult::Failed(why)),
            },
            Some(live) => {
                body["stream"] = true.into();
                J::ask(&mut body);
                let reply = self.http.ask_with(&body, &mut |lines| {
                    live(None);
                    stream::read::<J>(lines, &mut |text| {
                        live(Some(&self.clean(text)));
                    })
                });
                reply.map_err(ModelResult::Failed)
            }
        };
        let mut thought = reply.map_or_else(Thought::from, |r| read(&r));
        // The answer is saved and shown, so not even a server that is broken or means harm may
        // put the key in it.
        match &mut thought.result {
            ModelResult::Answer(text) => *text = self.clean(text),
            ModelResult::Calls(calls) => {
                let clean = serde_json::from_str(&self.clean(&json(&*calls)));
                match clean {
                    Ok(c) => *calls = c,
                    Err(_) => thought.result = ModelResult::Invalid,
                }
            }
            _ => {}
        }
        thought
    }

    fn clean(&self, text: &str) -> String {
        self.key
            .as_ref()
            .map_or_else(|| text.into(), |key| key.hide_in(text))
    }
}

type Headers = Vec<(&'static str, HeaderValue)>;

/// The instructions, and the parts of the question. Services refuse an empty question, so
/// empty parts are left out, and a role that stands alone is the question.
fn split(request: &ModelRequest) -> (Option<&str>, Vec<Part>) {
    let mut parts: Vec<Part> = Vec::new();
    for part in &request.parts {
        match (part, parts.last_mut()) {
            (Part::Text(t), _) if t.trim().is_empty() => {}
            // Texts that follow each other are one.
            (Part::Text(t), Some(Part::Text(before))) => {
                before.push_str("\n\n");
                before.push_str(t);
            }
            _ => parts.push(part.clone()),
        }
    }
    let role = Some(request.role.as_str()).filter(|r| !r.trim().is_empty());
    match (role, parts.is_empty()) {
        (Some(role), true) => (None, vec![role.into()]),
        _ => (role, parts),
    }
}

/// A file as base64, and as text if it is one.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = three.iter().fold(0u32, |n, b| n << 8 | u32::from(*b)) << (8 * (3 - three.len()));
        for i in 0..4 {
            let letter = LETTERS[(n >> (18 - 6 * i) & 63) as usize];
            out.push(if i <= three.len() {
                char::from(letter)
            } else {
                '='
            });
        }
    }
    out
}

/// What the AI is told when its answer had the wrong form.
fn complaint(why: &str) -> String {
    format!("That answer cannot be used. {why}. Answer again, in the form that was asked for.")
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

fn endpoint(url: &str, path: &str) -> Result<Uri, String> {
    let url = format!("{}/{path}", url.trim_end_matches('/'));
    address(&url).map_err(|(why, _)| why.into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_is_padded() {
        for (from, to) in [("", ""), ("M", "TQ=="), ("Ma", "TWE="), ("Man", "TWFu")] {
            assert_eq!(super::base64(from.as_bytes()), to);
        }
    }
}

//! OpenAI over Chat Completions, and the services that speak the same language.

use serde_json::{Value as Json, json};

use super::stream::{Join, Piece};
use super::{Common, base64, complaint, empty, endpoint, finished, split, tokens};
use crate::adapters::{
    Attached, Call, Calls, Live, Model, ModelRequest, ModelResult, Part, Round, Thought, Usage,
};
use crate::program::ModelDef;
use crate::secret::Secret;
use crate::trust::Trust;

pub(super) const ADDRESS: &str = "https://api.openai.com/v1";
const SERVICE: &str = "openai";

/// OpenAI itself.
pub struct OpenAi(Common);

impl OpenAi {
    pub fn new(def: &ModelDef, key: Secret) -> OpenAi {
        Self::at(def, key, ADDRESS).expect("a fixed address")
    }

    /// The same service at another address, for a test. Nothing in a program leads to this.
    pub fn at(def: &ModelDef, key: Secret, url: &str) -> Result<OpenAi, String> {
        common(def, url, Some(key)).map(OpenAi)
    }

    #[must_use]
    pub fn tries(mut self, tries: u32) -> Self {
        self.0.http.tries = tries;
        self
    }

    /// Authorities that are trusted next to the usual ones.
    pub fn trusting(mut self, trust: &Trust) -> Self {
        self.0.http.trust(trust);
        self
    }

    fn ask(&self, request: &ModelRequest, live: Option<Live>) -> Thought {
        let Some(mut body) = body(&self.0, request, "developer") else {
            return empty();
        };
        // Its newer models refuse `max_tokens`. This limit counts their reasoning too.
        body["max_completion_tokens"] = self.0.max_tokens.into();
        body["store"] = false.into();
        // These models take tools over this address only without reasoning.
        if !request.tools.is_empty() && self.0.model.starts_with("gpt-6") {
            body["reasoning_effort"] = "none".into();
        }
        self.0.ask::<Joined>(body, live, read)
    }
}

impl Model for OpenAi {
    fn think(&self, request: &ModelRequest) -> Thought {
        self.ask(request, None)
    }

    fn think_live(&self, request: &ModelRequest, live: Live) -> Thought {
        self.ask(request, Some(live))
    }
}

/// Any other service with the chat completions of OpenAI, such as a server on this machine.
pub struct OpenAiCompatible(Common);

impl OpenAiCompatible {
    pub fn new(def: &ModelDef, url: &str, key: Option<Secret>) -> Result<Self, String> {
        common(def, url, key).map(Self)
    }

    #[must_use]
    pub fn tries(mut self, tries: u32) -> Self {
        self.0.http.tries = tries;
        self
    }

    /// Authorities that are trusted next to the usual ones.
    pub fn trusting(mut self, trust: &Trust) -> Self {
        self.0.http.trust(trust);
        self
    }

    fn ask(&self, request: &ModelRequest, live: Option<Live>) -> Thought {
        let Some(mut body) = body(&self.0, request, "system") else {
            return empty();
        };
        body["max_tokens"] = self.0.max_tokens.into();
        self.0.ask::<Joined>(body, live, read)
    }
}

impl Model for OpenAiCompatible {
    fn think(&self, request: &ModelRequest) -> Thought {
        self.ask(request, None)
    }

    fn think_live(&self, request: &ModelRequest, live: Live) -> Thought {
        self.ask(request, Some(live))
    }
}

fn common(def: &ModelDef, url: &str, key: Option<Secret>) -> Result<Common, String> {
    let url = endpoint(url, "chat/completions")?;
    let bearer = key.iter().map(|k| ("authorization", k.header("Bearer ")));
    let headers = bearer.collect();
    Ok(Common::new(def, url, headers, key))
}

/// The role goes first, under the name the service has for instructions. `None` if there is
/// nothing to ask.
fn body(common: &Common, request: &ModelRequest, instructions: &str) -> Option<Json> {
    let (role, parts) = split(request);
    if parts.is_empty() {
        return None;
    }
    let role = role.map(|r| json!({ "role": instructions, "content": r }));
    let question = json!({ "role": "user", "content": content(&parts) });
    let mut messages: Vec<Json> = role.into_iter().chain([question]).collect();
    request.rounds.iter().for_each(|r| round(r, &mut messages));
    let mut body = json!({
        "model": common.model,
        "messages": messages,
        "stream": false,
    });
    if !request.answer.is_text() {
        body["response_format"] = json!({
            "type": "json_schema",
            "json_schema": {
                "name": "answer",
                "strict": true,
                "schema": request.answer.answer_schema(),
            },
        });
    }
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(|t| {
            json!({ "type": "function", "function": {
                "name": t.name,
                "description": t.what,
                "parameters": t.inputs,
                "strict": !t.loose,
            }})
        });
        body["tools"] = tools.collect();
    }
    Some(body)
}

fn content(parts: &[Part]) -> Json {
    if let [Part::Text(text)] = parts {
        return text.as_str().into();
    }
    let all = parts.iter().map(|p| match p {
        Part::Text(text) => json!({ "type": "text", "text": text }),
        Part::File(file) => attached(file),
    });
    all.collect()
}

fn attached(file: &Attached) -> Json {
    let url = || format!("data:{};base64,{}", file.media, base64(&file.bytes));
    match std::str::from_utf8(&file.bytes) {
        // This address takes no text files, but the text itself is as good.
        Ok(text) if file.media.starts_with("text/") => {
            json!({ "type": "text", "text": format!("The file {}:\n{text}", file.name) })
        }
        _ if file.media.starts_with("image/") => {
            json!({ "type": "image_url", "image_url": { "url": url() } })
        }
        _ => json!({ "type": "file", "file": { "filename": file.name, "file_data": url() } }),
    }
}

fn round(round: &Round, messages: &mut Vec<Json>) {
    match round {
        Round::Calls(c) if c.service == SERVICE => messages.push(c.raw.clone()),
        Round::Calls(c) => {
            let calls = c.calls.iter().map(|c| {
                let arguments = c.input.to_string();
                json!({ "id": c.id, "type": "function",
                        "function": { "name": c.name, "arguments": arguments } })
            });
            messages.push(json!({
                "role": "assistant",
                "content": c.text,
                "tool_calls": calls.collect::<Json>(),
            }));
        }
        Round::Results(all) => messages.extend(all.iter().map(|(id, text, failed)| {
            // There is no mark for a failure here, so it has to be said.
            let text = if *failed {
                format!("The tool failed: {text}")
            } else {
                text.clone()
            };
            json!({ "role": "tool", "tool_call_id": id, "content": text })
        })),
        Round::Wrong { answer, why } => {
            messages.push(json!({ "role": "assistant", "content": answer }));
            messages.push(json!({ "role": "user", "content": complaint(why) }));
        }
    }
}

fn read(reply: &Json) -> Thought {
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
        Some("tool_calls") => calls(message),
        _ => ModelResult::Invalid,
    };
    Thought { result, usage }
}

fn calls(message: &Json) -> ModelResult {
    let list = message["tool_calls"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let calls: Option<Vec<Call>> = list
        .iter()
        .map(|c| {
            let f = &c["function"];
            Some(Call {
                id: c["id"].as_str()?.into(),
                name: f["name"].as_str()?.into(),
                // Inputs that are not JSON reach the tool as nothing, and its check says so.
                input: serde_json::from_str(f["arguments"].as_str()?).unwrap_or(Json::Null),
            })
        })
        .collect();
    let Some(calls) = calls.filter(|c| !c.is_empty()) else {
        return ModelResult::Invalid;
    };
    // Only what the service takes back: some add fields that they then refuse.
    let content = &message["content"];
    ModelResult::Calls(Calls {
        service: SERVICE.into(),
        raw: json!({ "role": "assistant", "content": content, "tool_calls": list }),
        text: content.as_str().unwrap_or("").into(),
        calls,
    })
}

/// Puts the chunks of a stream together into one reply.
#[derive(Default)]
struct Joined {
    content: String,
    refusal: String,
    /// ID, name and arguments.
    calls: Vec<[String; 3]>,
    finish: Json,
    usage: Json,
}

impl Join for Joined {
    fn ask(body: &mut Json) {
        body["stream_options"] = json!({ "include_usage": true });
    }

    fn add(&mut self, chunk: &Json) -> Piece {
        if !chunk["error"].is_null() {
            return Piece::Error;
        }
        if chunk["usage"].is_object() {
            self.usage = chunk["usage"].clone();
        }
        let choice = &chunk["choices"][0];
        if choice["finish_reason"].is_string() {
            self.finish = choice["finish_reason"].clone();
        }
        let delta = &choice["delta"];
        self.refusal += delta["refusal"].as_str().unwrap_or("");
        for c in delta["tool_calls"].as_array().into_iter().flatten() {
            let at = c["index"].as_u64().and_then(|n| usize::try_from(n).ok());
            let at = at.unwrap_or(0);
            if at == self.calls.len() {
                self.calls.push(Default::default());
            }
            let Some(call) = self.calls.get_mut(at) else {
                return Piece::Broken;
            };
            call[0] += c["id"].as_str().unwrap_or("");
            call[1] += c["function"]["name"].as_str().unwrap_or("");
            call[2] += c["function"]["arguments"].as_str().unwrap_or("");
        }
        match delta["content"].as_str() {
            Some(text) if !text.is_empty() => {
                self.content += text;
                Piece::Text(text.into())
            }
            _ => Piece::Nothing,
        }
    }

    fn end(self) -> Option<Json> {
        let calls = self.calls.into_iter().map(|[id, name, arguments]| {
            json!({ "id": id, "type": "function",
                    "function": { "name": name, "arguments": arguments } })
        });
        let message = json!({
            "role": "assistant",
            "content": self.content,
            "refusal": self.refusal,
            "tool_calls": calls.collect::<Json>(),
        });
        (!self.finish.is_null()).then(|| {
            json!({
                "choices": [{ "message": message, "finish_reason": self.finish }],
                "usage": self.usage,
            })
        })
    }
}

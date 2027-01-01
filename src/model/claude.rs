//! Claude, over the Messages API.

use serde_json::{Value as Json, json};
use ureq::http::HeaderValue;

use super::stream::{Join, Piece};
use super::{Common, base64, complaint, empty, endpoint, finished, split, tokens};
use crate::adapters::{
    Attached, Call, Calls, Live, Model, ModelRequest, ModelResult, Part, Round, Thought, Usage,
};
use crate::program::ModelDef;
use crate::secret::Secret;
use crate::trust::Trust;

pub(super) const ADDRESS: &str = "https://api.anthropic.com";
const VERSION: &str = "2026-10-21";
const SERVICE: &str = "claude";

pub struct Claude(Common);

impl Claude {
    pub fn new(def: &ModelDef, key: Secret) -> Claude {
        Self::at(def, key, ADDRESS).expect("a fixed address")
    }

    /// The same service at another address, for a gateway or a test. The key goes there, so
    /// no program, flag or variable leads to this.
    pub fn at(def: &ModelDef, key: Secret, url: &str) -> Result<Claude, String> {
        let url = endpoint(url, "v1/messages")?;
        let headers = vec![
            ("anthropic-version", HeaderValue::from_static(VERSION)),
            ("x-api-key", key.header("")),
        ];
        Ok(Claude(Common::new(def, url, headers, Some(key))))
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
        let (role, parts) = split(request);
        if parts.is_empty() {
            return empty();
        }
        let mut messages = vec![json!({ "role": "user", "content": content(&parts) })];
        request.rounds.iter().for_each(|r| round(r, &mut messages));
        // Nothing else is set. Newer models refuse sampling settings, and older ones refuse
        // the settings for thinking that newer ones take.
        let mut body = json!({
            "model": self.0.model,
            "max_tokens": self.0.max_tokens,
            "messages": messages,
        });
        if let Some(role) = role {
            body["system"] = role.into();
        }
        if !request.answer.is_text() {
            let schema = request.answer.answer_schema();
            body["output_config"] =
                json!({ "format": { "type": "json_schema", "schema": schema } });
        }
        if !request.tools.is_empty() {
            let tools = request.tools.iter().map(|t| {
                json!({ "name": t.name, "description": t.what, "input_schema": t.inputs, "strict": !t.loose })
            });
            body["tools"] = tools.collect();
        }
        self.0.ask::<Joined>(body, live, read)
    }
}

impl Model for Claude {
    fn think(&self, request: &ModelRequest) -> Thought {
        self.ask(request, None)
    }

    fn think_live(&self, request: &ModelRequest, live: Live) -> Thought {
        self.ask(request, Some(live))
    }
}

fn content(parts: &[Part]) -> Json {
    if let [Part::Text(text)] = parts {
        return text.as_str().into();
    }
    let blocks = parts.iter().map(|p| match p {
        Part::Text(text) => json!({ "type": "text", "text": text }),
        Part::File(file) => attached(file),
    });
    blocks.collect()
}

fn attached(file: &Attached) -> Json {
    let source = |data: String| json!({ "type": "base64", "media_type": file.media, "data": data });
    match std::str::from_utf8(&file.bytes) {
        Ok(text) if file.media.starts_with("text/") => json!({
            "type": "document",
            "title": file.name,
            "source": { "type": "text", "media_type": "text/plain", "data": text },
        }),
        _ if file.media.starts_with("image/") => {
            json!({ "type": "image", "source": source(base64(&file.bytes)) })
        }
        _ => {
            json!({ "type": "document", "title": file.name, "source": source(base64(&file.bytes)) })
        }
    }
}

fn round(round: &Round, messages: &mut Vec<Json>) {
    match round {
        Round::Calls(c) if c.service == SERVICE => {
            messages.push(json!({ "role": "assistant", "content": c.raw }));
        }
        Round::Calls(c) => {
            let text = Some(&c.text).filter(|t| !t.trim().is_empty());
            let text = text.map(|t| json!({ "type": "text", "text": t }));
            let calls = c.calls.iter().map(
                |c| json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": c.input }),
            );
            let blocks: Json = text.into_iter().chain(calls).collect();
            messages.push(json!({ "role": "assistant", "content": blocks }));
        }
        Round::Results(all) => {
            let results = all.iter().map(|(id, text, failed)| {
                let mut one = json!({ "type": "tool_result", "tool_use_id": id, "content": text });
                if *failed {
                    one["is_error"] = true.into();
                }
                one
            });
            messages.push(json!({ "role": "user", "content": results.collect::<Json>() }));
        }
        Round::Wrong { answer, why } => {
            if !answer.trim().is_empty() {
                messages.push(json!({ "role": "assistant", "content": answer.trim_end() }));
            }
            messages.push(json!({ "role": "user", "content": complaint(why) }));
        }
    }
}

fn read(reply: &Json) -> Thought {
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
    let blocks = reply["content"].as_array().map_or(&[][..], Vec::as_slice);
    // Thinking may come before the text, and there may be several texts.
    let texts = blocks.iter().filter(|b| b["type"] == "text");
    let text = || texts.filter_map(|b| b["text"].as_str()).collect::<String>();
    let result = match reply["stop_reason"].as_str() {
        // With the last one the text may have the wrong form. Karta looks at it in any case.
        Some("end_turn" | "stop_sequence" | "schema_enforcement_failed") => finished(&text()),
        Some("tool_use") => calls(&reply["content"], blocks, text()),
        Some("max_tokens" | "model_context_window_exceeded") => ModelResult::Cut,
        Some("refusal") => ModelResult::Refused,
        _ => ModelResult::Invalid,
    };
    Thought { result, usage }
}

fn calls(raw: &Json, blocks: &[Json], text: String) -> ModelResult {
    let uses = blocks.iter().filter(|b| b["type"] == "tool_use");
    let calls: Option<Vec<Call>> = uses
        .map(|b| {
            Some(Call {
                id: b["id"].as_str()?.into(),
                name: b["name"].as_str()?.into(),
                input: b["input"].clone(),
            })
        })
        .collect();
    match calls {
        Some(calls) if !calls.is_empty() => ModelResult::Calls(Calls {
            service: SERVICE.into(),
            raw: raw.clone(),
            text,
            calls,
        }),
        _ => ModelResult::Invalid,
    }
}

/// Puts the events of a stream together into one message.
#[derive(Default)]
struct Joined {
    message: Json,
    blocks: Vec<Json>,
    /// The input of a tool comes as pieces of JSON, which only make sense together.
    inputs: Vec<String>,
    done: bool,
}

impl Join for Joined {
    fn ask(_: &mut Json) {}

    fn add(&mut self, event: &Json) -> Piece {
        let at = event["index"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok());
        match event["type"].as_str() {
            Some("message_start") => self.message = event["message"].clone(),
            Some("content_block_start") if at == Some(self.blocks.len()) => {
                self.blocks.push(event["content_block"].clone());
                self.inputs.push(String::new());
            }
            Some("content_block_delta") => {
                let delta = &event["delta"];
                let Some(at) = at.filter(|at| *at < self.blocks.len()) else {
                    return Piece::Broken;
                };
                let block = &mut self.blocks[at];
                let mut grow = |name: &str| {
                    let more = delta[name].as_str().unwrap_or("");
                    let all = block[name].as_str().unwrap_or("").to_string() + more;
                    block[name] = all.into();
                    more.to_string()
                };
                match delta["type"].as_str() {
                    Some("text_delta") => return Piece::Text(grow("text")),
                    Some("thinking_delta") => drop(grow("thinking")),
                    Some("signature_delta") => block["signature"] = delta["signature"].clone(),
                    Some("input_json_delta") => {
                        self.inputs[at] += delta["partial_json"].as_str().unwrap_or("");
                    }
                    _ => {}
                }
            }
            Some("content_block_stop") => {
                let Some(at) = at.filter(|at| *at < self.blocks.len()) else {
                    return Piece::Broken;
                };
                if !self.inputs[at].is_empty() {
                    match serde_json::from_str(&self.inputs[at]) {
                        Ok(input) => self.blocks[at]["input"] = input,
                        Err(_) => return Piece::Broken,
                    }
                }
            }
            Some("message_delta") => {
                self.message["stop_reason"] = event["delta"]["stop_reason"].clone();
                // These counts are totals, not additions.
                if let Some(used) = event["usage"].as_object() {
                    for (name, n) in used {
                        self.message["usage"][name] = n.clone();
                    }
                }
            }
            Some("message_stop") => self.done = true,
            Some("error") => return Piece::Error,
            // Services add new events, which older programs are to pass over.
            _ => {}
        }
        Piece::Nothing
    }

    fn end(mut self) -> Option<Json> {
        self.message["content"] = self.blocks.into();
        self.done.then_some(self.message)
    }
}

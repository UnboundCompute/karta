//! The AI services, against a server on this machine. No real service is ever called, and
//! every key here is made up.

#[path = "../common/mod.rs"]
mod common;
mod errors;
mod replies;
mod requests;
mod safety;
mod shapes;

use karta::adapters::{Model, ModelRequest, ModelResult, Thought};
use karta::model::{Claude, OpenAiCompatible};
use karta::program::ModelDef;
use karta::secret::Secret;
use serde_json::{Value as Json, json};

use common::server::{Reply, Request, Server, say};
use common::{agent, compile};

const KEY: &str = "made-up-key-for-tests-0123456789";

fn key() -> Secret {
    Secret::new(KEY.into()).unwrap()
}

fn def() -> ModelDef {
    ModelDef {
        timeout: 20_000,
        ..compile(&agent("  on Message(m) {}")).models.remove(0)
    }
}

fn request(role: &str, parts: &[&str]) -> ModelRequest {
    ModelRequest {
        id: 1,
        model: "Main".into(),
        agent: "Helper".into(),
        role: role.into(),
        parts: parts.iter().map(|p| (*p).into()).collect(),
        ..ModelRequest::default()
    }
}

fn claude(server: &Server) -> Claude {
    Claude::at(&def(), key(), &server.url()).unwrap()
}

fn openai(server: &Server) -> OpenAiCompatible {
    OpenAiCompatible::new(&def(), &format!("{}/v1", server.url()), Some(key())).unwrap()
}

fn message(stop: &str, content: Json) -> Reply {
    say(
        200,
        json!({
            "id": "msg_1", "type": "message", "role": "assistant", "model": "test-model",
            "content": content, "stop_reason": stop, "stop_sequence": null,
            "usage": {
                "input_tokens": 7, "output_tokens": 3,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 20,
            },
        }),
    )
}

fn hello() -> Reply {
    message("end_turn", json!([{ "type": "text", "text": "Hello" }]))
}

fn answer(text: &str) -> ModelResult {
    ModelResult::Answer(text.into())
}

/// Asks once. Gives the result and what the server saw.
fn ask(make: impl Fn(&Server) -> Box<dyn Model>, replies: Vec<Reply>) -> (Thought, Vec<Request>) {
    let server = Server::start(replies);
    let thought = make(&server).think(&request("Be kind.", &["Hi"]));
    (thought, server.requests())
}
fn ask_claude(replies: Vec<Reply>) -> (Thought, Vec<Request>) {
    ask(|s| Box::new(claude(s)), replies)
}
fn ask_openai(replies: Vec<Reply>) -> (Thought, Vec<Request>) {
    ask(|s| Box::new(openai(s)), replies)
}

/// The reason of a failure, which must never hold the key.
fn why(thought: &Thought) -> &str {
    let ModelResult::Failed(why) = &thought.result else {
        panic!("not a failure: {thought:?}");
    };
    assert!(!why.contains(KEY), "{why}");
    why
}

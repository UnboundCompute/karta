//! What the services are asked.

use karta::adapters::{Model, Usage};
use karta::model::{OpenAi, OpenAiCompatible};
use serde_json::json;

use super::{KEY, answer, ask, ask_openai, claude, def, hello, key, request, why};
use crate::common::server::{Server, chat, say};

#[test]
fn claude_gets_the_role_as_system_and_the_rest_as_the_question() {
    let server = Server::start([hello()]);
    let thought = claude(&server).think(&request("Be kind.", &["One", " ", "Two"]));
    assert_eq!(thought.result, answer("Hello"));
    let usage = Usage {
        input: 27,
        output: 3,
    };
    assert_eq!(thought.usage, Some(usage));
    let seen = server.requests().remove(0);
    assert_eq!(seen.path, "POST /v1/messages HTTP/1.1");
    assert_eq!(seen.header("x-api-key"), Some(KEY));
    assert_eq!(seen.header("anthropic-version"), Some("2026-10-21"));
    assert_eq!(seen.header("content-type"), Some("application/json"));
    assert_eq!(seen.header("authorization"), None);
    assert_eq!(
        seen.body,
        json!({
            "model": "test-model",
            "max_tokens": 16000,
            "system": "Be kind.",
            "messages": [{ "role": "user", "content": "One\n\nTwo" }],
        })
    );
}

#[test]
fn openai_gets_a_system_and_a_user_message() {
    let (thought, seen) = ask_openai(vec![chat("Hello")]);
    assert_eq!(thought.result, answer("Hello"));
    let usage = Usage {
        input: 12,
        output: 5,
    };
    assert_eq!(thought.usage, Some(usage));
    assert_eq!(seen[0].path, "POST /v1/chat/completions HTTP/1.1");
    assert_eq!(
        seen[0].header("authorization"),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(
        seen[0].body,
        json!({
            "model": "test-model",
            "max_tokens": 16000,
            "stream": false,
            "messages": [
                { "role": "system", "content": "Be kind." },
                { "role": "user", "content": "Hi" },
            ],
        })
    );
}

#[test]
fn openai_itself_gets_the_names_its_newer_models_want() {
    let at = |s: &Server| OpenAi::at(&def(), key(), &format!("{}/v1", s.url())).unwrap();
    let (thought, seen) = ask(|s| Box::new(at(s)), vec![chat("Hello")]);
    assert_eq!(thought.result, answer("Hello"));
    assert!(thought.usage.is_some());
    assert_eq!(seen[0].path, "POST /v1/chat/completions HTTP/1.1");
    let bearer = format!("Bearer {KEY}");
    assert_eq!(seen[0].header("authorization"), Some(bearer.as_str()));
    assert_eq!(
        seen[0].body,
        json!({
            "model": "test-model",
            "max_completion_tokens": 16000,
            "stream": false,
            "store": false,
            "messages": [
                { "role": "developer", "content": "Be kind." },
                { "role": "user", "content": "Hi" },
            ],
        })
    );
    // Trying again does not help when the money is used up.
    for code in [
        "credit_balance_exhausted",
        "organization_spend_limit_exceeded",
        "project_spend_limit_exceeded",
        "api_key_spend_limit_exceeded",
        "organization_usage_limit_exceeded",
    ] {
        let spent = json!({ "error": { "type": "insufficient_quota", "code": code } });
        let (thought, seen) = ask(|s| Box::new(at(s)), vec![say(429, spent), chat("no")]);
        assert!(why(&thought).contains(code));
        assert_eq!(seen.len(), 1);
    }
}

#[test]
fn no_key_means_no_key_header() {
    let server = Server::start([chat("Hello")]);
    let model = OpenAiCompatible::new(&def(), &server.url(), None).unwrap();
    assert_eq!(model.think(&request("", &["Hi"])).result, answer("Hello"));
    let seen = server.requests().remove(0);
    assert_eq!(seen.header("authorization"), None);
    assert_eq!(seen.body["messages"].as_array().unwrap().len(), 1);
}

#[test]
fn an_empty_question_is_not_sent() {
    let server = Server::start([hello()]);
    let model = claude(&server);
    assert!(why(&model.think(&request(" ", &["", "\n"]))).contains("empty"));
    assert_eq!(server.count(), 0);
    // A role that stands alone is the question.
    assert_eq!(model.think(&request("Say hi", &[])).result, answer("Hello"));
    let body = server.requests().remove(0).body;
    assert_eq!(body["messages"][0]["content"], "Say hi");
    assert!(body.get("system").is_none());
}

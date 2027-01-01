//! Tools, answers of a certain form, files and streams, in the words of each service.

use std::sync::Arc;

use karta::adapters::{Attached, Call, Calls, Model, Part, Round, ToolInfo};
use karta::ai::Shape;

use super::*;

fn tool() -> ToolInfo {
    ToolInfo {
        name: "look".into(),
        what: "Looks".into(),
        inputs: json!({ "type": "object" }),
        loose: false,
    }
}

fn png() -> Part {
    Part::File(Arc::new(Attached {
        name: "a.png".into(),
        media: "image/png".into(),
        bytes: vec![1, 2, 3],
    }))
}

fn round(service: &str, raw: Json) -> [Round; 2] {
    let calls = Calls {
        service: service.into(),
        raw,
        text: String::new(),
        calls: vec![Call {
            id: "t1".into(),
            name: "look".into(),
            input: json!({ "n": 1 }),
        }],
    };
    [
        Round::Calls(calls),
        Round::Results(vec![("t1".into(), "no".into(), true)]),
    ]
}

/// The events of a stream, as they come over the wire.
fn stream(events: &[Json]) -> Reply {
    let lines = events.iter().map(|e| format!("data: {e}\n\n"));
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n";
    Reply::Raw((head.to_string() + &lines.collect::<String>()).into_bytes())
}

fn live(model: &dyn Model) -> (Thought, String) {
    let mut text = String::new();
    let thought = model.think_live(&request("", &["Hi"]), &mut |more| match more {
        Some(more) => text.push_str(more),
        None => text.clear(),
    });
    (thought, text)
}

#[test]
fn claude_gets_tools_forms_and_files() {
    let raw = json!([{ "type": "tool_use", "id": "t1", "name": "look", "input": { "n": 1 } }]);
    let server = Server::start([message("tool_use", raw.clone())]);
    let mut asked = request("", &["Hi"]);
    asked.parts.push(png());
    asked.answer = Shape::Int;
    asked.tools = vec![tool()];
    asked.rounds = round("claude", raw.clone()).into();
    let thought = claude(&server).think(&asked);
    let ModelResult::Calls(got) = thought.result else {
        panic!("{thought:?}")
    };
    assert_eq!((&got.raw, got.calls[0].name.as_str()), (&raw, "look"));
    let body = server.requests().remove(0).body;
    assert_eq!(
        body["messages"],
        json!([
            { "role": "user", "content": [
                { "type": "text", "text": "Hi" },
                { "type": "image", "source":
                    { "type": "base64", "media_type": "image/png", "data": "AQID" } },
            ]},
            { "role": "assistant", "content": raw },
            { "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "t1", "content": "no", "is_error": true },
            ]},
        ])
    );
    assert_eq!(body["tools"][0]["name"], "look");
    assert_eq!(body["tools"][0]["description"], "Looks");
    let format = &body["output_config"]["format"];
    assert_eq!(format["type"], "json_schema");
    assert_eq!(format["schema"], Shape::Int.answer_schema());
}

#[test]
fn openai_gets_tools_forms_and_files() {
    let reply = json!({
        "choices": [{ "index": 0, "finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": null,
            "tool_calls": [{ "id": "t2", "type": "function",
                "function": { "name": "look", "arguments": "{\"n\":2}" } }],
        }}],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1 },
    });
    let server = Server::start([say(200, reply)]);
    let mut asked = request("", &["Hi"]);
    asked.parts.push(png());
    asked.answer = Shape::Int;
    asked.tools = vec![tool()];
    asked.rounds = round("claude", json!([])).into();
    let thought = openai(&server).think(&asked);
    let ModelResult::Calls(got) = thought.result else {
        panic!("{thought:?}")
    };
    assert_eq!(got.calls[0].input, json!({ "n": 2 }));
    let body = server.requests().remove(0).body;
    let all = &body["messages"];
    assert_eq!(
        all[0]["content"][1],
        json!({ "type": "image_url", "image_url": { "url": "data:image/png;base64,AQID" } })
    );
    assert_eq!(all[1]["tool_calls"][0]["function"]["name"], "look");
    assert_eq!(all[2]["role"], "tool");
    assert_eq!(all[2]["tool_call_id"], "t1");
    assert_eq!(body["response_format"]["type"], "json_schema");
}

#[test]
fn a_stream_of_claude_is_put_together() {
    let events = [
        json!({ "type": "message_start", "message": { "role": "assistant", "content": [],
            "stop_reason": null, "usage": { "input_tokens": 9, "output_tokens": 1 } } }),
        json!({ "type": "content_block_start", "index": 0,
            "content_block": { "type": "text", "text": "" } }),
        json!({ "type": "ping" }),
        json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": "Hel" } }),
        json!({ "type": "content_block_delta", "index": 0,
            "delta": { "type": "text_delta", "text": "lo" } }),
        json!({ "type": "content_block_stop", "index": 0 }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" },
            "usage": { "output_tokens": 4 } }),
        json!({ "type": "message_stop" }),
    ];
    let server = Server::start([stream(&events)]);
    let (thought, text) = live(&claude(&server));
    assert_eq!((thought.result, text.as_str()), (answer("Hello"), "Hello"));
    let used = thought.usage.unwrap();
    assert_eq!((used.input, used.output), (9, 4));
    assert_eq!(server.requests()[0].body["stream"], true);
}

#[test]
fn a_stream_without_its_end_is_not_an_answer() {
    let events = [
        json!({ "choices": [{ "index": 0, "delta": { "content": "Hel" },
        "finish_reason": null }] }),
    ];
    let server = Server::start(vec![stream(&events); 8]);
    let (thought, _) = live(&openai(&server).tries(1));
    assert!(!matches!(thought.result, ModelResult::Answer(_)));
}

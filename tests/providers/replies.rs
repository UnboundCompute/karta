//! How replies are read.

use karta::adapters::ModelResult;
use serde_json::{Value as Json, json};

use super::{answer, ask_claude, ask_openai, hello, message, why};
use crate::common::server::{Reply, say};

#[test]
fn claude_replies_are_read_by_their_stop_reason() {
    let text = || json!([{ "type": "text", "text": "Half an" }]);
    for (reply, want) in [
        (
            message(
                "end_turn",
                json!([
                    { "type": "thinking", "thinking": "", "signature": "s" },
                    { "type": "text", "text": "Hel" },
                    { "type": "other", "text": "no" },
                    { "type": "text", "text": "lo" },
                ]),
            ),
            answer("Hello"),
        ),
        (message("stop_sequence", text()), answer("Half an")),
        (message("max_tokens", text()), ModelResult::Cut),
        (
            message("model_context_window_exceeded", text()),
            ModelResult::Cut,
        ),
        (message("refusal", text()), ModelResult::Refused),
        (message("refusal", json!([])), ModelResult::Refused),
        (message("tool_use", text()), ModelResult::Invalid),
        (message("something_new", text()), ModelResult::Invalid),
        (message("end_turn", json!([])), ModelResult::Invalid),
        (message("end_turn", json!("Hello")), ModelResult::Invalid),
        (say(200, json!({ "content": text() })), ModelResult::Invalid),
        (say(200, json!([])), ModelResult::Invalid),
        (
            Reply::Say(200, String::new(), "<html>".into()),
            ModelResult::Invalid,
        ),
    ] {
        let (thought, seen) = ask_claude(vec![reply]);
        assert_eq!(thought.result, want);
        assert_eq!(seen.len(), 1);
    }
}

#[test]
fn openai_replies_are_read_by_their_finish_reason() {
    let choice = |finish: Json, message: Json| {
        say(
            200,
            json!({ "choices": [{ "finish_reason": finish, "message": message }] }),
        )
    };
    let text = || json!({ "content": "Half an" });
    for (reply, want) in [
        (choice(json!("stop"), text()), answer("Half an")),
        (choice(json!("length"), text()), ModelResult::Cut),
        (
            choice(json!("content_filter"), text()),
            ModelResult::Refused,
        ),
        (
            choice(json!("stop"), json!({ "content": null, "refusal": "No" })),
            ModelResult::Refused,
        ),
        (choice(json!("tool_calls"), text()), ModelResult::Invalid),
        (choice(Json::Null, text()), ModelResult::Invalid),
        (
            choice(json!("stop"), json!({ "content": "" })),
            ModelResult::Invalid,
        ),
        (say(200, json!({ "choices": [] })), ModelResult::Invalid),
        (say(200, json!("Hello")), ModelResult::Invalid),
    ] {
        let (thought, _) = ask_openai(vec![reply]);
        assert_eq!(thought.result, want);
        assert_eq!(thought.usage, None);
    }
}

#[test]
fn a_reply_that_is_too_large_or_broken_is_a_failure() {
    let big = Reply::Say(200, String::new(), " ".repeat((4 << 20) + 1));
    let (thought, seen) = ask_claude(vec![big, hello()]);
    assert!(why(&thought).contains("too large"));
    assert_eq!(seen.len(), 1);
    // Without a length it must be stopped while reading.
    let mut endless = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_vec();
    endless.resize((4 << 20) + 1000, b' ');
    let (thought, _) = ask_claude(vec![Reply::Raw(endless), hello()]);
    assert!(why(&thought).contains("too large"));
    let (thought, seen) = ask_claude(vec![Reply::Raw(b"what?\r\n\r\n".to_vec()), hello()]);
    assert!(why(&thought).contains("could not be read"));
    assert_eq!(seen.len(), 1);
}

//! The AI services, against a server on this machine. No real service is ever called, and
//! every key here is made up.

mod common;

use common::server::{Reply, Request, Server, chat, say};
use common::{agent, compile};
use karta::adapters::{Model, ModelRequest, ModelResult, Thought, Usage};
use karta::model::{Claude, OpenAi, OpenAiCompatible, Providers};
use karta::program::ModelDef;
use karta::secret::Secret;
use serde_json::{Value as Json, json};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
        role: role.into(),
        parts: parts.iter().map(|p| (*p).into()).collect(),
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

fn error(status: u16, kind: &str) -> Reply {
    // A careless server sends the key back in its text.
    say(
        status,
        json!({ "type": "error", "error": { "type": kind, "message": format!("bad {KEY}") } }),
    )
}

#[test]
fn errors_that_stay_are_not_tried_again() {
    for (status, kind) in [
        (400, "invalid_request_error"),
        (401, "authentication_error"),
        (402, "billing_error"),
        (403, "permission_error"),
        (404, "not_found_error"),
        (413, "request_too_large"),
    ] {
        let (thought, seen) = ask_claude(vec![error(status, kind), hello()]);
        let why = why(&thought);
        assert!(why.contains(&format!("{status} ({kind})")), "{why}");
        assert_eq!(seen.len(), 1, "{status}");
    }
    // A kind that is not known is not repeated, because it may be anything.
    let (thought, _) = ask_openai(vec![error(400, KEY)]);
    assert_eq!(why(&thought), "The AI service answered with error 400");
    // Waiting does not bring money back.
    let spent = json!({ "error": { "code": "insufficient_quota", "type": "x" } });
    let (thought, seen) = ask_openai(vec![say(429, spent), chat("no")]);
    assert!(why(&thought).contains("insufficient_quota"));
    let spent = json!({ "error": {
        "type": "rate_limit_error", "details": { "error_code": "enforced_spend_limit_reached" },
    } });
    let (thought, more) = ask_claude(vec![say(429, spent), hello()]);
    assert!(why(&thought).contains("enforced_spend_limit_reached"));
    assert_eq!((seen.len(), more.len()), (1, 1));
}

#[test]
fn errors_that_pass_are_tried_again() {
    std::thread::scope(|s| {
        for first in [
            error(429, "rate_limit_error"),
            error(500, "api_error"),
            error(503, "x"),
            error(529, "overloaded_error"),
            Reply::Close,
        ] {
            s.spawn(|| {
                let (thought, seen) = ask_claude(vec![first, hello()]);
                assert_eq!(thought.result, answer("Hello"));
                assert_eq!(seen.len(), 2);
                let gap = seen[1].at - seen[0].at;
                assert!(gap >= Duration::from_millis(500), "{gap:?}");
            });
        }
        s.spawn(|| {
            let (thought, seen) = ask_openai(vec![error(529, "overloaded_error")]);
            assert!(why(&thought).contains("529 (overloaded_error)"));
            assert_eq!(seen.len(), 4);
            // Each wait is longer than the one before.
            let gaps: Vec<_> = seen.windows(2).map(|w| w[1].at - w[0].at).collect();
            assert!(gaps[0] < gaps[1] && gaps[1] < gaps[2], "{gaps:?}");
        });
    });
}

#[test]
fn retry_after_is_honoured_inside_the_time_limit() {
    let busy = |after: &str| Reply::Say(429, format!("retry-after: {after}\r\n"), "{}".into());
    let (thought, seen) = ask_claude(vec![busy("3"), hello()]);
    assert_eq!(thought.result, answer("Hello"));
    assert!(seen[1].at - seen[0].at >= Duration::from_secs(3));
    // Longer than there is time for, so waiting would be for nothing.
    for far in ["3600", "99999999999999999"] {
        let since = Instant::now();
        let (thought, seen) = ask_claude(vec![busy(far), hello()]);
        assert!(why(&thought).contains("429"));
        assert_eq!(seen.len(), 1);
        assert!(since.elapsed() < Duration::from_secs(5));
    }
}

#[test]
fn a_silent_server_runs_into_the_time_limit() {
    // One that never answers, and one that stops in the middle of its reply.
    let half = b"HTTP/1.1 200 OK\r\ncontent-length: 100\r\n\r\n{".to_vec();
    for replies in [vec![Reply::Hang], vec![error(500, "x"), Reply::Hang]] {
        let server = Server::start(replies);
        let def = ModelDef {
            timeout: 1500,
            ..def()
        };
        let since = Instant::now();
        let model = Claude::at(&def, key(), &server.url()).unwrap();
        let thought = model.think(&request("", &["Hi"]));
        assert_eq!(why(&thought), "The AI service took too long");
        let took = since.elapsed();
        assert!(took >= Duration::from_millis(1400) && took < Duration::from_secs(5));
    }
    // A reply that ends too early is a lost connection, not an answer.
    let (thought, seen) = ask_claude(vec![Reply::Raw(half), hello()]);
    assert_eq!(thought.result, answer("Hello"));
    assert_eq!(seen.len(), 2);
}

#[test]
fn a_server_that_is_not_there_is_a_failure() {
    // The port was free a moment ago.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .unwrap()
        .port();
    let url = format!("http://127.0.0.1:{port}");
    let model = Claude::at(&def(), key(), &url).unwrap();
    let thought = model.think(&request("", &["Hi"]));
    assert_eq!(why(&thought), "The AI service could not be reached");
}

#[test]
fn a_redirect_is_not_followed() {
    let other = Server::start([hello()]);
    for status in [301, 302, 303, 307, 308] {
        let to = format!("location: {}/v1/messages\r\n", other.url());
        let (thought, seen) = ask_claude(vec![Reply::Say(status, to, String::new())]);
        assert!(why(&thought).contains("another address"));
        assert_eq!(seen.len(), 1);
    }
    assert_eq!(other.count(), 0);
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

#[test]
fn a_certificate_nobody_trusts_is_refused() {
    let made = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let secret = rustls::pki_types::PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![made.cert.der().clone()], secret.into())
    .unwrap();
    let config = Arc::new(config);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // For each connection, if anything could be read from inside it.
    let seen: Arc<Mutex<Vec<bool>>> = Arc::default();
    let note = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut tls = rustls::ServerConnection::new(config.clone()).unwrap();
            let got = rustls::Stream::new(&mut tls, &mut stream).read(&mut [0; 10]);
            note.lock().unwrap().push(got.is_ok_and(|n| n > 0));
        }
    });
    let model = Claude::at(&def(), key(), &format!("https://localhost:{port}")).unwrap();
    let thought = model.think(&request("", &["Hi"]));
    assert!(why(&thought).contains("certificate"), "{thought:?}");
    common::until("the server noticed", || !seen.lock().unwrap().is_empty());
    assert_eq!(*seen.lock().unwrap(), [false]);
}

#[test]
fn a_key_does_not_show() {
    let secret = key();
    assert_eq!(
        format!("{secret} {secret:?} {secret:#?}"),
        "[hidden] [hidden] [hidden]"
    );
    for bad in ["", "two words", "line\nbreak", "caf\u{e9}"] {
        assert!(Secret::new(bad.into()).is_none());
    }
    // A server that puts it into a good answer does not get it saved either.
    let leak = json!([{ "type": "text", "text": format!("It is {KEY}!") }]);
    let (thought, _) = ask_claude(vec![message("end_turn", leak)]);
    assert_eq!(thought.result, answer("It is [hidden]!"));
    let (thought, _) = ask_openai(vec![chat(KEY)]);
    assert_eq!(thought.result, answer("[hidden]"));
}

#[test]
fn a_key_only_goes_to_a_safe_address() {
    for bad in [
        "http://example.com",
        "https://a:b@example.com",
        "https://example.com/?x=1",
        "file:///x",
        "",
    ] {
        assert!(Claude::at(&def(), key(), bad).is_err(), "{bad}");
        assert!(OpenAiCompatible::new(&def(), bad, None).is_err(), "{bad}");
    }
}

#[test]
fn keys_are_looked_for_before_the_start() {
    let program = compile(
        "use chat { Message, send }
keep history 30.days
model Main = openai_compatible(\"https://example.com/v1\", \"m\", key: \"SOME_KEY\")
model Unused = claude(\"m\")
agent Helper(person: Person) uses model Main {
  starts and receives Message(m) if m.from == person
  allow send(to, _) if to == person
  on Message(m) {}
}",
    );
    // Only for models that are used.
    let given = |value: &'static str| {
        let program = &program;
        Providers::new(program, move |name| {
            assert_eq!(name, "SOME_KEY");
            Some(value.into())
        })
        .err()
    };
    assert_eq!(given(KEY), None);
    assert!(given("").unwrap().contains("SOME_KEY is not set"));
    let odd = given("odd key\n").unwrap();
    assert!(
        odd.contains("SOME_KEY") && !odd.contains("odd key"),
        "{odd}"
    );
    let missing = Providers::new(&program, |_| None).err().unwrap();
    assert!(missing.contains("SOME_KEY is not set"));
    // Work from an older program may ask for a model that is gone.
    let models = Providers::new(&program, |_| Some(KEY.into())).ok().unwrap();
    let mut gone = request("", &["Hi"]);
    gone.model = "Old".into();
    assert!(why(&models.think(&gone)).contains("`Old`"));
}

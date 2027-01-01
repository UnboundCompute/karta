//! Errors, and which of them are tried again.

use std::time::{Duration, Instant};

use karta::adapters::Model;
use karta::model::Claude;
use karta::program::ModelDef;
use serde_json::json;

use super::{KEY, answer, ask_claude, ask_openai, def, hello, key, request, why};
use crate::common::server::{Reply, Server, chat, say};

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

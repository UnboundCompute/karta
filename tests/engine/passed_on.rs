//! What goes on to a service or an AI as it is: a call in a session, and files inside values.

use crate::common::server::{Reply, Server, say};
use crate::common::*;
use karta::adapters::Part;
use serde_json::{Value as Json, json};

fn result(r: Json) -> Reply {
    say(200, json!({ "jsonrpc": "2.0", "id": 1, "result": r }))
}

fn forgotten() -> Reply {
    say(404, json!({}))
}

/// What an older server says until its tools are known.
fn opened(session: &str) -> Vec<Reply> {
    let unknown = json!({ "code": -32601, "message": "Method not found" });
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "protocolVersion": "2025-06-18", "capabilities": { "tools": {} },
        "serverInfo": { "name": "t", "version": "1" },
    }});
    vec![
        say(200, json!({ "jsonrpc": "2.0", "id": 1, "error": unknown })),
        Reply::Say(
            200,
            format!("mcp-session-id: {session}\r\n"),
            hello.to_string(),
        ),
        say(202, json!(null)),
        result(json!({ "tools": [{ "name": "add", "description": "", "inputSchema": {} }] })),
    ]
}

fn texts_after(replies: Vec<Reply>) -> (Vec<String>, Vec<Option<String>>) {
    let s = Server::start(replies);
    let text = agent(
        "  on Message(m) {
    match Calc.add(a: 1) { Done(r) => send(person, r.text)  Failed(why) => send(person, why)  _ => send(person, \"lost\") }
  }",
    ) + &format!("mcp Calc = mcp(\"{}/mcp\")\n", s.url());
    let b = Bench::new("session", &text);
    b.tell("add");
    let all = s.requests();
    let calls = all.iter().filter(|r| r.body["method"] == "tools/call");
    let session = calls.map(|r| r.header("mcp-session-id").map(str::to_string));
    (b.texts(), session.collect())
}

#[test]
fn a_call_in_a_session_that_the_server_forgot_is_sent_again_in_a_new_one() {
    let done = result(json!({ "content": [{ "type": "text", "text": "sum" }] }));
    let mut replies = opened("one");
    replies.push(forgotten());
    replies.extend(opened("two"));
    replies.push(done);
    let (texts, sessions) = texts_after(replies);
    assert_eq!(texts, ["sum"]);
    assert_eq!(sessions, [Some("one".into()), Some("two".into())]);
}

#[test]
fn a_server_that_forgets_every_session_is_asked_twice() {
    let mut replies = opened("one");
    replies.push(forgotten());
    replies.extend(opened("two"));
    replies.push(forgotten());
    let (texts, sessions) = texts_after(replies);
    assert!(texts[0].contains("the session has ended"), "{texts:?}");
    assert_eq!(sessions.len(), 2);
}

#[test]
fn files_inside_lists_records_and_types_reach_the_ai() {
    let b = Bench::new(
        "files-inside",
        &(agent(
            "  on Message(m) {
    let f = File(base64: \"iVBORw0KGgo=\", name: \"a.png\")
    let maybe: List<File?> = [Some(f), None]
    think<Text>(Context(\"list\", maybe))?
    let o = Order.add(phone: \"555123\", photo: f, same: [f])
    think<Text>(Context(o))?
    think<Text>(Context(Box(inside: f, note: \"n\")))?
    Hidden.add(photo: f)
    think<Text>(Context(\"none\", Hidden.all))?
  }",
        ) + "data Order { phone: private Text, photo: File?, same: List<File> }
data Hidden { who: Person?, photo: File  seen by who }
type Box { inside: File, note: Text }
"),
    );
    b.tell("go");
    assert_eq!(b.reports(), [""; 0]);
    let asked = b.model.asked();
    let shown = |n: usize| {
        let parts = asked[n].parts.iter().map(|p| match p {
            Part::Text(t) => t.clone(),
            Part::File(f) => format!("<{}>", f.name),
        });
        parts.collect::<Vec<_>>()
    };
    assert_eq!(shown(0), ["list", "<a.png>"]);
    assert_eq!(
        shown(1),
        [
            "id: 1, phone: [phone 1], photo: a.png, same: a.png",
            "<a.png>"
        ]
    );
    assert_eq!(shown(2), ["inside: a.png, note: n", "<a.png>"]);
    assert_eq!(shown(3), ["none"]);
}

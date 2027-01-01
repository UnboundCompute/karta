//! Events that another service sends.

use aws_lc_rs::hmac;

use super::{Got, KEY, Web, request};
use crate::common::{agent, folder, until};

const PAID: &str =
    "event Paid(id: Id, text: Text) from webhook \"/paid\" signed hmac(\"X-Sign\", secret(\"KARTA_TEST_KEY\")) {
  if body[\"type\"].text != \"paid\" { return }
  return Paid(id: body[\"id\"].id, text: body[\"text\"].text)
}
agent Till(text: Text) {
  starts and receives Paid(p) if p.text == text
  on Paid(p) as note { report(\"paid {p.text}\") }
}
";

/// An event whose signature holds the time.
const TIMED: &str = "event Pinged(id: Id, text: Text) from webhook \"/pinged\"
  signed hmac(\"X-Sign\", secret(\"KARTA_TEST_KEY\"), form: \"t={time},v1={sign}\", within: 5.minutes) {
  return Pinged(id: body[\"id\"].id, text: body[\"text\"].text)
}
";

fn start(name: &str) -> Web {
    let dir = folder(name);
    let chat = agent("  on Message(m) as reply { }");
    let chat = chat.replace("model Main = claude(\"test-model\")", "");
    let text = chat.replace(" uses model Main", "") + PAID + TIMED;
    std::fs::write(dir.join("chat.kr"), text).unwrap();
    Web::start(&dir, &[])
}

fn sign(body: &str) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, KEY.as_bytes());
    let tag = hmac::sign(&key, body.as_bytes());
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn send(web: &Web, sign: &str, body: &str) -> Got {
    let headers = [("Host", "shop.example"), ("X-Sign", sign)];
    request(web.port, "POST /paid", &headers, body).unwrap()
}

const BODY: &str = r#"{"type":"paid","id":7,"text":"tea"}"#;

#[test]
fn a_signed_event_is_taken_once() {
    let web = start("hook-once");
    assert_eq!(send(&web, &sign(BODY), BODY).json()["event"], "saved");
    let again = send(&web, &format!("sha256={}", sign(BODY)), BODY);
    assert_eq!(
        (again.status, &again.json()["event"]),
        (200, &"known already".into())
    );
    until("reported", || web.reports(false) == ["Till(tea): paid tea"]);
}

#[test]
fn a_wrong_signature_or_another_body_is_refused() {
    let web = start("hook-wrong");
    assert_eq!(send(&web, "", BODY).status, 401);
    assert_eq!(send(&web, &sign("other"), BODY).status, 401);
    assert_eq!(send(&web, &sign(BODY), &format!("{BODY} ")).status, 401);
    assert_eq!(web.reports(false), [""; 0]);
}

#[test]
fn what_the_writer_leaves_out_is_ignored() {
    let web = start("hook-other");
    let body = r#"{"type":"refund"}"#;
    assert_eq!(send(&web, &sign(body), body).json()["event"], "ignored");
    // The reason is for the owner, not for the sender.
    let body = r#"{"type":"paid"}"#;
    let got = send(&web, &sign(body), body);
    assert_eq!(got.status, 400);
    assert!(!got.body.contains("\"id\""), "{}", got.body);
    assert!(web.reports(false)[0].starts_with("The webhook /paid failed"));
}

#[test]
fn a_signature_with_a_time_is_taken_only_while_it_is_new() {
    let web = start("hook-time");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let post = |time: u64, signed: u64| {
        let head = format!("t={time},v1={}", sign(&format!("{signed}.{BODY}")));
        let headers = [("Host", "shop.example"), ("X-Sign", &*head)];
        request(web.port, "POST /pinged", &headers, BODY).unwrap()
    };
    assert_eq!(post(now, now).json()["event"], "saved");
    assert_eq!(post(now - 1000, now - 1000).status, 401);
    // A new time with an old signature.
    assert_eq!(post(now, now - 1000).status, 401);
}

//! Where a key may go, and where it must never show.

use karta::settings::Settings;
use std::io::Read;
use std::sync::{Arc, Mutex};

use karta::adapters::Model;
use karta::model::{Claude, OpenAiCompatible, Providers};
use karta::secret::Secret;
use karta::trust::Trust;
use serde_json::json;

use super::{KEY, answer, ask_claude, ask_openai, def, key, message, request, why};
use crate::common;
use crate::common::compile;
use crate::common::server::chat;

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

    // The same one, named in `config.yaml`. It is still for that host only.
    let trust = Trust::read(made.cert.pem().as_bytes()).unwrap();
    for (host, good) in [("localhost", true), ("127.0.0.1", false)] {
        seen.lock().unwrap().clear();
        let url = format!("https://{host}:{port}");
        let model = Claude::at(&def(), key(), &url).unwrap();
        model.tries(1).trusting(&trust).think(&request("", &["Hi"]));
        common::until("the server noticed", || !seen.lock().unwrap().is_empty());
        assert_eq!(*seen.lock().unwrap(), [good], "{host}");
    }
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
        Providers::new(program, &Settings::default(), move |name| {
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
    let missing = Providers::new(&program, &Settings::default(), |_| None)
        .err()
        .unwrap();
    assert!(missing.contains("SOME_KEY is not set"));
    // Work from an older program may ask for a model that is gone.
    let models = Providers::new(&program, &Settings::default(), |_| Some(KEY.into()))
        .ok()
        .unwrap();
    let mut gone = request("", &["Hi"]);
    gone.model = "Old".into();
    gone.agent = "Gone".into();
    assert!(why(&models.think(&gone)).contains("`Old`"));
}

//! Models: their settings, addresses and keys.

use super::{errors, one};
use crate::common::*;

/// A correct program around the given models. Its agent uses `Main`.
fn models(lines: &str) -> String {
    format!(
        "use chat {{ Message, send }}
keep history 30.days
{lines}
agent Helper(person: Person) uses model Main {{
  starts and receives Message(m) if m.from == person
  allow send(to, _) if to == person
  on Message(m) {{}}
}}
"
    )
}

#[test]
fn models_are_read_with_their_settings() {
    use karta::program::Provider;
    let program = compile(&models(
        "model Main = claude(\"claude-opus-5-6\")
model Local = openai_compatible(\"http://localhost:11434/v1/\", \"llama-3.3:70b\",)
model Other = openai_compatible(\"https://host/v1\", \"org/Some-Model-4x7B-Instruct\",
  key: \"MY_KEY_2\", timeout: 90.seconds, max_tokens: 500)
model Gpt = openai(\"gpt-6-luna\", timeout: 60.seconds)",
    ));
    let [main, local, other, gpt] = &program.models[..] else {
        panic!("{:?}", program.models);
    };
    assert_eq!(main.provider, Provider::Claude);
    assert_eq!(main.key.as_deref(), Some("ANTHROPIC_API_KEY"));
    assert_eq!((main.max_tokens, main.timeout), (16_000, 300_000));
    assert_eq!(main.host(), "api.anthropic.com");
    let url = "http://localhost:11434/v1";
    assert_eq!(local.provider, Provider::OpenAiCompatible(url.into()));
    assert_eq!((local.key.as_deref(), local.max_tokens), (None, 4096));
    assert_eq!(local.host(), "localhost:11434");
    assert_eq!(other.model, "org/Some-Model-4x7B-Instruct");
    assert_eq!(other.key.as_deref(), Some("MY_KEY_2"));
    assert_eq!((other.max_tokens, other.timeout), (500, 90_000));
    assert_eq!(gpt.provider, Provider::OpenAi);
    assert_eq!(gpt.key.as_deref(), Some("OPENAI_API_KEY"));
    assert_eq!((gpt.max_tokens, gpt.timeout), (16_000, 60_000));
    assert_eq!(gpt.host(), "api.openai.com");
}

#[test]
fn wrong_models_are_refused() {
    let main = "model Main = claude(\"m\")\n";
    one(
        &models(""),
        "4:41",
        "The program has no model called `Main`",
    );
    assert!(errors(&models("")).contains("hint: Add a line at the top: `model Main = claude("));
    let other = models("model Man = claude(\"m\")");
    one(&other, "4:41", "The program has no model called `Main`");
    assert!(errors(&other).contains("hint: It has `Man`"));
    assert!(errors(&models(&main.repeat(2))).contains("error: "));
    assert!(errors(&models(&format!("{main}model Helper = claude(\"m\")"))).contains("error: "));
    for (settings, text) in [
        ("other(\"m\")", "This version does not know this provider"),
        ("claude()", "`claude` takes one text"),
        ("claude(\"a\", \"b\")", "`claude` takes one text"),
        ("claude(5)", "This must be a text"),
        ("claude(\"a{m}\")", "This must be a plain text"),
        ("claude(\"\")", "This cannot be the name of a model"),
        (
            "claude(\"two words\")",
            "This cannot be the name of a model",
        ),
        ("claude(name)", "A model's settings must be written out"),
        ("claude(\"m\", size: 3)", "A model has no setting"),
        ("claude(\"m\", key: \"A_KEY\")", "`claude` takes no `key`"),
        (
            "claude(\"m\", timeout: 1.minutes, timeout: 2.minutes)",
            "This setting is written twice",
        ),
        ("claude(\"m\", timeout: 60)", "`timeout` must be a length"),
        ("claude(\"m\", timeout: 2.hours)", "`timeout` must be from"),
        ("claude(\"m\", timeout: 2.pounds)", "This is not a unit"),
        ("claude(\"m\", max_tokens: \"5\")", "`max_tokens` must be a"),
        ("claude(\"m\", max_tokens: 0)", "`max_tokens` must be from"),
        ("openai()", "`openai` takes one text"),
        ("openai(\"https://host\", \"m\")", "`openai` takes one text"),
        ("openai(\"m\", key: \"A_KEY\")", "`openai` takes no `key`"),
        ("openai_compatible(\"m\")", "`openai_compatible` takes two"),
    ] {
        let got = errors(&models(&format!("model Main = {settings}")));
        assert!(got.contains(&format!("error: {text}")), "{settings}\n{got}");
        assert_eq!(got.matches("error: ").count(), 1, "{settings}\n{got}");
        assert!(got.contains("test.kr:3:"), "{got}");
    }
}

#[test]
fn an_address_must_be_safe_and_hold_no_secret() {
    let at = |url: &str| models(&format!("model Main = openai_compatible(\"{url}\", \"m\")"));
    for good in [
        "https://host",
        "https://host:8443/a/v1/",
        "http://localhost/v1",
        "http://127.0.0.1:80",
        "http://127.9.9.9",
        "http://[::1]:5000/v1",
    ] {
        compile(&at(good));
    }
    for (bad, text) in [
        ("http://host/v1", "An address with `http://`"),
        ("http://localhost.host/v1", "An address with `http://`"),
        ("http://127.0.0.1.host/v1", "An address with `http://`"),
        ("http://0.0.0.0/v1", "An address with `http://`"),
        ("http://10.0.0.1/v1", "An address with `http://`"),
        ("https://hidden:hidden@host/v1", "The address must not hold"),
        ("https://hidden@host/v1", "The address must not hold"),
        ("http://localhost@host/v1", "The address must not hold"),
        ("https://host/v1?key=hidden", "The address must not hold"),
        ("https://host/v1#hidden", "The address must not hold"),
        (
            "https://host/sk-hidden-hidden/v1",
            "The address must not hold",
        ),
        ("https://host/a b", "This is not the address"),
        ("https:///v1", "This is not the address"),
        ("ftp://host/v1", "This is not the address"),
        ("host/v1", "This is not the address"),
        ("", "This is not the address"),
    ] {
        let got = errors(&at(bad));
        assert!(got.contains(&format!("error: {text}")), "{bad}\n{got}");
        assert!(!got.contains("hidden"), "{got}");
    }
}

#[test]
fn a_key_in_the_program_is_refused_and_never_shown() {
    // Made up, in the shapes that real ones have.
    let keys = [
        "sk-ant-api03-abcdefGHIJKL0123456789",
        "sk_live_abcdefghijklmnop",
        "AKIAABCDEFGHIJKLMNOP",
        "ABCDEF0123456789ABCDEF0123456789",
        "0123456789abcdef0123456789abcdef",
        "mySecretPassword",
        "two words",
        "{person}",
    ];
    for key in keys {
        let got = errors(&models(&format!(
            "model Main = openai_compatible(\"https://host\", \"m\", key: \"{key}\") // {key}"
        )));
        assert!(
            got.contains("error: `key` must be the name"),
            "{key}\n{got}"
        );
        assert!(!got.contains(key), "{key}\n{got}");
    }
    // In every other place where somebody may put it, also when the program is broken.
    let key = keys[0];
    for line in [
        "model Main = claude(\"KEY\")",
        "model Main = claude(KEY)",
        "model Main = claude(\"m\", KEY)",
        "model Main = claude(\"m\", KEY: 5)",
        "model Main = claude(\"m\", key: KEY)",
        "model Main = claude(\"m\", key: \"KEY)",
        "model Main = claude(\"m\", key = \"KEY\")",
        "model Main = \"KEY\"",
        "model Main = KEY",
        "model Main = claude(\"m\",\n  key:\n  \"KEY\",",
        "model Main = openai_compatible(\"https://host/KEY\", \"m\")",
        "model KEY = claude(\"m\")",
        "model \"KEY\"",
        "let k = \"KEY\"",
    ] {
        let got = errors(&models(&line.replace("KEY", key)));
        for part in [key, "abcdef", "GHIJKL", "api03"] {
            assert!(!got.contains(part), "{line}\n{got}");
        }
    }
}

#[test]
fn the_shop_example_is_correct() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let source = karta::diag::Source {
        name: "shop.kr".into(),
        text: std::fs::read_to_string(root.join("shop.kr")).unwrap(),
    };
    if let Err(errors) = karta::check::compile(&source, &root) {
        panic!("{}", source.render_all(&errors));
    }
}

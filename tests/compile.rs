//! What the compiler refuses, and how it says so.

mod common;

use common::*;
use std::path::Path;

const SEND: &str = "  allow send(to, _) if to == person\n";

/// The text of all errors, or a failure if there are none.
fn errors(program: &str) -> String {
    match try_compile(program, Path::new(env!("CARGO_MANIFEST_DIR"))) {
        Ok(_) => panic!("this was accepted:\n{program}"),
        Err(e) => e,
    }
}

/// Everything around the lines is correct, so all errors come from them.
fn on(lines: &str) -> String {
    agent(&format!("{SEND}  on Message(m) as reply {{\n{lines}\n  }}"))
}
fn case(lines: &str) -> String {
    agent(&format!("{SEND}  case Message(m) {{\n{lines}\n  }}"))
}
fn inside(lines: &str) -> String {
    agent(&format!("{SEND}  on Message(m) {{}}\n{lines}"))
}
fn top(lines: &str) -> String {
    agent(&format!("{SEND}  on Message(m) {{}}")) + lines + "\n"
}

/// One program with a mistake, and what must be said about it: `line:column` and the start
/// of the sentence.
fn one(program: &str, place: &str, text: &str) {
    let got = errors(program);
    assert!(
        got.contains(&format!("error: {text}")) && got.contains(&format!("test.kr:{place}\n")),
        "wanted {place} {text}, got\n{got}"
    );
    assert_eq!(got.matches("error: ").count(), 1, "{got}");
}

// Whole error texts

#[test]
fn an_error_shows_the_place_the_line_and_a_hint() {
    assert_eq!(
        errors(&on("    send(person, m.body)?")).trim_end(),
        "\
error: A Message has no field `body`
 --> test.kr:8:20
  |
8 |     send(person, m.body)?
  |                    ^^^^
  = hint: Its fields are: id, from, text"
    );
}

#[test]
fn several_errors_are_shown_in_one_run() {
    let program = on("    let a = nobody
    let = 1
    let b = m.body
    send(person, 5)?");
    assert_eq!(
        errors(&program).trim_end(),
        "\
error: There is no name called `nobody` here
 --> test.kr:8:13
  |
8 |     let a = nobody
  |             ^^^^^^

error: Expected a name, found `=`
 --> test.kr:9:9
  |
9 |     let = 1
  |         ^

error: A Message has no field `body`
  --> test.kr:10:15
   |
10 |     let b = m.body
   |               ^^^^
   = hint: Its fields are: id, from, text

error: The input `text` must be a Text, not an Int
  --> test.kr:11:18
   |
11 |     send(person, 5)?
   |                  ^"
    );
}

#[test]
fn a_wrong_rule_says_what_it_should_be() {
    let program = inside("  forbid send(to) if to == person");
    assert_eq!(
        errors(&program).trim_end(),
        "\
error: `send` takes 2 inputs but 1 is given
 --> test.kr:8:10
  |
8 |   forbid send(to) if to == person
  |          ^^^^
  = hint: Its inputs are: to, text"
    );
}

// Mistakes the checker must catch

#[test]
fn unknown_names_and_fields() {
    one(
        &on("send(person, nobody)?"),
        "8:14",
        "There is no name called `nobody`",
    );
    one(
        &on("sned(person, \"a\")"),
        "8:1",
        "There is no function called `sned`",
    );
    one(
        &inside("forbid sned"),
        "8:8",
        "There is no action called `sned`",
    );
    one(
        &inside("forbid send(to, _) if to.age == 5"),
        "8:26",
        "A Person has no field `age`",
    );
    one(
        &inside("forbid send if count(send, who: person) > 3"),
        "8:28",
        "`send` has no input called `who`",
    );
    one(
        &on("let a = \"{nobody}\""),
        "8:11",
        "There is no name called `nobody`",
    );
}

#[test]
fn wrong_types_and_numbers_of_inputs() {
    one(&on("send(person)?"), "8:1", "`send` takes 2 inputs but 1");
    one(
        &on("send(\"ann\", \"a\")?"),
        "8:6",
        "The input `to` must be a Person",
    );
    one(
        &inside("forbid send(to, _) if to == 5"),
        "8:23",
        "A Person can never equal an Int",
    );
    one(
        &inside("forbid send if count(send, to: 5) > 3"),
        "8:32",
        "The input `to` must be a Person",
    );
    one(&on("if 5 { }"), "8:4", "This condition must be a Bool");
    one(&on("let a = \"x\" + 5"), "8:9", "`+` does not work between");
    one(
        &on("match send(person, \"a\") { Unknown => {} }"),
        "8:1",
        "This `match` does not say what to do with",
    );
    one(&on("let a = 1\na = 2"), "9:1", "`a` cannot change");
}

#[test]
fn a_case_cannot_pause() {
    one(
        &case("let a = think<Text>(Context(m.text))?"),
        "8:9",
        "A case cannot pause, so `think`",
    );
    one(
        &case("wait for 3.seconds"),
        "8:1",
        "A case cannot pause, so `wait`",
    );
    for line in [
        "let r = send(person, \"x\")",
        "send(person, \"x\")?",
        "match send(person, \"x\") { _ => {} }",
    ] {
        let got = errors(&case(line));
        assert!(got.contains("cannot use the result of `send`"), "{got}");
    }
}

#[test]
fn an_action_needs_an_allow() {
    let program = agent("  on Message(m) { send(person, \"x\") }");
    one(&program, "6:19", "Nothing allows this agent to `send`");
}

#[test]
fn an_event_needs_someone_who_handles_it() {
    one(
        &agent(SEND),
        "4:23",
        "Nothing in `Helper` handles `Message`",
    );
}

#[test]
fn only_the_writer_writes() {
    let program = "use chat { Message, send }
keep history 30.days
data Log(line: Text) writer Clerk keep 7.days
agent Clerk(person: Person) {
  starts and receives Message(m) if m.from == person and m.text == \"a\"
  on Message(m) { Log.add(m.text) }
}
agent Reader(person: Person) {
  starts and receives Message(m) if m.from == person and m.text == \"b\"
  on Message(m) { Log.add(m.text) }
}
";
    one(program, "10:19", "`Reader` may not write `Log`");
}

#[test]
fn duplicate_names() {
    let data = "data A(x: Text) writer Helper keep forever\n";
    one(&top(&data.repeat(2)), "10:6", "`A` is already defined");
    one(&on("let a = 1\nlet a = 2"), "9:5", "`a` is already defined");
    one(
        &inside("work w() {}\nwork w() {}"),
        "9:6",
        "`w` is already defined",
    );
    one(
        &inside("data D(x: Text, x: Text) writer Helper keep forever"),
        "8:17",
        "`x` is already defined",
    );
    let agents = agent("  on Message(m) {}");
    let twice = format!("{agents}{}", agents.split_once("days\n").unwrap().1);
    assert!(errors(&twice).contains("`Helper` is already defined"));
}

// What this version does not do

#[test]
fn every_unsupported_feature_is_an_error() {
    let not_yet = [
        // Safety first: none of these may be read and then ignored.
        inside("forbid send(_, text from untrusted)"),
        inside("forbid send(_, text) from untrusted"),
        inside("forbid send from untrusted"),
        top("forbid send from untrusted"),
        inside("allow send(_, _) needs approval from person"),
        inside("allow send(_, _) if true needs approval"),
        inside("budget 5.dollars"),
        top("budget 5.dollars a day"),
        inside("allow send(_, _) if asker == person"),
        inside("allow send(_, _) as service"),
        inside("allow box.run(_)"),
        inside("allow send, send if true"),
        inside("deadline 3.days"),
        top("trusted { }"),
        inside("data D(x: Text @readers(person)) writer Helper keep forever"),
        top("judge Angry(text: Text) -> Bool { \"x\" }"),
        inside("judge Angry(text: Text) -> Bool { \"x\" }"),
        case("if m.text is Angry { handled }"),
        inside("goal finish { }"),
        top("part Talk { }"),
        inside("parts { Talk }"),
        top("import \"x.kr\""),
        "use mail { Mail }\n".to_string() + &on(""),
        top("adapter sms { }"),
        top("event Ping(x: Text)"),
        top("action pay(x: Text)"),
        top("type T = Text"),
        top("fn f(x: Int) -> Int { x }"),
        top("whenever 3 > 2 { }"),
        inside("whenever 3 > 2 { }"),
        top("every 1.day { }"),
        inside("every 1.day { }"),
        on("box Shell { }"),
        on("stream Text { }"),
        on("later 3.days { }"),
        on("start Other(person)"),
        on("tell Other(person) Ping()"),
        on("end"),
        on("fail \"x\""),
        on("close finish"),
        on("parallel { }"),
        on("let a = compute { 1 }"),
        on("decide x { }"),
        on("while true { }"),
        on("cleanup { }"),
        on("suppress 5.minutes"),
        on("forget person"),
        on("let a = release(m.text)"),
        on("let a = endorse(m.text)"),
        on("let a = $5"),
        on("let a = 1.5"),
        on("wait for Message(x)"),
        on("let a = think<Text>(Context(m.text), tools: [send])?"),
        on("let a = think<Text>(Context(m.text), max: 5)?"),
    ];
    for program in &not_yet {
        let got = errors(program);
        assert!(got.contains("not supported yet"), "{program}\n{got}");
    }
}

#[test]
fn a_rule_that_is_not_understood_is_never_dropped() {
    for rule in [
        "forbid *",
        "forbid",
        "forbid send else ask",
        "forbid send unless true",
        "forbid send if",
        "forbid send if true or",
        "forbid send(_, _) touches files",
        "forbid send(_, _, _)",
        "forbid send(_, \"secret\")",
        "forbid send true",
        "forbid \"send\"",
        "forbids send",
        "Forbid send",
        "allow send(_, _) if count(send, in: soon) < 3",
        "allow send(_, _) if to == person",
    ] {
        errors(&inside(&format!("  {rule}")));
        errors(&top(rule));
    }
    let got = errors(&top("allow send(_, _)"));
    assert!(got.contains("only be written inside an agent"), "{got}");
}

// Role files

fn role(dir: &Path, line: &str) -> Result<karta::program::Program, String> {
    let text = agent(&format!("{SEND}  on Message(m) {{}}"));
    try_compile(&text.replace("role \"Be kind.\"", line), dir)
}

#[test]
fn a_role_file_is_filled_in_and_read_when_compiled() {
    let dir = folder("role");
    std::fs::create_dir(dir.join("prompts")).unwrap();
    let file = dir.join("prompts/a.txt");
    std::fs::write(&file, "Help {name}. {{not a name} }").unwrap();
    let line = "role file(\"prompts/a.txt\", name: person)";
    let text = agent(&format!(
        "{SEND}  on Message(m) as reply {{
    let a = think<Text>(Context(role))?
    send(person, a)?
  }}"
    ));
    let text = text.replace("role \"Be kind.\"", line);
    let program = try_compile(&text, &dir).unwrap();
    // The program keeps what it read. A later change needs a new compile.
    std::fs::write(&file, "Something else").unwrap();
    let b = Bench::new("role-run", &agent("  on Message(m) {}"));
    b.handle().replace(program).unwrap().unwrap();
    b.tell("hi");
    assert_eq!(b.texts(), ["answer to: Help ann. {not a name} }"]);
}

#[test]
fn a_role_file_cannot_come_from_outside() {
    let dir = folder("role-escape");
    let project = dir.join("project");
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::write(dir.join("secret.txt"), "secret").unwrap();
    std::fs::write(project.join("real.txt"), "fine").unwrap();
    std::os::unix::fs::symlink(dir.join("secret.txt"), project.join("link.txt")).unwrap();
    std::os::unix::fs::symlink(&dir, project.join("up")).unwrap();
    std::os::unix::fs::symlink("real.txt", project.join("inner.txt")).unwrap();
    let absolute = dir.join("secret.txt").display().to_string();
    for path in [
        "../secret.txt",
        "sub/../../secret.txt",
        "../project/real.txt",
        "link.txt",
        "up/secret.txt",
        "up/project/../secret.txt",
        &absolute,
    ] {
        let got = role(&project, &format!("role file(\"{path}\")")).unwrap_err();
        assert!(got.contains("leaves the project"), "{path}: {got}");
        assert!(got.contains("test.kr:5:13"), "{got}");
    }
    for path in ["real.txt", "sub/../real.txt", "./real.txt", "inner.txt"] {
        role(&project, &format!("role file(\"{path}\")")).unwrap();
    }
}

#[test]
fn mistakes_in_role_files_are_errors() {
    let dir = folder("role-errors");
    std::fs::write(dir.join("a.txt"), "Help {name}").unwrap();
    std::fs::write(dir.join("broken.txt"), "Help\n{na me}").unwrap();
    std::fs::write(dir.join("bytes.txt"), [0xff, 0xfe]).unwrap();
    for (line, want) in [
        ("role file(\"none.txt\")", "There is no file `none.txt`"),
        ("role file(\"\")", "is empty"),
        ("role file(\".\")", "is not a file"),
        ("role file(\"a.txt\")", "uses `{name}`"),
        (
            "role file(\"a.txt\", name: person, other: person)",
            "never uses `{other}`",
        ),
        ("role file(\"a.txt\", nam: person)", "never uses `{nam}`"),
        ("role file(\"a.txt\", name: nobody)", "`nobody`"),
        ("role file(\"a.txt\", name: person, name: person)", "`name`"),
        ("role file(\"broken.txt\")", "Line 2"),
        ("role file(\"bytes.txt\")", "not plain UTF-8"),
    ] {
        let got = role(&dir, line)
            .err()
            .unwrap_or_else(|| panic!("accepted {line}"));
        assert!(got.contains(want), "{line}: {got}");
    }
}

// Any input at all

/// A small repeatable random source, so that a failure can be found again.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % below.max(1) as u64).unwrap()
    }
}

const WORDS: &[&str] = &[
    "model",
    "claude",
    "openai",
    "openai_compatible",
    "key",
    "timeout",
    "use",
    "keep",
    "agent",
    "data",
    "allow",
    "forbid",
    "case",
    "on",
    "work",
    "do",
    "let",
    "var",
    "if",
    "else",
    "match",
    "for",
    "in",
    "return",
    "wait",
    "cancel",
    "all",
    "handled",
    "report",
    "think",
    "role",
    "starts",
    "receives",
    "count",
    "Message",
    "send",
    "m",
    "person",
    "Helper",
    "Text",
    "Int",
    "Some",
    "None",
    "Context",
    "(",
    ")",
    "{",
    "}",
    "[",
    "]",
    "<",
    ">",
    "=",
    "==",
    "=>",
    "+",
    "-",
    "*",
    "/",
    "?",
    ".",
    ",",
    ":",
    "_",
    "\"",
    "\"a{",
    "}\"",
    "1",
    "30.days",
    "9223372036854775807",
    "99999999999999999999",
    "\n",
    "@",
    "\\",
    "\u{0}",
    "\u{1f600}",
    "true",
    "and",
    "or",
    "not",
    "from",
    "untrusted",
    "judge",
    "//",
    "file",
    "\"x\"",
    "\r",
    "\u{301}",
];

/// Random text, and a good program with random changes, must give a program or errors.
#[test]
fn no_input_makes_the_compiler_panic() {
    let helper = include_str!("../examples/helper.kr").to_string();
    let bigger = agent(
        "  allow send(to, _) if to == person
  forbid send(to, text) if count(send, to: to, in: 1.hour) >= 3 or text.has(\"x\")
  data Log(name: Text key, line: Text, n: Option<Int>) writer Helper keep 7.days
  case Message(m) if m.text.is(\"stop\") { cancel all  cancel reply  handled }
  on Message(ms) as reply(\"a\") merge {
    var n = 0
    for m in ms { if m.text == \"a\" { n = n + 1 } else { return } }
    match Log.get(\"a\") { Some(r) => report(\"{r.line} {1 + 2 * n}\")  None => {} }
    match send(person, \"x\") { Blocked(Limit(Some(t))) => {}  _ => {} }
    wait for 3.seconds
    do other([1, 2], n)
  }
  work other(a: List<Int>, b: Int) { Log.set(\"a\", \"b\", Some(b / 2)) }",
    );
    compile(&bigger);
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let mut dice = Dice(0x2545_f491_4f6c_dd1d);
    let mut good = 0;
    for round in 0..30_000 {
        let text = if round % 3 == 0 {
            let mut t = String::new();
            for _ in 0..dice.roll(60) {
                t += WORDS[dice.roll(WORDS.len())];
                if dice.roll(4) > 0 {
                    t.push(' ');
                }
            }
            if round % 2 == 0 { t } else { on(&t) }
        } else {
            let base = if round % 3 == 1 { &helper } else { &bigger };
            let mut chars: Vec<char> = base.chars().collect();
            for _ in 0..=dice.roll(4) {
                let at = dice.roll(chars.len());
                let end = (at + dice.roll(12)).min(chars.len());
                match dice.roll(4) {
                    0 => drop(chars.drain(at..end)),
                    1 => {
                        let copy: Vec<char> = chars[at..end].to_vec();
                        let to = dice.roll(chars.len());
                        chars.splice(to..to, copy);
                    }
                    2 => {
                        let word = WORDS[dice.roll(WORDS.len())];
                        chars.splice(at..at, word.chars());
                    }
                    _ => chars.truncate(at.max(1)),
                }
            }
            chars.into_iter().collect()
        };
        let result = std::panic::catch_unwind(|| try_compile(&text, &dir));
        match result {
            Ok(Ok(_)) => good += 1,
            Ok(Err(e)) => assert!(e.contains("error: "), "no error shown for\n{text}"),
            Err(_) => panic!("panicked in round {round} on\n{text}"),
        }
    }
    // Some changes are harmless, so this shows that the test reaches the later stages.
    assert!(good > 100, "{good}");
}

/// Runs in a thread with a small stack, so that recursion without a limit would show.
#[test]
fn deep_nesting_is_an_error_and_not_a_crash() {
    let many = 100_000;
    let programs = [
        on(&format!(
            "let a = {}1{}",
            "(".repeat(many),
            ")".repeat(many)
        )),
        on(&format!("let a = {}1", "(".repeat(many))),
        on(&format!(
            "let a = {}1{}",
            "[".repeat(many),
            "]".repeat(many)
        )),
        on(&format!("let a = {}true", "not ".repeat(many))),
        on(&format!("let a = {}1", "-".repeat(many))),
        on(&format!("let a = 1{}", " + 1".repeat(many))),
        on(&format!("let a = m{}", ".text".repeat(many))),
        on(&format!("let a = m{}", "?".repeat(many))),
        on(&format!(
            "let a = {}\"x\"{}",
            "\"{".repeat(many),
            "}\"".repeat(many)
        )),
        on(&format!(
            "{}{}",
            "if true { ".repeat(many),
            "}".repeat(many)
        )),
        on(&format!("if true {{}}{}", " else if true {}".repeat(many))),
        on(&"for a in [1] { ".repeat(many)),
        on(&"match m.text { _ => ".repeat(many)),
        on(&format!("match m.text {{ {}x", "Some(".repeat(many))),
        inside(&format!(
            "data D(x: {}Int) writer Helper keep forever",
            "List<".repeat(many)
        )),
        "{".repeat(many),
        "agent ".repeat(many),
    ];
    for (i, program) in programs.into_iter().enumerate() {
        std::thread::Builder::new()
            .stack_size(1 << 18)
            .spawn(move || errors(&program))
            .unwrap()
            .join()
            .unwrap_or_else(|_| panic!("program {i} was accepted or panicked"));
    }
}

// Models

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

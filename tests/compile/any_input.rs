//! Any input at all gives an answer, and never a crash.

use std::path::Path;

use super::{errors, inside, on};
use crate::common::*;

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
    "fn",
    "type",
    "while",
    "break",
    "continue",
    "return",
    "fail",
    "try",
    "except",
    "parallel",
    "part",
    "parts",
    "import",
    "this",
    "1.5",
    "|",
    "->",
    "\"x\"",
    "\r",
    "\u{301}",
];

/// Random text, and a good program with random changes, must give a program or errors.
#[test]
fn no_input_makes_the_compiler_panic() {
    let helper = include_str!("../../examples/helper.kr").to_string();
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
  work other(a: List<Int>, b: Int) { Log.set(\"a\", \"b\", Some(b / 2)) }
  fn sum(c: Cart, by: Decimal = 1.5) -> Decimal {
    var all_in = 0.0
    for i in c.items { if i < 0 { continue } all_in += i * by }
    var seen = { \"a\": 1 }
    while seen[\"a\"] < 3 { seen[\"a\"] += 1  if all_in > 9 { break } }
    try { if c.items[0] == 2 { fail \"two\" } } except e { report(e.why) }
    let r = parallel for x in c.items { return x + 1 }
    match c.size { Small => { return all_in } Large(n) => { return c.twice(n) } }
  }
}
type Size = Small | Large(n: Int)
type Cart { items: List<Int>, size: Size\n fn twice(n: Int) -> Decimal { return this.items.sum * n * 2.0 }",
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

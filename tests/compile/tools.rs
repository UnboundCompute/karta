//! Mistakes in tools, and in what the AI is asked for.

use super::*;

#[test]
fn mistakes_in_tools() {
    for (lines, what) in [
        (
            "  tool a(n: Int) -> Int \"A\" { return \"x\" }",
            "must be an Int, not a Text",
        ),
        (
            "  tool a() -> Int \"A\" { send(person, \"x\") }",
            "can end without giving an Int",
        ),
        ("  reply tools [nope]", "no tool called `nope`"),
    ] {
        let got = errors(&agent(&format!("{SEND}{lines}")));
        assert!(got.contains(what), "{got}");
    }
    let got = errors(
        &(agent("  tool a(o: D) -> Int \"A\" { return 1 }")
            + "data D(n: Int) writer Helper keep 1.days\n"),
    );
    assert!(got.contains("A record as the input of a tool"), "{got}");
}

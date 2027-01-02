//! Types that hold themselves.

use crate::common::*;

const TYPES: &str = r#"
type Tree = Leaf | Node(left: Tree, right: Tree)
type Note { text: Text, answers: List<Note>, by: Author? }
type Author { name: Text, best: Note? }
data Saved { tree: Tree, note: Note }
fn size(t: Tree) -> Int {
  match t {
    Leaf => return 0
    Node(l, r) => return 1 + size(l) + size(r)
  }
}
fn deep(n: Int) -> Tree {
  var t: Tree = Leaf
  for i in 0..n { t = Node(t, Leaf) }
  return t
}
fn words(n: Note) -> Text { return n.text + n.answers.map(a => "({words(a)})").join("") }
"#;

#[test]
fn trees_are_built_read_and_saved() {
    let on = r#"
  on Message(m) if m.text == "make" {
    let n = Note("top", [Note("one", [], None)], Some(Author("x", None)))
    Saved.add(tree: deep(4), note: n)
    send(person, "{size(Node(deep(2), Leaf))} {n.answers[0].text} {n.by?.best == None}")
  }
  on Message(m) if m.text == "read" {
    let s = Saved.first?
    send(person, "{size(s.tree)} {words(s.note)}")
  }"#;
    let text = agent(on) + TYPES;
    let mut b = Bench::new("trees", &text);
    b.tell("make");
    b.restart(&text);
    b.tell("read");
    assert_eq!(b.texts(), ["3 one true", "4 top(one)"]);
}

#[test]
fn a_tree_that_is_too_deep_ends_cleanly() {
    let on = r#"
  on Message(m) if m.text == "deep" { send(person, "{size(deep(1000))}") }
  on Message(m) { send(person, "{size(deep(15))}") }"#;
    let b = Bench::new("deep_tree", &(agent(on) + TYPES));
    b.tell("deep");
    assert!(b.reports()[0].contains("This value has too many levels"));
    b.tell("x");
    assert_eq!(b.texts(), ["15"]);
}

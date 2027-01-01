//! Whole error texts, with the place, the line and the hint.

use super::{errors, inside, on};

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

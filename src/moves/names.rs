//! Names for the moves that begin a case, made of the words of the case.

use std::collections::HashSet;

use super::{ANSWER, CANCEL, Does, LONGEST, Move, OPEN};

const START: &str = "start";

/// Tools have the names that the writer gave them, so the others make way.
pub(super) fn give(all: &mut [Move]) {
    let mut taken: HashSet<String> = [ANSWER, OPEN, CANCEL].map(String::from).into();
    for m in all.iter_mut().filter(|m| !m.name.is_empty()) {
        // Saved names of tools stay as they are. Only a very long one is cut.
        m.name = short(&m.name, LONGEST);
        taken.insert(m.name.clone());
    }
    for m in all.iter_mut() {
        let Does::Start { case } = &m.does else {
            continue;
        };
        // The name of the case has the cases around it, or its `for` and `if`.
        m.name = [&m.what, case]
            .into_iter()
            .map(|text| of_words(text, LONGEST))
            .find(|n| !taken.contains(n))
            .unwrap_or_else(|| {
                let numbered = |n: usize| {
                    let end = format!("_{n}");
                    of_words(case, LONGEST - end.len()) + &end
                };
                let mut all = (2..).map(numbered);
                all.find(|n| !taken.contains(n)).unwrap_or_default()
            });
        taken.insert(m.name.clone());
    }
}

/// `They want to come later` is `start_they_want_to_come_later`.
fn of_words(text: &str, longest: usize) -> String {
    let text = text.replace(['\'', '\u{2019}'], "").to_lowercase();
    let words = text.split(|c: char| !c.is_ascii_alphanumeric());
    let mut name = START.to_string();
    for word in words.filter(|w| !w.is_empty()) {
        if name.len() + 1 + word.len() > longest {
            break;
        }
        name.push('_');
        name.push_str(word);
    }
    match name == START {
        // Words in other letters, which no service takes in a name.
        true => format!("{START}_case"),
        false => name,
    }
}

/// Two long names can begin with the same letters, so a cut one ends with a number of its own.
fn short(name: &str, longest: usize) -> String {
    if name.len() <= longest {
        return name.into();
    }
    let sum = name
        .bytes()
        .fold(0u32, |n, b| n.wrapping_mul(31).wrapping_add(u32::from(b)));
    let end = format!("_{sum:08x}");
    name.chars().take(longest - end.len()).collect::<String>() + &end
}

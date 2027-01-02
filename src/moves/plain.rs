//! Texts compared by their words.

/// A text as its words alone, so that marks, line breaks and capital letters make no
/// difference.
pub(super) fn plain(text: &str) -> String {
    let text = text.to_lowercase();
    let words = text.split(|c: char| !c.is_alphanumeric());
    words
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Do these words stand in a text that went through `plain`. `5` does not stand in `15`, but
/// some languages have no spaces between their words.
pub(super) fn stands_in(words: &str, text: &str) -> bool {
    let words = plain(words);
    if words.is_empty() {
        return false;
    }
    let joins = |a: Option<char>, b: Option<char>| {
        let is = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
        is(a) && is(b)
    };
    text.match_indices(&words).any(|(at, _)| {
        let (before, after) = (&text[..at], &text[at + words.len()..]);
        !joins(before.chars().last(), words.chars().next())
            && !joins(words.chars().last(), after.chars().next())
    })
}

#[cfg(test)]
mod tests {
    use super::{plain, stands_in};

    #[test]
    fn words_are_found_as_whole_words() {
        let text = plain("The LAST one,\nroom 15!");
        for words in ["last one", "One, room", "15"] {
            assert!(stands_in(words, &text), "{words}");
        }
        for words in ["", "?!", "5", "ne", "first one"] {
            assert!(!stands_in(words, &text), "{words}");
        }
    }

    #[test]
    fn a_language_without_spaces_has_words_too() {
        assert!(stands_in(
            "\u{592a}\u{5c0f}",
            &plain("\u{978b}\u{592a}\u{5c0f}\u{4e86}")
        ));
    }
}

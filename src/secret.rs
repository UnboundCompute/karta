//! Keeps keys out of everything that is shown or saved.

use crate::parser::TOP_WORDS;
use ureq::http::HeaderValue;

const HIDDEN: &str = "[hidden]";

/// A key. It cannot be printed or saved by accident: the only ways to its text are in this
/// module, and they give a header that hides itself too, or a text without the key.
#[derive(Clone)]
pub struct Secret(String);

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(HIDDEN)
    }
}
impl std::fmt::Display for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(HIDDEN)
    }
}

impl Secret {
    /// `None` if it holds something a key cannot have, such as a space or a line break.
    pub fn new(text: String) -> Option<Secret> {
        let fits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic());
        fits.then_some(Secret(text))
    }

    pub(crate) fn header(&self, before: &str) -> HeaderValue {
        let mut value = HeaderValue::from_str(&format!("{before}{}", self.0))
            .unwrap_or(HeaderValue::from_static(""));
        value.set_sensitive(true);
        value
    }

    /// The text without the key, in case a server sends it back.
    pub(crate) fn hide_in(&self, text: &str) -> String {
        text.replace(&self.0, HIDDEN)
    }
}

/// How the keys of well known services begin.
const KEY_STARTS: &[&str] = &[
    "sk-",
    "sk_",
    "rk_",
    "gsk_",
    "csk-",
    "xai-",
    "hf_",
    "r8_",
    "fw_",
    "tgp_",
    "pplx-",
    "nvapi-",
    "ghp_",
    "gho_",
    "github_pat_",
    "glpat-",
    "xoxb-",
    "xoxp-",
    "AIza",
    "AKIA",
    "ASIA",
    "eyJ",
];

/// A guess. It looks for a known beginning, or for one long run of mixed letters and digits.
/// Names of models also mix them, but in short pieces.
pub fn looks_like_key(word: &str) -> bool {
    let starts = KEY_STARTS
        .iter()
        .any(|s| word.starts_with(s) && word.len() >= s.len() + 8);
    starts
        || word.split(|c: char| !c.is_ascii_alphanumeric()).any(|run| {
            let count = |f: fn(&char) -> bool| run.chars().filter(f).count();
            let digits = count(char::is_ascii_digit);
            let mixed = digits >= 2
                && count(char::is_ascii_uppercase) >= 2
                && count(char::is_ascii_lowercase) >= 2;
            let hex = digits >= 2 && count(char::is_ascii_hexdigit) == run.len();
            (run.len() >= 20 && mixed) || (run.len() >= 32 && hex)
        })
}

/// Is this the name of an environment variable, written in capitals? Almost every key has
/// small letters, so this also catches a key that was written in place of the name.
pub fn is_variable(name: &str) -> bool {
    let part =
        |p: &str| p.len() < 12 || (p.len() < 20 && !p.contains(|c: char| c.is_ascii_digit()));
    name.len() <= 64
        && name.starts_with(|c: char| c.is_ascii_uppercase() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && name.contains(|c: char| c.is_ascii_uppercase())
        && name.split('_').all(part)
        && !looks_like_key(name)
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Hides everything that looks like a key, and a password in an address. Keeps the length,
/// so that an error still points at the right place.
pub fn hide_keys(text: &str) -> String {
    let mut out: Vec<char> = text.chars().collect();
    hide_words(&mut out);
    out.into_iter().collect()
}

fn hide_words(text: &mut [char]) {
    for run in text.chunk_by_mut(|a, b| {
        let part = |c: char| is_word(c) || c == '-';
        part(*a) && part(*b)
    }) {
        if run.len() > 8 && looks_like_key(&run.iter().collect::<String>()) {
            run.fill('*');
        }
    }
    for run in text.chunk_by_mut(|a, b| !a.is_whitespace() && !b.is_whitespace()) {
        let start = run.windows(3).position(|w| w == [':', '/', '/']);
        let end = run.iter().rposition(|c| *c == '@');
        if let (Some(start), Some(end)) = (start, end)
            && start + 3 < end
        {
            run[start + 3..end].fill('*');
        }
    }
}

/// The source text as errors may show it. In a model only the words of the language stay,
/// because anything else there may be a key that was put in the wrong place.
///
/// This reads the text itself and not the parsed program, because it is needed most when
/// the program could not be parsed.
pub fn hide_in_source(text: &str) -> String {
    let mut out: Vec<char> = text.chars().collect();
    hide_words(&mut out);
    let mut inside = Model::default();
    let mut open = false;
    for line in out.split_mut(|c| *c == '\n') {
        let first = line.iter().position(|c| !c.is_whitespace()).unwrap_or(0);
        let word: String = line[first..].iter().take_while(|c| is_word(**c)).collect();
        if TOP_WORDS.contains(&word.as_str()) {
            open = false;
        }
        let from = if open {
            0
        } else if let Some(at) = model_start(line, first) {
            inside = Model::default();
            open = true;
            at
        } else {
            continue;
        };
        inside.hide(&mut line[from..]);
    }
    out.into_iter().collect()
}

/// Where a model begins in this line: at its first word, or wherever `model X =` stands.
fn model_start(line: &[char], first: usize) -> Option<usize> {
    let word = ['m', 'o', 'd', 'e', 'l'];
    (0..line.len()).find(|&i| {
        if !line[i..].starts_with(&word) || (i > 0 && is_word(line[i - 1])) {
            return false;
        }
        let rest = &line[i + word.len()..];
        if rest.first().is_some_and(|c| is_word(*c)) {
            return false;
        }
        let mut rest = rest.iter().skip_while(|c| c.is_whitespace()).peekable();
        if i == first {
            return !rest.peek().is_some_and(|c| [':', '.', ','].contains(*c));
        }
        let mut rest = rest.skip_while(|c| is_word(**c));
        rest.find(|c| !c.is_whitespace()) == Some(&'=')
    })
}

/// Walks through one model, over several lines if needed.
#[derive(Default)]
struct Model {
    /// Past the `=`, so values may come.
    values: bool,
    /// The last sign, if no word came after it.
    sign: char,
    /// The last word that stayed.
    word: String,
}

impl Model {
    fn hide(&mut self, line: &mut [char]) {
        let mut i = 0;
        while i < line.len() {
            let c = line[i];
            if c == '"' {
                i += 1;
                // A text with no closing quote ends with its line.
                while i < line.len() && line[i] != '"' {
                    let n = if line[i] == '\\' { 2 } else { 1 };
                    let end = (i + n).min(line.len());
                    line[i..end].fill('*');
                    i = end;
                }
                i += 1;
                self.sign = '"';
            } else if is_word(c) {
                let n = line[i..].iter().take_while(|c| is_word(**c)).count();
                let word: String = line[i..i + n].iter().collect();
                if self.stays(&word) {
                    self.word = word;
                } else {
                    line[i..i + n].fill('*');
                    self.word.clear();
                }
                self.sign = ' ';
                i += n;
            } else {
                if c == '=' {
                    self.values = true;
                }
                if !c.is_whitespace() {
                    self.sign = c;
                }
                i += 1;
            }
        }
    }

    fn stays(&self, word: &str) -> bool {
        let number = |w: &str| w.len() <= 9 && w.bytes().all(|b| b.is_ascii_digit() || b == b'_');
        match self.sign {
            _ if !self.values => true,
            '=' => ["claude", "openai", "openai_compatible"].contains(&word),
            '(' | ',' => ["key", "max_tokens", "timeout"].contains(&word),
            ':' => ["max_tokens", "timeout"].contains(&self.word.as_str()) && number(word),
            '.' => number(&self.word) && crate::parser::unit_ms(word).is_some(),
            _ => false,
        }
    }
}

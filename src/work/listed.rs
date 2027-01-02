//! Questions without an AI: a numbered list of open ones, from which a person picks, and the
//! answers to a question about several numbered things.

use rusqlite::{OptionalExtension, params};

use super::{Asked, Desk, Res};
use crate::ai::Shape;
use crate::store::unjson;
use crate::value::Value;

/// It was picked, so the next message is for it.
pub(crate) const PICKED: i64 = 0;

/// A question in the last list that the person was shown.
pub(crate) struct Listed {
    pub question: i64,
    /// Its number in the list, or `PICKED`.
    pub place: i64,
    /// The message that fitted more than one.
    heard: i64,
}

impl Desk<'_> {
    /// The last list, as long as all questions in it are open.
    pub(crate) fn listed(&self, person: &str) -> Res<Vec<Listed>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT a.question, a.place, a.heard, q.state = 'open' FROM karta_asked a
             JOIN karta_questions q ON q.id = a.question
             WHERE a.person = ?1
               AND a.heard = (SELECT MAX(heard) FROM karta_asked WHERE person = ?1)",
        )?;
        let one = |r: &rusqlite::Row| {
            let listed = Listed {
                question: r.get(0)?,
                place: r.get(1)?,
                heard: r.get(2)?,
            };
            Ok((listed, r.get(3)?))
        };
        let all: Vec<(Listed, bool)> = stmt.query_map([person], one)?.collect::<Result<_, _>>()?;
        Ok(match all.iter().all(|(_, open)| *open) {
            true => all.into_iter().map(|(l, _)| l).collect(),
            false => Vec::new(),
        })
    }

    /// Is this message the one after the list, or the one after a question was picked from it.
    pub(crate) fn just_listed(&self, event: i64, person: &str) -> Res<bool> {
        let list = self.listed(person)?;
        let Some(one) = list.first() else {
            return Ok(false);
        };
        let between: i64 = self
            .tx
            .prepare_cached(
                "SELECT COUNT(*) FROM karta_events WHERE sender = ?1 AND seq > ?2 AND seq < ?3",
            )?
            .query_row(params![person, one.heard, event], |r| r.get(0))?;
        let picked = list.iter().any(|l| l.place == PICKED);
        Ok(between == i64::from(picked))
    }

    /// Notes the order in which the person was shown these questions, after this message.
    pub(crate) fn list_questions(&self, person: &str, event: i64, asked: &[&Asked]) -> Res<()> {
        for (q, place) in asked.iter().zip(1_i64..) {
            self.place_question(person, q.id, place)?;
            self.tx
                .prepare_cached(
                    "UPDATE karta_asked SET heard = ?3 WHERE question = ?1 AND person = ?2",
                )?
                .execute(params![q.id, person, event])?;
        }
        Ok(())
    }

    pub(crate) fn place_question(&self, person: &str, question: i64, place: i64) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_asked SET place = ?3 WHERE question = ?1 AND person = ?2",
            )?
            .execute(params![question, person, place])?;
        Ok(())
    }

    /// What the person wrote before they were shown the list.
    pub(crate) fn heard_before(&self, one: &Listed) -> Res<Option<String>> {
        let payload: Option<String> = self
            .tx
            .prepare_cached("SELECT payload FROM karta_events WHERE seq = ?1")?
            .query_row([one.heard], |r| r.get(0))
            .optional()?;
        let payload: Option<Value> = payload.map(|p| unjson(&p)).transpose()?;
        Ok(match payload.as_ref().and_then(|p| p.field("text")) {
            Some(Value::Text(text)) => Some(text.to_string()),
            _ => None,
        })
    }
}

impl Asked {
    /// Reads answers to some or all of the numbered things, each with its number: "1. yes,
    /// 2. no", one on a line, or without numbers if there is one for each that is missing.
    pub(super) fn read_items(&self, text: &str, items: usize) -> Option<Value> {
        let Shape::List(of) = &self.shape else {
            return None;
        };
        let read = |all: &[(usize, &str)]| -> Option<Value> {
            let one = |(n, text): &(usize, &str)| {
                let number = Value::Int(i64::try_from(*n).ok()?);
                let answer = of.read_plain(text)?;
                let fields = vec![("number".into(), number), ("answer".into(), answer)];
                Some(Value::Record(fields))
            };
            let all: Option<Vec<Value>> = all.iter().map(one).collect();
            all.map(Value::List)
        };
        let parts = |ends: &[char]| -> Vec<&str> {
            let parts = text.split(ends).map(str::trim);
            parts.filter(|p| !p.is_empty()).collect()
        };
        let (lines, parts) = (parts(&['\n', ';']), parts(&['\n', ';', ',']));
        let fits = |all: &[(usize, &str)]| {
            let mut seen: Vec<usize> = all.iter().map(|(n, _)| *n).collect();
            seen.sort_unstable();
            seen.dedup();
            seen.len() == all.len() && seen.iter().all(|n| (1..=items).contains(n))
        };
        // A comma may stand inside one of the answers.
        for parts in [&parts, &lines] {
            let all: Option<Vec<_>> = parts.iter().map(|p| numbered(p, of.is_text())).collect();
            if let Some(all) = all.filter(|all| !all.is_empty() && fits(all)) {
                return read(&all);
            }
        }
        if parts.iter().any(|p| numbered(p, of.is_text()).is_some()) {
            return None;
        }
        let (_, missing) = done_and_open(items, &self.parts);
        if let [n] = missing.as_slice()
            && let Some(v) = read(&[(*n, text)])
        {
            return Some(v);
        }
        for parts in [&lines, &parts] {
            let of_all = (1..=items).collect();
            for numbers in [&missing, &of_all] {
                if numbers.len() == parts.len() {
                    let all = numbers.iter().copied().zip(parts.iter().copied());
                    return read(&all.collect::<Vec<_>>());
                }
            }
        }
        None
    }
}

/// Of a question about `items` numbered things: those that have their answer, and the others.
pub fn done_and_open(items: usize, parts: &[(usize, Value)]) -> (Vec<usize>, Vec<usize>) {
    (1..=items).partition(|n| parts.iter().any(|(m, _)| m == n))
}

/// "2. yes", "2) yes", "2: yes", and "2 yes" where the answer cannot be any text.
fn numbered(part: &str, any_text: bool) -> Option<(usize, &str)> {
    let end = part.find(|c: char| !c.is_ascii_digit())?;
    let (number, rest) = part.split_at(end);
    let number = number.parse().ok()?;
    let rest = match rest.strip_prefix(['.', ')', ':']) {
        // 2.5 and 9:30 are no answers to number 2 or 9.
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_digit()) => return None,
        Some(rest) => rest.trim(),
        None if any_text || !rest.starts_with(' ') => return None,
        None => rest.trim(),
    };
    (!rest.is_empty()).then_some((number, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(of: Shape, parts: Vec<(usize, Value)>) -> Asked {
        Asked {
            id: 1,
            agent: 1,
            work: 1,
            place: None,
            purpose: String::new(),
            text: String::new(),
            shape: Shape::List(Box::new(of)),
            items: Some(2),
            exact: true,
            send: None,
            parts,
            tries: None,
            changes: 0,
            at: 0,
            talk: 0,
        }
    }

    fn read(q: &Asked, text: &str) -> Option<String> {
        let Some(Value::List(all)) = q.read_items(text, 2) else {
            return None;
        };
        let show = |v: &Value, name| v.field(name).map(Value::show).unwrap_or_default();
        let one = |v: &Value| format!("{}={}", show(v, "number"), show(v, "answer"));
        Some(all.iter().map(one).collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn answers_to_several_things_need_no_ai() {
        let q = asked(Shape::Bool, vec![]);
        let both = Some("1=true 2=false".to_string());
        for text in ["yes, no", "1. yes\n2. no", "1 yes, 2 no", "yes\nno"] {
            assert_eq!(read(&q, text), both, "{text}");
        }
        assert_eq!(read(&q, "2) no").as_deref(), Some("2=false"));
        for text in ["yes", "3 yes", "1 yes, no", "1 yes, 1 no", "maybe, no"] {
            assert_eq!(read(&q, text), None, "{text}");
        }
        let left = asked(Shape::Bool, vec![(1, Value::Bool(true))]);
        assert_eq!(read(&left, "no").as_deref(), Some("2=false"));
    }

    #[test]
    fn texts_may_hold_commas_and_numbers() {
        let q = asked(Shape::Text, vec![]);
        assert_eq!(
            read(&q, "1. tea, hot\n2. 3 eggs").as_deref(),
            Some("1=tea, hot 2=3 eggs")
        );
        assert_eq!(read(&q, "3 eggs\ntea").as_deref(), Some("1=3 eggs 2=tea"));
        let q = asked(Shape::Decimal, vec![]);
        assert_eq!(read(&q, "2.5, 3.5").as_deref(), Some("1=2.5 2=3.5"));
    }
}

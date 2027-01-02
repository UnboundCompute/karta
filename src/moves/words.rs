//! What the AI gives to a case or a question must come from somewhere. Code checks that here:
//! words must stand in the messages of the person, and a record must have been shown to the AI.

use rusqlite::params;
use serde_json::{Map, Value as Json, json};

use super::plain::{plain, stands_in};
use super::{HEAD, Message};
use crate::adapters::Round;
use crate::ai::{Piece, Question, Shape, object};
use crate::program::{Detail, Plan};
use crate::store::{EngineError, Fault, next_turn};
use crate::turn::{Turn, Who};
use crate::value::{Type, Value};
use crate::work::{Asked, Desk, Given};

type Res<T> = Result<T, EngineError>;

/// So many of the last messages of a person are looked through for words.
const LOOKED_AT: i64 = 100;

/// What the AI hears about a short answer that fits several questions. Once it was told, it may
/// answer if it finds words in the chat that say which question is meant.
const UNCLEAR: &str = "The message fits more than one open question, and nothing in it tells which. If the \
    chat after these questions makes clear which one is meant, answer again and put the words of the chat \
    that show it into `words`, exactly as they stand there. Otherwise ask the person which one is meant";

const WORDS_TEXT: &str = "For each of these details the words of the person that it comes from, exactly as \
    the person wrote them. `null` for a detail that is `null`";

/// What the AI saw in this call before it chose its moves.
#[derive(Debug, Default)]
pub(crate) struct Seen {
    texts: String,
    was_unclear: bool,
}

impl Seen {
    /// The note on what is open is left out: its numbers are no ids of records.
    pub(crate) fn of(question: &Question, rounds: &[Round]) -> Seen {
        let mut seen = Seen {
            texts: question.role.clone(),
            was_unclear: false,
        };
        for part in &question.parts {
            if let Piece::Text(text) = part
                && !text.starts_with(HEAD)
            {
                seen.add(text);
            }
        }
        for round in rounds {
            let Round::Results(all) = round else { continue };
            for (_, text, _) in all {
                let note = text.find(&format!("\n\n{HEAD}"));
                let text = &text[..note.unwrap_or(text.len())];
                seen.was_unclear |= text.contains(UNCLEAR);
                seen.add(text);
            }
        }
        seen
    }

    fn add(&mut self, text: &str) {
        self.texts.push('\n');
        self.texts.push_str(text);
    }
}

/// Does a detail of this type need words. A record, a person or an id stands for itself, and
/// is checked in another way.
fn needs_words(ty: &Type) -> bool {
    match ty {
        Type::Data(_) | Type::Person | Type::Id => false,
        Type::Option(of) | Type::List(of) => needs_words(of),
        _ => true,
    }
}

/// The input of a start that holds the words. A detail can have the same name.
fn key(plan: &Plan) -> &'static str {
    match plan.details.iter().any(|d| d.name == "words") {
        true => "words_of_the_person",
        false => "words",
    }
}

/// The schema of a start with a place for the words, if one of the details needs them.
pub(super) fn with_words(mut schema: Json, plan: &Plan) -> Json {
    let all = plan.details.iter().filter(|d| needs_words(&d.ty));
    let all: Vec<(&str, Json)> = all
        .map(|d| (d.name.as_str(), json!({ "type": ["string", "null"] })))
        .collect();
    if all.is_empty() {
        return schema;
    }
    let mut words = object(all);
    words["description"] = WORDS_TEXT.into();
    let name = key(plan);
    schema["properties"][name] = words;
    if let Some(all) = schema["required"].as_array_mut() {
        all.push(name.into());
    }
    schema
}

impl Desk<'_> {
    /// The details of a start, with a note for the AI on those that were left empty. Fails if
    /// one that is needed is missing, or if its words are nowhere to be found.
    pub(super) fn heard_details(
        &self,
        m: &Message,
        plan: &Plan,
        (input, seen): (&Json, &Seen),
    ) -> Result<(Given, Option<String>), Fault> {
        let mut input = input.as_object().cloned().unwrap_or_default();
        let words = input.remove(key(plan)).unwrap_or(Json::Null);
        let unheard = self.drop_unheard(m, plan, &mut input, &words)?;
        let note = (!unheard.is_empty()).then(|| {
            format!(
                "{} left out, because the words given for it are not in the messages of the person",
                unheard.join(" and ")
            )
        });
        let details = match self.read_details(&m.program, plan, &Json::Object(input)) {
            Ok(details) => details,
            Err(why) => {
                let note = note.map_or(String::new(), |n| format!(". {n}"));
                return Err(Fault::Error(format!("{why}{note}")));
            }
        };
        for (name, v) in &details {
            self.check_known(m, name, v, seen)?;
        }
        Ok((details, note))
    }

    /// Takes out what the person has not said. Gives the names.
    fn drop_unheard(
        &self,
        m: &Message,
        plan: &Plan,
        input: &mut Map<String, Json>,
        words: &Json,
    ) -> Res<Vec<String>> {
        let said = self.said_by(m)?;
        let is_said = |d: &Detail, v: &Json| {
            let itself = match v {
                Json::String(text) => Some(text.clone()),
                Json::Number(n) => Some(n.to_string()),
                _ => None,
            };
            let quote = words[&d.name].as_str().map(String::from);
            let mut all = [itself, quote].into_iter().flatten();
            all.any(|t| said.iter().any(|s| stands_in(&t, s)))
        };
        let mut unheard = Vec::new();
        for d in plan.details.iter().filter(|d| needs_words(&d.ty)) {
            if let Some(v) = input.get_mut(&d.name)
                && !v.is_null()
                && !is_said(d, v)
            {
                *v = Json::Null;
                unheard.push(format!("`{}`", d.name));
            }
        }
        Ok(unheard)
    }

    /// The message and what the person wrote to this agent before it.
    fn said_by(&self, m: &Message) -> Res<Vec<String>> {
        let mut stmt = self.tx.prepare_cached(
            "SELECT text FROM karta_chat WHERE agent = ?1 AND person = ?2 AND NOT mine
               AND (event IS NULL OR event <= ?3) ORDER BY id DESC LIMIT ?4",
        )?;
        let before = stmt.query_map(params![m.agent, m.person, m.event, LOOKED_AT], |r| {
            r.get::<_, String>(0)
        })?;
        let mut all = vec![plain(m.text())];
        for text in before {
            all.push(plain(&text?));
        }
        Ok(all)
    }

    /// Every record must be one that this person can choose, as in a question, and no id may be
    /// a guess of the AI. A record of somebody else is refused in the same words as one that is
    /// not there, so that nobody learns of it.
    fn check_known(&self, m: &Message, name: &str, v: &Value, seen: &Seen) -> Result<(), Fault> {
        let who = Who {
            agent: m.agent,
            kind: &m.kind,
            work: None,
            event: Some(m.event),
            turn: next_turn(self.tx)?,
        };
        let mut turn = Turn::new(self, &m.program, self.newest, Some(who));
        let mut ids = Vec::new();
        ids_in(v, &mut ids);
        for id in &ids {
            if let Value::Ref(data, key) = id
                && !turn.may_choose(id, &m.person, None)?
            {
                return Err(turn.not_there(data, key)?);
            }
        }
        if ids.is_empty() {
            return Ok(());
        }
        let mut in_use = Vec::new();
        for flow in self.flows_for(m)? {
            in_use.extend(self.details_of(flow.id)?);
        }
        let mut known = Vec::new();
        in_use.iter().for_each(|(_, v)| ids_in(v, &mut known));
        let texts = plain(&seen.texts);
        for id in ids {
            let text = match id {
                Value::Ref(_, id) => id.to_string(),
                v => v.show(),
            };
            let is_known = known.contains(&id)
                || *id == Value::Person(m.person.clone())
                || stands_in(&text, &texts)
                || stands_in(&text, &plain(m.text()))
                || turn.is_only_choice(id, &m.person)?;
            if !is_known {
                return Err(Fault::Error(format!(
                    "`{text}` for `{name}` was given neither by the person nor by a tool. Look it up or ask \
                     the person"
                )));
            }
        }
        Ok(())
    }

    /// Why this value is not taken as the answer, if it is not.
    pub(super) fn is_unheard(
        &self,
        m: &Message,
        q: &Asked,
        v: &Value,
        input: &Json,
    ) -> Res<Option<String>> {
        if !answer_needs_words(&q.shape) || q.read_plain(m.text()).as_ref() == Some(v) {
            return Ok(None);
        }
        let said = self.said_by(m)?;
        let itself = match v {
            Value::Text(_) | Value::Int(_) | Value::Decimal(_) => v.show(),
            _ => String::new(),
        };
        let quote = input["words"].as_str().unwrap_or_default();
        if stands_in(&itself, &said[0]) || said.iter().any(|s| stands_in(quote, s)) {
            return Ok(None);
        }
        Ok(Some(format!(
            "The answer to question {} must come from what the person wrote. Put the words that it comes \
             from into `words`, exactly as they stand in a message of the person",
            q.id
        )))
    }

    /// Why a bare word like "yes" is not taken for this question, if it is not.
    pub(super) fn is_unclear(
        &self,
        m: &Message,
        (q, open): (&Asked, &[Asked]),
        (input, seen): (&Json, &Seen),
    ) -> Res<Option<String>> {
        let fits = super::answer::fitting(m.text(), open);
        if fits.len() < 2 {
            return Ok(None);
        }
        let words = input["words"].as_str().unwrap_or_default();
        if seen.was_unclear && self.is_told_apart(m, q, &fits, words)? {
            return Ok(None);
        }
        Ok(Some(UNCLEAR.into()))
    }

    /// Do these words stand in the chat since all of the questions are open, with something
    /// that only this question is about. The questions themselves tell nothing.
    fn is_told_apart(&self, m: &Message, q: &Asked, fits: &[&Asked], words: &str) -> Res<bool> {
        let others = || fits.iter().filter(|o| o.id != q.id);
        let of_others: Vec<String> = others().flat_map(|o| about(o)).collect();
        let own: Vec<String> = about(q);
        let only_own = |text: &str| {
            let has = |w: &String| stands_in(w, text);
            own.iter().filter(|w| !of_others.contains(w)).any(has)
        };
        let of_another = |text: &str| {
            let has = |w: &String| stands_in(w, text);
            of_others.iter().filter(|w| !own.contains(w)).any(has)
        };
        let since = fits.iter().map(|q| q.at).max().unwrap_or(0);
        let mut stmt = self.tx.prepare_cached(
            "SELECT text FROM karta_chat WHERE agent = ?1 AND person = ?2 AND at >= ?3
               AND (event IS NULL OR event < ?4) ORDER BY id DESC LIMIT ?5",
        )?;
        let chat = stmt.query_map(params![m.agent, m.person, since, m.event, LOOKED_AT], |r| {
            r.get::<_, String>(0)
        })?;
        for text in chat {
            let text = plain(&text?);
            let asks = fits.iter().any(|q| stands_in(&q.text, &text));
            if !asks && stands_in(words, &text) && only_own(&plain(words)) && !of_another(&text) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The words of a question that can say what it is about.
fn about(q: &Asked) -> Vec<String> {
    let text = plain(&format!("{} {}", q.text, q.purpose));
    let words = text.split(' ').filter(|w| w.chars().count() > 2);
    words.map(String::from).collect()
}

fn answer_needs_words(shape: &Shape) -> bool {
    match shape {
        Shape::Row { .. } | Shape::Person | Shape::Id => false,
        Shape::Option(of) | Shape::List(of) => answer_needs_words(of),
        _ => true,
    }
}

fn ids_in<'v>(v: &'v Value, out: &mut Vec<&'v Value>) {
    match v {
        Value::Ref(..) | Value::Person(_) | Value::Id(_) => out.push(v),
        Value::List(all) => all.iter().for_each(|v| ids_in(v, out)),
        Value::Record(all) => all.iter().for_each(|(_, v)| ids_in(v, out)),
        Value::Variant(_, Some(v)) => ids_in(v, out),
        _ => {}
    }
}

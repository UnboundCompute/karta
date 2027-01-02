//! What is told to a person or asked of them: the AI finds the words, and the question waits
//! for its answer in the file.

use rusqlite::params;

use super::frame::Frame;
use super::undo::Undo;
use super::{End, Res, Turn, error};
use crate::ai::{self, Asker, History, Question, Shape};
use crate::program::Asking;
use crate::store::unjson;
use crate::value::Value;
use crate::work::Asked;

impl Turn<'_> {
    /// Leaves the words, or gives the AI call that finds them.
    pub(super) fn words(&mut self, f: &mut Frame, a: &Asking) -> Res<Option<i64>> {
        let people = people(f, a)?;
        let Value::Text(purpose) = f.now.local(a.purpose) else {
            return error("The purpose must be a text");
        };
        let Value::Context(facts) = f.now.local(a.facts) else {
            return error("The program is damaged: the facts are missing");
        };
        let mut lines = Vec::new();
        for (i, fact) in facts.into_iter().enumerate() {
            let name = a.names.get(i).map_or("", |n| n);
            lines.push((name, self.fact_for(f, fact, &people)?));
        }
        let items = match (a.items, lines.pop()) {
            (true, Some((_, Value::List(items)))) => items,
            (_, last) => {
                lines.extend(last);
                Vec::new()
            }
        };
        if a.items && items.is_empty() {
            // Nobody has to say anything about nothing.
            f.push(answered(String::new()));
            return Ok(None);
        }
        let again = f.reason_to_ask().filter(|_| a.answer.is_some());
        if a.exact {
            let shown = lines.iter().map(|(_, v)| v.show());
            let first = again.into_iter().chain([purpose]);
            let all: Vec<String> = first.chain(shown).collect();
            f.push(answered(all.join("\n")));
            return Ok(None);
        }
        let who = self.who()?;
        let mut question = Question::about(&self.task(a, &people, &purpose)?);
        if let [person] = people.as_slice() {
            let of = History {
                agent: who.agent,
                person,
                event: i64::MAX,
                last: self.desk.settings.of(who.kind).chat_context,
                keeper: self.secret_keeper(),
            };
            let chat = ai::history(self.desk, &of)?;
            if !chat.is_empty() {
                question = question.fact(&format!("The chat with {person} so far"), &chat);
            }
        }
        for (name, v) in &lines {
            let is_name = name
                .chars()
                .all(|c| c.is_alphanumeric() || "_. ".contains(c));
            let name = if is_name { name } else { "A fact" };
            question = question.fact(name, &v.show());
        }
        if let Some(why) = again {
            question = question.fact(
                "They answered this already, and must be asked again because",
                &why,
            );
        }
        if !items.is_empty() {
            question = question.fact("The list under your text", &numbered(&items));
        }
        if question.parts.is_empty() {
            question = question.fact("Facts", "none besides what you were told");
        }
        self.spend(question.weight())?;
        let asker = Asker {
            agent: who.agent,
            work: who.work,
            event: who.event,
        };
        Ok(Some(self.desk.ask(asker, &question)?))
    }

    /// Asks for the words that say that nothing came of what a person was told before.
    pub fn words_of_failure(&mut self, person: &str, last: &str) -> Res<Option<i64>> {
        let purpose = "what the last message below was about could not be completed, and it was \
                       taken back, so they should not rely on it. Do not ask anything";
        let mut f = Frame::default();
        let values = [
            Value::Person(person.into()),
            Value::text(purpose),
            Value::Context(vec![Value::text(last)]),
        ];
        for (slot, v) in values.into_iter().enumerate() {
            f.set(slot, v);
        }
        let asking = Asking {
            who: 0,
            whom: String::new(),
            purpose: 1,
            facts: 2,
            names: vec!["The last message".into()],
            exact: false,
            tries: None,
            items: false,
            answer: None,
            send: None,
        };
        self.words(&mut f, &asking)
    }

    /// Sends a message that belongs to no running code.
    pub fn send_plain(&mut self, names: Option<&[String]>, args: Vec<Value>) -> Res<()> {
        self.act(&mut Frame::default(), "send", names, args, false)?;
        Ok(())
    }

    /// What the AI is told to write.
    fn task(&mut self, a: &Asking, people: &[String], purpose: &str) -> Res<String> {
        let who = self.who()?;
        let mut all = String::new();
        if self
            .program
            .agent(who.kind)
            .is_some_and(|p| p.role.is_some())
        {
            // A function does not know the key of its agent, so it is read from the file.
            let (key, start): (String, String) = self
                .desk
                .tx
                .prepare_cached("SELECT key, start FROM karta_agents WHERE id = ?1")?
                .query_row([who.agent], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let f = Frame::new(0, unjson(&key)?, unjson(&start)?);
            all.push_str(&self.role(&f)?.show());
            all.push_str("\n\n");
        }
        let to = match people {
            [one] => one.clone(),
            _ => "several people, each of whom gets the same text".into(),
        };
        let what = if a.answer.is_some() { "ask" } else { "tell" };
        all.push_str(&format!(
            "Write one chat message to {to}. What to {what}: {purpose}\n\
             Use only the facts you are given. Do not invent anything, and promise nothing that \
             is not in them. Write in the language of the chat with them, and if there is none, \
             in the language of this task. Give only the text of the message."
        ));
        if let Some(shape) = &a.answer {
            let of = match (a.items, shape) {
                (true, Shape::List(of)) => of,
                _ => shape,
            };
            let form = of.describe();
            all.push_str(&match a.items {
                true => format!(
                    " It asks for each thing in a numbered list: {form}. The list itself is put \
                     under your text, so do not write it."
                ),
                false => format!(" It must be a question that can be answered with {form}."),
            });
        }
        Ok(all)
    }

    /// The fact as all of these people may see it.
    fn fact_for(&mut self, f: &mut Frame, fact: Value, people: &[String]) -> Res<Value> {
        let mut shown: Option<Value> = None;
        for person in people {
            let v = self.open_for(f, fact.clone(), Some(person))?;
            match &shown {
                Some(first) if *first != v => {
                    return error(format!(
                        "{} and {person} may not see the same of what they are asked about",
                        people[0]
                    ));
                }
                _ => shown = Some(v),
            }
        }
        Ok(shown.unwrap_or(fact))
    }

    /// Sends the question and waits, or waits on for one that is out already.
    pub(super) fn ask_person(&mut self, f: &mut Frame, a: &Asking) -> Res<End> {
        let words = f.pop()?;
        let who = self.who()?;
        let (Some(work), Some(shape)) = (who.work, &a.answer) else {
            return error("Only work and cases can ask a person");
        };
        let text = match words {
            Value::Variant(n, Some(v)) if n == "Answer" => v.show(),
            other => {
                let why = format!(
                    "There is no text for the question: an AI call {}",
                    other.ending()
                );
                return Ok(known(f, "Failed", Value::Text(why)));
            }
        };
        let people = people(f, a)?;
        let mut text = text;
        let mut items = None;
        if a.items
            && let Value::Context(facts) = f.now.local(a.facts)
            && let Some(list @ Value::List(_)) = facts.last()
        {
            let Value::List(list) = self.fact_for(f, list.clone(), &people)? else {
                return error("The program is damaged: the list is missing");
            };
            if list.is_empty() {
                return Ok(known(f, "Done", Value::List(list)));
            }
            text = format!("{}\n\n{}", text.trim_end(), numbered(&list));
            items = Some(list.len());
        }
        let place = f.asks_at();
        if let Some(place) = &place
            && let Some(open) = self.desk.question_at(place)?
        {
            if open.shape == *shape {
                return Ok(End::Ask(open.id));
            }
            self.desk.close_questions(work, None)?;
        }
        let tries = match a.tries.map(|slot| f.now.local(slot)) {
            None => None,
            Some(Value::Int(n)) if n > 0 => Some(n),
            Some(_) => return error("`tries` must be more than 0"),
        };
        let Value::Text(purpose) = f.now.local(a.purpose) else {
            return error("The purpose must be a text");
        };
        let question = Asked {
            id: 0,
            agent: who.agent,
            work,
            place,
            purpose,
            text,
            shape: shape.clone(),
            items,
            exact: a.exact,
            send: a.send.clone(),
            parts: Vec::new(),
            tries,
            changes: f.changes,
            at: self.desk.now,
            talk: 0,
        };
        let id = self.desk.save_question(&question)?;
        let mut why = None;
        let mut sent = false;
        for person in &people {
            let (action, blocked) = self.send_question(f, &question, person, &question.text)?;
            self.changed(f, Undo::Act(action));
            self.desk
                .sent_question(id, person, action, blocked.is_some())?;
            if let Some(flow) = f.flow_id() {
                // What this person should know before the question goes first.
                self.desk.let_go(flow, Some(person))?;
            }
            match blocked {
                Some(v) => why = Some(v),
                None => sent = true,
            }
        }
        f.asked(id);
        match why {
            Some(v) if !sent => {
                let why = format!("The question {}", v.ending());
                self.desk.lost_question(id)?;
                Ok(known(f, "Failed", Value::Text(why)))
            }
            _ => Ok(End::Ask(id)),
        }
    }

    /// Sends a text that belongs to a question. Gives the action, and why it was blocked.
    pub(crate) fn send_question(
        &mut self,
        f: &mut Frame,
        q: &Asked,
        person: &str,
        text: &str,
    ) -> Res<(i64, Option<Value>)> {
        let mut args = vec![Value::Person(person.into()), Value::text(text)];
        let names = q.send.as_ref().map(|(names, more)| {
            args.extend(more.iter().cloned());
            names.as_slice()
        });
        self.act(f, "send", names, args, false)
    }
}

impl crate::work::Desk<'_> {
    /// It reached nobody, and its work knows that already.
    fn lost_question(&self, id: i64) -> Res<()> {
        self.tx
            .prepare_cached(
                "UPDATE karta_questions SET state = 'failed', ended = ?2 WHERE id = ?1",
            )?
            .execute(params![id, self.now])?;
        Ok(())
    }
}

/// The result is there at once.
fn known(f: &mut Frame, name: &str, v: Value) -> End {
    f.push(Value::variant(name, Some(v)));
    End::Again
}

fn answered(text: String) -> Value {
    Value::variant("Answer", Some(Value::Text(text)))
}

fn people(f: &Frame, a: &Asking) -> Res<Vec<String>> {
    let mut all = Vec::new();
    let mut add = |v| match v {
        Value::Person(name) => {
            if !all.contains(&name) {
                all.push(name);
            }
            Ok(())
        }
        _ => error("Only a person can be asked or told something"),
    };
    match f.now.local(a.who) {
        Value::List(items) => items.into_iter().try_for_each(&mut add)?,
        one => add(one)?,
    }
    match all.is_empty() {
        true => error("There is nobody to ask, the group is empty"),
        false => Ok(all),
    }
}

/// The numbers are written by code, so that an answer can name them without doubt.
fn numbered(items: &[Value]) -> String {
    let lines = items.iter().enumerate();
    let lines = lines.map(|(i, v)| format!("{}. {}", i + 1, v.show().replace('\n', "\n   ")));
    lines.collect::<Vec<_>>().join("\n")
}

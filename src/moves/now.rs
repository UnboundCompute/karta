//! What is open for one person, in words for the AI. It is built anew for every round, and
//! says nothing about what others were asked or have said.

use super::Message;
use crate::ai::Shape;
use crate::records::private;
use crate::store::{EngineError, Fault, next_turn};
use crate::turn::{Frame, Turn, Who};
use crate::value::Value;
use crate::work::{Asked, Desk, Flow, TALK_TEXT};

type Res<T> = Result<T, EngineError>;

/// How the note begins, so that code can tell it from what was said.
pub(crate) const HEAD: &str = "Open now, as noted by the program.";

/// How much of the first message of a case is shown.
const FIRST: usize = 200;

impl Desk<'_> {
    /// `keeper`: whoever keeps the stand-ins for the private values of this AI call.
    pub(crate) fn open_now(&self, m: &Message, keeper: i64) -> Res<String> {
        let (flows, open) = (self.flows_for(m)?, self.questions_for(m)?);
        let zone = &self.settings.time_zone;
        let mut text = format!(
            "{HEAD} It is {} (time zone {zone}).\n",
            self.local_time(self.now)
        );
        if flows.is_empty() && open.is_empty() {
            text.push_str("Nothing is open.\n");
        }
        for (i, flow) in flows.iter().enumerate() {
            let about = self.about_flow(m, flow, i == 0)?;
            private::hand_on(self.tx, flow.work, keeper, &about)?;
            text.push_str(&about);
        }
        for q in &open {
            private::hand_on(
                self.tx,
                q.work,
                keeper,
                &format!("{}\n{}", q.purpose, q.text),
            )?;
            text.push_str(&self.about_question(m, q)?);
        }
        if self.quotes_ended(&m.payload, &m.person)? {
            text.push_str("The message quotes a question that is closed already.\n");
        } else if let Some(q) = self.quoted(&m.payload, &m.person, &open)? {
            text.push_str(&format!("The message quotes question {}.\n", q.id));
        }
        Ok(text)
    }

    fn about_flow(&self, m: &Message, flow: &Flow, in_use: bool) -> Res<String> {
        let mut text = format!(
            "- case #{} \"{}\"{}, open since {}",
            flow.id,
            flow.name,
            if in_use { ", the one in use" } else { "" },
            self.local_time(flow.started)
        );
        let waits = self.awaited(flow.id)?;
        if waits.iter().any(|p| *p != m.person) {
            text.push_str(", waits for an answer from someone else");
        }
        if !self.can_cancel(m, &flow.name) {
            text.push_str(", cannot be cancelled");
        }
        let details = self.details_of(flow.id)?;
        let first = match details.is_empty() {
            true => self.first_words(flow)?,
            false => String::new(),
        };
        if !first.is_empty() {
            let short: String = first.chars().take(FIRST).collect();
            text.push_str(&format!(". It began with: {}", short.replace('\n', " ")));
        }
        text.push('\n');
        for (name, v) in details {
            let v = self.in_full(m, v)?;
            text.push_str(&format!("    {name}: {}\n", v.replace('\n', " ")));
        }
        Ok(text)
    }

    /// A detail with the fields of its records, as this person may see them.
    fn in_full(&self, m: &Message, v: Value) -> Res<String> {
        let v = match v {
            Value::Variant(name, None) if name == "None" => return Ok("not given".into()),
            Value::Variant(name, Some(v)) if name == "Some" => *v,
            v => v,
        };
        let who = Who {
            agent: m.agent,
            kind: &m.kind,
            work: None,
            event: Some(m.event),
            turn: next_turn(self.tx)?,
        };
        let mut turn = Turn::new(self, &m.program, self.newest, Some(who));
        match turn.open_ids(&mut Frame::default(), v.clone()) {
            Ok(v) => Ok(v.show()),
            Err(Fault::Engine(e)) => Err(e),
            // It is gone, or not for this person any more.
            Err(Fault::Error(_)) => Ok(v.show()),
        }
    }

    fn about_question(&self, m: &Message, q: &Asked) -> Res<String> {
        let from = match &q.place {
            Some((flow, ..)) => format!(" (from case #{flow})"),
            None => String::new(),
        };
        if q.talk == TALK_TEXT {
            return Ok(format!(
                "- question {}{from}: the case waits for the next message about it. Answer it \
                 with any value, and the case gets the message as it is.\n",
                q.id
            ));
        }
        let form = match (&q.shape, q.items) {
            (Shape::List(of), Some(n)) => format!(
                "a list for the things 1 to {n}, those that the message answers, each as \
                 {{\"number\": 1, \"answer\": ...}} with {}",
                of.describe()
            ),
            (shape, _) => shape.describe(),
        };
        let mut text = format!(
            "- question {}{from}, asked at {}: {}\n  The value is {form}\n",
            q.id,
            self.local_time(q.at),
            q.text.replace('\n', "\n    ")
        );
        if !q.purpose.is_empty() && q.purpose != q.text {
            text.push_str(&format!("  It is about: {}\n", q.purpose));
        }
        if !q.parts.is_empty() {
            let known: Vec<String> = q.parts.iter().map(|(n, _)| n.to_string()).collect();
            text.push_str(&format!("  Answered already: {}\n", known.join(", ")));
        }
        for data in q.shape.rows() {
            let offer = self.as_asker(m, q, |turn| turn.offer_of(data, &m.person))?;
            text.push_str(&offer.unwrap_or_default());
        }
        Ok(text)
    }
}

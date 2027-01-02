//! What is open for one person, in words for the AI. It is built anew for every round, and
//! says nothing about what others were asked or have said.

use super::Message;
use crate::ai::Shape;
use crate::records::private;
use crate::store::EngineError;
use crate::work::{Asked, Desk, Flow, TALK_TEXT};

type Res<T> = Result<T, EngineError>;

/// How much of the first message of a case is shown.
const FIRST: usize = 200;

impl Desk<'_> {
    /// `keeper`: whoever keeps the stand-ins for the private values of this AI call.
    pub(crate) fn open_now(&self, m: &Message, keeper: i64) -> Res<String> {
        let (flows, open) = (self.flows_for(m)?, self.questions_for(m)?);
        let zone = &self.settings.time_zone;
        let mut text = format!(
            "Open now, as noted by the program. It is {} (time zone {zone}).\n",
            self.local_time(self.now)
        );
        if flows.is_empty() && open.is_empty() {
            text.push_str("Nothing is open.\n");
        }
        for (i, flow) in flows.iter().enumerate() {
            let first = self.first_words(flow)?;
            private::hand_on(self.tx, flow.work, keeper, &first)?;
            text.push_str(&self.about_flow(m, flow, i == 0, &first)?);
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

    fn about_flow(&self, m: &Message, flow: &Flow, in_use: bool, first: &str) -> Res<String> {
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
        if !first.is_empty() {
            let short: String = first.chars().take(FIRST).collect();
            text.push_str(&format!(". It began with: {}", short.replace('\n', " ")));
        }
        text.push('\n');
        Ok(text)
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

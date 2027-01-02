//! Who may see which record, and what is shown of it.

use rusqlite::OptionalExtension;

use super::frame::Frame;
use super::{Res, Turn, Who, error};
use crate::program::{DataDef, FIRST_SLOT, SeenBy};
use crate::records::private;
use crate::records::table::Row;
use crate::store::Fault;
use crate::value::{RowId, Value};

/// A record inside a record is shown with its fields, and one further inside only by name.
const INSIDE: usize = 2;
/// Code outside of Karta cannot look anything up, so it gets more.
const FAR: usize = 5;

/// Who gets to see something, and whether with the ids of the records.
#[derive(Clone, Copy)]
struct To<'p> {
    person: Option<&'p str>,
    ids: bool,
    /// How many records inside each other are shown.
    inside: usize,
}

impl<'a> Turn<'a> {
    /// The person for whom this code runs. Rules and code that nobody has asked for run for
    /// no one, and see everything.
    pub(super) fn viewer(&mut self) -> Res<Option<String>> {
        if let Some(known) = &self.viewer {
            return Ok(known.clone());
        }
        let sender: Option<String> = match self.who.and_then(|w| w.event) {
            Some(event) => self
                .desk
                .tx
                // A service is no person. Its events have come with a signature instead.
                .prepare_cached(
                    "SELECT CASE WHEN kind <> 'Message' AND sender LIKE 'the webhook /%' THEN ''
                       ELSE sender END FROM karta_events WHERE seq = ?1",
                )?
                .query_row([event], |r| r.get(0))
                .optional()?,
            None => None,
        };
        let person = sender.filter(|s| !s.is_empty());
        self.viewer = Some(person.clone());
        Ok(person)
    }

    /// May this person see the record? Without a person there is no limit.
    pub(super) fn sees(&mut self, def: &DataDef, row: &Row, person: Option<&str>) -> Res<bool> {
        let (Some(seen), Some(person)) = (&def.more.seen, person) else {
            return Ok(true);
        };
        for item in seen {
            let fits = match &item.who {
                SeenBy::All => true,
                SeenBy::Field(i) => row.values.get(*i).is_some_and(|v| names(v, person)),
                SeenBy::Group(group) => self.desk.settings.in_group(group, person),
            };
            if !fits {
                continue;
            }
            let Some(cond) = &item.cond else {
                return Ok(true);
            };
            // The condition belongs to the newest program, and is no reading by the person.
            let who = self.who.map(|w| Who {
                work: None,
                event: None,
                ..w
            });
            let mut turn = Turn::new(self.desk, self.newest, self.newest, who);
            let mut frame = Frame::new(cond.slots, Value::Unit, Value::Unit);
            for (i, v) in row.values.iter().enumerate() {
                frame.set(FIRST_SLOT + i, v.clone());
            }
            // The time and the steps are those of this turn.
            std::mem::swap(&mut turn.clock, &mut self.clock);
            let ok = turn.test(cond, &mut frame);
            std::mem::swap(&mut turn.clock, &mut self.clock);
            if ok? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The registry of private values for the code that runs now.
    pub(super) fn secret_keeper(&self) -> Option<i64> {
        let who = self.who?;
        who.work.or_else(|| who.event.map(|e| -e))
    }

    pub(super) fn note_private(&self, def: &DataDef, field: usize, v: &Value) -> Res<()> {
        let Some(work) = self.secret_keeper().filter(|_| def.is_hidden(field)) else {
            return Ok(());
        };
        let v = match v {
            Value::Variant(_, Some(v)) => v,
            Value::Variant(_, None) => return Ok(()),
            v => v,
        };
        private::note(self.desk.tx, work, &def.fields[field].0, &v.show())?;
        Ok(())
    }

    /// Puts the records themselves in the place of the values that point to them, and the
    /// words for a time in the place of the time. Only for what is read as a text.
    pub(super) fn open(&mut self, f: &mut Frame, v: Value) -> Res<Value> {
        let person = self.viewer()?;
        self.open_for(f, v, person.as_deref())
    }

    /// The same with the id of each record, for the AI and for code outside, which give a
    /// record back by its id.
    pub(crate) fn open_ids(&mut self, f: &mut Frame, v: Value) -> Res<Value> {
        let person = self.viewer()?;
        let v = self.opened(f, v, person.as_deref(), true, INSIDE)?;
        Ok(self.desk.local(v))
    }

    /// The records for the inputs of an action, where a time stays a time.
    pub(super) fn open_far(&mut self, f: &mut Frame, v: Value) -> Res<Value> {
        let person = self.viewer()?;
        self.opened(f, v, person.as_deref(), true, FAR)
    }

    /// What is said of a record that is not there.
    pub(crate) fn not_there(&self, data: &str, id: &RowId) -> Res<Fault> {
        let short = self.def(data)?.short();
        Ok(Fault::Error(format!(
            "There is no `{short}` with the id {id}"
        )))
    }

    /// Fails unless every record in this value is there, for the one for whom this runs. The
    /// AI gave the ids, so it may be told, but not whether a hidden record exists.
    pub(crate) fn check_refs(&mut self, v: &Value) -> Res<()> {
        match v {
            Value::Ref(data, id) => match self.follow(data, id) {
                Err(Fault::Error(_)) => Err(self.not_there(data, id)?),
                other => other.map(drop),
            },
            Value::List(items) => items.iter().try_for_each(|v| self.check_refs(v)),
            Value::Record(all) => all.iter().try_for_each(|(_, v)| self.check_refs(v)),
            Value::Variant(_, Some(v)) => self.check_refs(v),
            _ => Ok(()),
        }
    }

    /// The same, as this person may see it. A list leaves out what they may not see. A single
    /// record that they may not see is an error.
    pub fn open_for(&mut self, f: &mut Frame, v: Value, person: Option<&str>) -> Res<Value> {
        let v = self.opened(f, v, person, false, INSIDE)?;
        Ok(self.desk.local(v))
    }

    fn opened(
        &mut self,
        f: &mut Frame,
        v: Value,
        person: Option<&str>,
        ids: bool,
        inside: usize,
    ) -> Res<Value> {
        let to = To {
            person,
            ids,
            inside,
        };
        match self.shown(f, v, to, 0)? {
            Some(v) => self.checked(v),
            None => error(match person {
                Some(p) => format!("`{p}` may not see this record"),
                None => "This record cannot be shown".into(),
            }),
        }
    }

    fn shown(&mut self, f: &mut Frame, v: Value, to: To, depth: usize) -> Res<Option<Value>> {
        Ok(Some(match v {
            Value::Ref(data, id) if depth < to.inside => {
                // This also fails if the record is gone, or hidden from who this runs for.
                let def = self.def(&data)?;
                let row = match self.follow(&data, &id) {
                    Ok((_, row)) => row,
                    Err(Fault::Error(_)) if depth > 0 => {
                        return Ok(Some(Value::Ref(data, id)));
                    }
                    Err(e) => return Err(e),
                };
                if !self.sees(def, &row, to.person)? {
                    return Ok((depth > 0).then_some(Value::Ref(data, id)));
                }
                let mut fields = Vec::new();
                if to.ids && def.field("id").is_none() {
                    fields.extend(row.always("id").map(|v| ("id".into(), v)));
                }
                for (i, v) in row.values.into_iter().enumerate() {
                    self.note_private(def, i, &v)?;
                    self.mark(f, def, &id, &def.fields[i].0)?;
                    let v = match self.shown(f, v.clone(), to, depth + 1)? {
                        Some(v) => v,
                        None => v,
                    };
                    // `phone: 123` reads better than `phone: Some(123)`.
                    let v = match v {
                        Value::Variant(n, Some(v)) if n == "Some" => *v,
                        v => v,
                    };
                    fields.push((def.fields[i].0.clone(), v));
                }
                Value::Record(fields)
            }
            Value::List(items) => {
                let mut out = Vec::new();
                for v in items {
                    out.extend(self.shown(f, v, to, depth)?);
                }
                Value::List(out)
            }
            Value::Context(items) => {
                let mut out = Vec::new();
                for v in items {
                    match self.shown(f, v, to, depth)? {
                        Some(v) => out.push(v),
                        None => return Ok(None),
                    }
                }
                Value::Context(out)
            }
            Value::Variant(n, Some(v)) => match self.shown(f, *v, to, depth)? {
                Some(v) => Value::Variant(n, Some(Box::new(v))),
                None => return Ok(None),
            },
            Value::Record(fields) => {
                let mut out = Vec::new();
                for (n, v) in fields {
                    match self.shown(f, v, to, depth)? {
                        Some(v) => out.push((n, v)),
                        None => return Ok(None),
                    }
                }
                Value::Record(out)
            }
            other => other,
        }))
    }
}

/// Is this person in the field, alone or among others?
pub(super) fn names(v: &Value, person: &str) -> bool {
    match v {
        Value::Person(p) => p == person,
        Value::List(items) => items.iter().any(|v| names(v, person)),
        Value::Variant(_, Some(v)) => names(v, person),
        _ => false,
    }
}

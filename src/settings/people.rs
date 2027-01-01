//! Who is who: the people and groups of the file.

use std::collections::BTreeMap;

use super::Settings;
use crate::store::Fault;
use crate::value::Value;

impl Settings {
    /// Who has this ID in a service.
    pub fn person_of(&self, service: &str, id: &str) -> Option<&str> {
        let has = |ids: &BTreeMap<String, Vec<String>>| {
            ids.get(service)
                .is_some_and(|all| all.iter().any(|i| i == id))
        };
        let mut people = self.people.iter();
        people.find(|(_, ids)| has(ids)).map(|(name, _)| &**name)
    }

    /// The person with this id in a service. Somebody who is not in the file is named after
    /// both, so that they are never taken for a person who is.
    pub fn person_in(&self, service: &str, id: &str) -> String {
        match self.person_of(service, id) {
            Some(name) => name.into(),
            None => format!("{service}:{id}"),
        }
    }

    /// The way back from `person_in`.
    pub fn id_in(&self, service: &str, person: &str) -> Result<String, Fault> {
        let known = self.people.get(person).and_then(|ids| ids.get(service));
        if let Some(id) = known.and_then(|all| all.first()) {
            return Ok(id.clone());
        }
        let own = person
            .strip_prefix(service)
            .and_then(|p| p.strip_prefix(':'));
        own.map(Into::into).ok_or_else(|| {
            Fault::Error(format!(
                "`{person}` has no id in `{service}`. Add it under `people` in config.yaml"
            ))
        })
    }

    /// The people of a group, as the program sees them.
    pub fn group(&self, name: &str) -> Option<Value> {
        let people = self.groups.get(name)?;
        Some(Value::List(
            people.iter().cloned().map(Value::Person).collect(),
        ))
    }

    /// Is this person in that group? Nobody is in a group that is not there.
    pub fn in_group(&self, group: &str, person: &str) -> bool {
        let people = self.groups.get(group);
        people.is_some_and(|all| all.iter().any(|p| p == person))
    }
}

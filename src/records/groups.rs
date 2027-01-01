//! Who belongs to which group.

use std::collections::BTreeMap;

/// The groups that `seen by` can name, with the people in each. Filled in by whoever starts
/// the engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Groups(BTreeMap<String, Vec<String>>);

impl Groups {
    pub fn new(groups: impl IntoIterator<Item = (String, Vec<String>)>) -> Groups {
        Groups(groups.into_iter().collect())
    }

    /// Is this person in that group? Nobody is in a group that is not there.
    pub fn has(&self, group: &str, person: &str) -> bool {
        self.0
            .get(group)
            .is_some_and(|people| people.iter().any(|p| p == person))
    }

    pub fn is_group(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }
}

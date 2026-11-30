//! What a scan records about which added packages are explicit (spec
//! § 4.4, "explicit on every host").
//!
//! `decide_host` reads it for the `installed_with` rule, and the fleet
//! merge reads each host's to count where a package is explicit and to
//! record what each host contributes for it. One definition serves both,
//! so a fleet of one host reads what that host's scan read.

use std::collections::{BTreeSet, HashMap, HashSet};

use crate::types::rpm::RpmSection;

/// A scan's leaf facts: which added packages are explicit, and the leaves
/// that pull in each dependency.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LeafFacts<'a> {
    /// `leaf_packages`, less any package another leaf's tree names and
    /// that is not a tree key itself: it was pulled in, so not a leaf.
    pub explicit: HashSet<&'a str>,
    /// Each dependency's leaves, by `name.arch`, sorted.
    pub parents: HashMap<&'a str, BTreeSet<String>>,
}

impl LeafFacts<'_> {
    /// Whether the package `id` (`name.arch`) is explicit.
    pub fn is_explicit(&self, id: &str) -> bool {
        self.explicit.contains(id)
    }

    /// The leaves whose recorded dependencies name `id`, sorted.
    pub fn parents_of(&self, id: &str) -> Vec<String> {
        self.parents
            .get(id)
            .map(|p| p.iter().cloned().collect())
            .unwrap_or_default()
    }
}

/// The scan's leaf facts, or `None` when it has no leaf data
/// (`leaf_packages` absent): such a scan records no explicit fact.
pub fn leaf_facts(rpm: &RpmSection) -> Option<LeafFacts<'_>> {
    let listed = rpm.leaf_packages.as_ref()?;
    let mut parents: HashMap<&str, BTreeSet<String>> = HashMap::new();
    if let Some(tree) = rpm.leaf_dep_tree.as_object() {
        for (leaf, deps) in tree {
            for dep in deps
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|d| d.as_str())
            {
                parents.entry(dep).or_default().insert(leaf.clone());
            }
        }
    }
    let tree_keys = rpm.leaf_dep_tree.as_object();
    let explicit = listed
        .iter()
        .map(String::as_str)
        .filter(|id| {
            !parents.contains_key(id) || tree_keys.is_some_and(|keys| keys.contains_key(*id))
        })
        .collect();
    Some(LeafFacts { explicit, parents })
}

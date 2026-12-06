//! Labelled held-check matches and signal observations for one role's run.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckMatch {
    pub actor: u64,
    pub session: u64,
    pub tick: u64,
    pub serials: Vec<u64>,
}

/// The caller retains labelled held-check matches and signal observations.
#[derive(Clone, Debug, Default)]
pub struct CheckContext {
    labels: BTreeMap<String, CheckMatch>,
    signals: BTreeSet<String>,
}

impl CheckContext {
    pub fn record(
        &mut self,
        label: impl Into<String>,
        actor: u64,
        session: u64,
        tick: u64,
        serials: Vec<u64>,
    ) {
        self.labels.insert(
            label.into(),
            CheckMatch {
                actor,
                session,
                tick,
                serials,
            },
        );
    }

    pub fn label(&self, label: &str) -> Option<&CheckMatch> {
        self.labels.get(label)
    }

    pub fn signal(&mut self, name: impl Into<String>) {
        self.signals.insert(name.into());
    }

    pub fn has_signal(&self, name: &str) -> bool {
        self.signals.contains(name)
    }
}

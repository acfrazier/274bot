use crate::operations::OperationId;

/// A settled settings write (or sync) that needs the operator to choose
/// whether its affected scripts should restart.
#[derive(Debug, PartialEq, Eq)]
pub struct RestartPrompt {
    op: OperationId,
    pub(super) targets: Vec<RestartTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::scripts) struct RestartTarget {
    pub(in crate::scripts) profile: String,
    pub(in crate::scripts) selection: script::ScriptSel,
    card_name: String,
    pub(in crate::scripts) generation: u64,
}

impl RestartPrompt {
    pub fn operation(&self) -> OperationId {
        self.op
    }

    pub fn profiles(&self) -> impl ExactSizeIterator<Item = &String> {
        self.targets.iter().map(|target| &target.profile)
    }

    pub(in crate::scripts) fn targets(&self) -> &[RestartTarget] {
        &self.targets
    }

    pub fn summary(&self) -> String {
        let mut groups: Vec<(&script::ScriptSel, &str, Vec<&str>)> = Vec::new();
        for target in &self.targets {
            let group = groups.iter().position(|(selection, card_name, _)| {
                *selection == &target.selection && *card_name == target.card_name.as_str()
            });
            if let Some(index) = group {
                groups[index].2.push(&target.profile);
            } else {
                groups.push((
                    &target.selection,
                    target.card_name.as_str(),
                    vec![target.profile.as_str()],
                ));
            }
        }
        let restarts = groups
            .iter()
            .map(|(_, card_name, profiles)| format!("{card_name} on {}", profiles.join(", ")))
            .collect::<Vec<_>>()
            .join("; restart ");
        format!("Restart {restarts} to apply the new settings?")
    }

    pub(super) fn new(
        op: OperationId,
        selection: script::ScriptSel,
        card_name: String,
        mut profiles: Vec<String>,
    ) -> Option<Self> {
        profiles.sort();
        profiles.dedup();
        let targets = profiles
            .into_iter()
            .map(|profile| RestartTarget {
                profile,
                selection: selection.clone(),
                card_name: card_name.clone(),
                generation: 0,
            })
            .collect::<Vec<_>>();
        (!targets.is_empty()).then_some(Self { op, targets })
    }

    pub(super) fn merge(&mut self, newer: Self) {
        self.op = newer.op;
        for target in newer.targets {
            match self
                .targets
                .binary_search_by(|current| current.profile.cmp(&target.profile))
            {
                Ok(index) => self.targets[index] = target,
                Err(index) => self.targets.insert(index, target),
            }
        }
    }
}

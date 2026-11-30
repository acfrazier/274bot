use super::*;

/// A green quest-list row is an observable proof of a script varp threshold
/// only when exactly one journal-colour call owns that row and its complete
/// value is at least the transport's required value. A shared row (Shield of
/// Arrav's two gang progress varps, for example) proves neither varp.
pub(super) struct JournalLinks {
    by_varp: HashMap<String, (String, i32)>,
    constants: HashMap<String, i32>,
}

impl JournalLinks {
    pub(super) fn from_content(content_root: &Path) -> Self {
        let constants = script_constants(content_root);
        let journal = fs::read_to_string(content_root.join("scripts/general/scripts/quests.rs2"))
            .unwrap_or_default();
        let interface =
            fs::read_to_string(content_root.join("scripts/player/interfaces/questlist.if"))
                .unwrap_or_default();
        // A green row means progress >= the call's completion argument: the
        // colour helper is modelled by name. Without exactly one declaration
        // of it under `scripts` there is no proof.
        let mut helpers = 0;
        visit_rs2(&content_root.join("scripts"), &mut |text| {
            helpers += proc_bodies(text, "send_quest_progress_colour").len();
        });
        if !declared_once("[proc,send_quest_progress_colour]", helpers) {
            return Self {
                by_varp: HashMap::new(),
                constants,
            };
        }
        let mut names = HashMap::new();
        let mut row = None;
        for line in interface.lines().map(str::trim) {
            if let Some(name) = config_header(line) {
                row = Some(name);
            } else if let (Some(row), Some(name)) = (row, line.strip_prefix("text=")) {
                if !name.trim().is_empty() {
                    names.insert(row.to_string(), name.trim().to_string());
                }
            }
        }
        let mut links = Vec::new();
        let mut row_uses = HashMap::<String, usize>::new();
        let mut varp_uses = HashMap::<String, usize>::new();
        for line in journal.lines() {
            let Some(args) = line
                .trim()
                .strip_prefix("~send_quest_progress_colour(")
                .and_then(|line| line.strip_suffix(");"))
            else {
                continue;
            };
            let mut args = args.split(',').map(str::trim);
            let Some(row) = args.next().and_then(|arg| arg.strip_prefix("questlist:")) else {
                continue;
            };
            *row_uses.entry(row.to_string()).or_default() += 1;
            let (Some(varp), Some(complete), None) = (
                args.next().and_then(|arg| arg.strip_prefix('%')),
                args.next().and_then(|arg| arg.strip_prefix('^')),
                args.next(),
            ) else {
                continue;
            };
            *varp_uses.entry(varp.to_string()).or_default() += 1;
            links.push((row, varp, complete));
        }
        let mut by_varp = HashMap::new();
        for (row, varp, complete) in links {
            if row_uses.get(row) != Some(&1) || varp_uses.get(varp) != Some(&1) {
                continue;
            }
            if let (Some(name), Some(&complete)) = (names.get(row), constants.get(complete)) {
                by_varp.insert(varp.to_string(), (name.clone(), complete));
            }
        }
        Self { by_varp, constants }
    }

    pub(super) fn constant(&self, name: &str) -> Option<i32> {
        self.constants.get(name).copied()
    }

    pub(super) fn completed_name(&self, varp: &str, min: i32) -> Option<&str> {
        let (name, complete) = self.by_varp.get(varp)?;
        (*complete >= min).then_some(name.as_str())
    }
}

/// Read `scripts/**/*.varp` declarations, excluding the historical
/// `_unpack` snapshots. Absence of a definition or `transmit=yes` means the
/// server does not send that varp to the live client.
fn transmitted_varps(content_root: &Path) -> HashSet<i32> {
    let ids = varp_ids_by_name(content_root);
    let mut definitions = HashMap::<String, bool>::new();
    let mut pending = vec![content_root.join("scripts")];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path.file_name().is_some_and(|name| name != "_unpack") {
                    pending.push(path);
                }
            } else if path
                .extension()
                .is_some_and(|extension| extension == "varp")
            {
                let Ok(text) = fs::read_to_string(path) else {
                    continue;
                };
                let mut current = None;
                let mut transmitted = false;
                for line in text.lines().map(str::trim) {
                    if let Some(name) = config_header(line) {
                        if let Some(prev) = current.replace(name) {
                            definitions
                                .entry(prev.to_string())
                                .and_modify(|value| *value &= transmitted)
                                .or_insert(transmitted);
                        }
                        transmitted = false;
                    } else if line == "transmit=yes" {
                        transmitted = true;
                    }
                }
                if let Some(prev) = current {
                    definitions
                        .entry(prev.to_string())
                        .and_modify(|value| *value &= transmitted)
                        .or_insert(transmitted);
                }
            }
        }
    }
    definitions
        .into_iter()
        .filter_map(|(name, yes)| yes.then(|| ids.get(&name).copied()).flatten())
        .collect()
}

#[derive(Debug, Default)]
pub(crate) struct VarpGateAudit {
    pub(crate) converted: usize,
    pub(crate) omitted: HashMap<i32, usize>,
    /// Ephemeral source-path witnesses, bound to every final edge field.
    /// These are not pack data and cannot authorize a modified/foreign edge.
    member_paths: Vec<TransportEdge>,
}

impl VarpGateAudit {
    pub(super) fn record_member_path(&mut self, edge: &TransportEdge) {
        self.member_paths.push(edge.clone());
    }

    pub(super) fn proves_member_path(&self, edge: &TransportEdge) -> bool {
        self.member_paths.iter().any(|proven| proven == edge)
    }
}

/// Shared source facts for transport producers. Resolve each gated edge
/// before it enters the graph: a non-transmitted varp must have a unique
/// completed-journal implication, otherwise the producer omits the edge.
pub(super) struct ObservableGates {
    transmitted: HashSet<i32>,
    names_by_id: HashMap<i32, String>,
    journal: JournalLinks,
    stage_windows: HashMap<i32, api::selected::StageWindow>,
    signal_windows: HashMap<i32, api::selected::StageWindow>,
    completion_domains: HashMap<String, (String, Vec<api::selected::InclusiveRange>)>,
}

fn inclusive_range_contains(
    outer: api::selected::InclusiveRange,
    inner: api::selected::InclusiveRange,
) -> bool {
    outer.min.unwrap_or(i32::MIN) <= inner.min.unwrap_or(i32::MIN)
        && outer.max.unwrap_or(i32::MAX) >= inner.max.unwrap_or(i32::MAX)
}

impl ObservableGates {
    pub(super) fn from_content(content_root: &Path, quests: Option<&QuestSource<'_>>) -> Self {
        Self {
            transmitted: transmitted_varps(content_root),
            names_by_id: varp_ids_by_name(content_root)
                .into_iter()
                .map(|(name, id)| (id, name))
                .collect(),
            journal: JournalLinks::from_content(content_root),
            stage_windows: quests
                .into_iter()
                .flat_map(|quests| &quests.facts.rows)
                .filter_map(|row| {
                    let domain = row.stage_domain?;
                    let (Some(min), Some(max)) = (domain.min, domain.max) else {
                        return None;
                    };
                    (row.colour_authoritative
                        && row.transmission == api::game_data::Transmission::NotTransmitted
                        && !row.varp.is_empty()
                        && row.varp_id >= 0
                        && row.complete > 0
                        && min == 0
                        && max >= row.complete)
                        .then(|| {
                            (
                                row.varp_id,
                                api::selected::StageWindow {
                                    quest: api::selected::FactKey::new(&row.id),
                                    signal: api::selected::FactKey::new(&row.varp),
                                    values: domain,
                                },
                            )
                        })
                })
                .collect(),
            signal_windows: quests
                .into_iter()
                .flat_map(|quests| &quests.facts.rows)
                .filter_map(|row| {
                    let domain = row.stage_domain?;
                    let (Some(min), Some(max)) = (domain.min, domain.max) else {
                        return None;
                    };
                    (!row.colour_authoritative
                        && row.transmission == api::game_data::Transmission::NotTransmitted
                        && !row.varp.is_empty()
                        && row.varp_id >= 0
                        && row.complete > 0
                        && min == 0
                        && max >= row.complete)
                        .then(|| {
                            (
                                row.varp_id,
                                api::selected::StageWindow {
                                    quest: api::selected::FactKey::new(&row.id),
                                    signal: api::selected::FactKey::new(&row.varp),
                                    values: domain,
                                },
                            )
                        })
                })
                .collect(),
            completion_domains: quests
                .into_iter()
                .flat_map(|quests| &quests.facts.rows)
                .filter_map(|row| {
                    let completion = row.completion_domain.as_ref()?;
                    (row.transmission == api::game_data::Transmission::NotTransmitted
                        && !row.varp.is_empty()
                        && !completion.is_empty()
                        && row.varp_id >= 0
                        && row.complete > 0)
                        .then(|| (row.id.clone(), (row.varp.clone(), completion.clone())))
                })
                .collect(),
        }
    }
    pub(super) fn completed_quest_name(
        &self,
        varp: &str,
        completion_constant: &str,
    ) -> Option<&str> {
        let completion = self.journal.constant(completion_constant)?;
        self.journal.completed_name(varp, completion)
    }

    pub(super) fn stage_window(&self, varp_id: i32) -> Option<&api::selected::StageWindow> {
        self.stage_windows.get(&varp_id)
    }

    /// Return a content-bounded signal even when its journal colour is shared.
    pub(super) fn signal_window(&self, varp_id: i32) -> Option<&api::selected::StageWindow> {
        self.stage_window(varp_id)
            .or_else(|| self.signal_windows.get(&varp_id))
    }

    fn window_gate(&self, window: api::selected::StageWindow) -> api::selected::QuestGate {
        let Some((signal, domains)) = self.completion_domains.get(window.quest.0.as_ref()) else {
            return api::selected::QuestGate::Window(window);
        };
        if signal != window.signal.0.as_ref()
            || domains.is_empty()
            || !domains
                .iter()
                .all(|domain| inclusive_range_contains(window.values, *domain))
        {
            return api::selected::QuestGate::Window(window);
        }
        api::selected::QuestGate::WindowOrComplete(window)
    }

    pub(super) fn admit_edge(
        &self,
        graph: &mut TransportGraph,
        mut edge: TransportEdge,
        audit: &mut VarpGateAudit,
    ) -> bool {
        if edge.varp_req.is_empty() {
            graph.edges.push(edge);
            return true;
        }
        let mut proofs = Vec::new();
        let mut windows = Vec::new();
        for &(id, min) in &edge.varp_req {
            if self.transmitted.contains(&id) {
                continue;
            }
            if let Some(window) = self.stage_windows.get(&id) {
                let mut window = window.clone();
                let max = window.values.max.expect("prepared bounded domain");
                if min > max {
                    *audit.omitted.entry(id).or_default() += 1;
                    return false;
                }
                window.values.min = Some(min.max(0));
                windows.push(self.window_gate(window));
                continue;
            }
            let name = self
                .names_by_id
                .get(&id)
                .and_then(|varp| self.journal.completed_name(varp, min));
            let Some(name) = name else {
                *audit.omitted.entry(id).or_default() += 1;
                return false;
            };
            proofs.push(name);
        }
        if !windows.is_empty() {
            let mut gates = edge
                .quest_gates
                .take()
                .map_or_else(Vec::new, |existing| existing.gates().to_vec());
            gates.extend(windows);
            edge.quest_gates = Some(
                nav_planner::quest_gates::QuestGates::new(gates)
                    .expect("prepared nonempty quest-window gates"),
            );
        }
        audit.converted += proofs.len();
        edge.quest_req.extend(proofs.into_iter().map(str::to_owned));
        edge.varp_req
            .retain(|(id, _)| self.transmitted.contains(id));
        graph.edges.push(edge);
        true
    }
}

/// Independent pack-boundary assertion on the graph the producers emitted.
/// A new producer that bypasses [`ObservableGates::admit_edge`] cannot put
/// an untransmitted varp into a release pack unnoticed.
pub(crate) fn assert_transmitted_varp_reqs(content_root: &Path, graph: &TransportGraph) {
    let transmitted = transmitted_varps(content_root);
    for edge in graph.edges.iter().chain(&graph.teleports) {
        for (id, _) in &edge.varp_req {
            assert!(
                transmitted.contains(id),
                "producer emitted non-transmitted varp {id} on {:?} loc {}",
                edge.kind,
                edge.loc_id
            );
        }
    }
}

#[cfg(test)]
mod completion_tests {
    use super::*;
    use api::selected::{FactKey, InclusiveRange, QuestGate, StageWindow};

    #[test]
    fn completion_proof_requires_every_content_value_inside_the_window() {
        let window = StageWindow {
            quest: FactKey::new("quest"),
            signal: FactKey::new("progress"),
            values: InclusiveRange {
                min: Some(10),
                max: Some(90),
            },
        };
        for (signal, values, sufficient) in [
            ("progress", vec![80, 90], true),
            ("progress", vec![80, 9], false),
            ("progress", vec![80, 91], false),
            ("different", vec![80], false),
        ] {
            let gates = ObservableGates {
                transmitted: HashSet::new(),
                names_by_id: HashMap::new(),
                journal: JournalLinks {
                    by_varp: HashMap::new(),
                    constants: HashMap::new(),
                },
                stage_windows: HashMap::new(),
                signal_windows: HashMap::new(),
                completion_domains: HashMap::from([(
                    "quest".to_owned(),
                    (
                        signal.to_owned(),
                        values
                            .into_iter()
                            .map(|value| InclusiveRange {
                                min: Some(value),
                                max: Some(value),
                            })
                            .collect(),
                    ),
                )]),
            };
            assert_eq!(
                gates.window_gate(window.clone()),
                if sufficient {
                    QuestGate::WindowOrComplete(window.clone())
                } else {
                    QuestGate::Window(window.clone())
                },
            );
        }
    }
}

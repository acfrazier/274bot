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
        if !Self::colour_helper_declared_once(content_root) {
            return Self {
                by_varp: HashMap::new(),
                constants,
            };
        }
        let journal = fs::read_to_string(content_root.join("scripts/general/scripts/quests.rs2"))
            .unwrap_or_default();
        let interface =
            fs::read_to_string(content_root.join("scripts/player/interfaces/questlist.if"))
                .unwrap_or_default();
        let names = Self::questlist_row_names(&interface);
        let by_varp = Self::unique_colour_links(&journal, &names, &constants);
        Self { by_varp, constants }
    }

    /// Whether the `send_quest_progress_colour` helper is declared exactly once
    /// under `scripts`.
    fn colour_helper_declared_once(content_root: &Path) -> bool {
        let mut helpers = 0;
        visit_rs2(&content_root.join("scripts"), &mut |text| {
            helpers += proc_bodies(text, "send_quest_progress_colour").len();
        });
        declared_once("[proc,send_quest_progress_colour]", helpers)
    }

    /// Quest-list row → its displayed name, from each `[<row>]` block's `text=`.
    fn questlist_row_names(interface: &str) -> HashMap<String, String> {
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
        names
    }

    /// The varp links a row proves: a row and a varp each owned by exactly one
    /// colour call, whose completion constant resolves and whose row is named.
    fn unique_colour_links(
        journal: &str,
        names: &HashMap<String, String>,
        constants: &HashMap<String, i32>,
    ) -> HashMap<String, (String, i32)> {
        let mut row_uses: HashMap<&str, usize> = HashMap::new();
        let mut varp_uses: HashMap<&str, usize> = HashMap::new();
        let mut links = Vec::new();
        for line in journal.lines() {
            let Some((row, link)) = Self::colour_call(line) else {
                continue;
            };
            *row_uses.entry(row).or_default() += 1;
            let Some((varp, complete)) = link else {
                continue;
            };
            *varp_uses.entry(varp).or_default() += 1;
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
        by_varp
    }

    /// One `~send_quest_progress_colour(questlist:<row>, %<varp>, ^<complete>)`
    /// line → its row and, when the varp and completion arguments are well
    /// formed, `(varp, complete)`.
    fn colour_call(line: &str) -> Option<(&str, Option<(&str, &str)>)> {
        let args = line
            .trim()
            .strip_prefix("~send_quest_progress_colour(")?
            .strip_suffix(");")?;
        let mut args = args.split(',').map(str::trim);
        let row = args.next()?.strip_prefix("questlist:")?;
        let link = match (
            args.next().and_then(|arg| arg.strip_prefix('%')),
            args.next().and_then(|arg| arg.strip_prefix('^')),
            args.next(),
        ) {
            (Some(varp), Some(complete), None) => Some((varp, complete)),
            _ => None,
        };
        Some((row, link))
    }

    pub(super) fn constant(&self, name: &str) -> Option<i32> {
        self.constants.get(name).copied()
    }

    pub(super) fn completed_name(&self, varp: &str, min: i32) -> Option<&str> {
        let (name, complete) = self.by_varp.get(varp)?;
        (*complete >= min).then_some(name.as_str())
    }
}

/// Read `scripts/**/*.varp` declarations: `_unpack` snapshots provide base
/// defaults that non-`_unpack` script definitions override. Absence of a
/// definition or `transmit=yes` means the server does not send that varp to the
/// live client.
fn transmitted_varps(content_root: &Path) -> HashSet<i32> {
    let ids = varp_ids_by_name(content_root);
    let (unpack_files, script_files) = varp_source_files(content_root);
    let mut definitions = HashMap::<String, bool>::new();
    for path in unpack_files {
        if let Ok(text) = fs::read_to_string(path) {
            scan_varp_definitions(&text, &mut definitions);
        }
    }
    let mut script_definitions = HashMap::<String, bool>::new();
    for path in script_files {
        if let Ok(text) = fs::read_to_string(path) {
            scan_varp_definitions(&text, &mut script_definitions);
        }
    }
    definitions.extend(script_definitions);
    definitions
        .into_iter()
        .filter_map(|(name, yes)| yes.then_some(ids.get(&name).copied()).flatten())
        .collect()
}

/// Every `.varp` file under `scripts`, partitioned into `(unpack_files, script_files)`.
fn varp_source_files(content_root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut unpack_files = Vec::new();
    let mut script_files = Vec::new();
    let mut pending = vec![(content_root.join("scripts"), false)];
    while let Some((dir, in_unpack)) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let unpack = in_unpack || path.file_name().is_some_and(|name| name == "_unpack");
                pending.push((path, unpack));
                continue;
            }
            if path
                .extension()
                .is_some_and(|extension| extension == "varp")
            {
                let target = if in_unpack {
                    &mut unpack_files
                } else {
                    &mut script_files
                };
                target.push(path);
            }
        }
    }
    (unpack_files, script_files)
}

/// Record each varp block's `transmit=yes` in one `.varp` text: a name is
/// transmitted only when every definition of it says so.
fn scan_varp_definitions(text: &str, definitions: &mut HashMap<String, bool>) {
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
    stage_windows: HashMap<i32, api_read::selected::StageWindow>,
    signal_windows: HashMap<i32, api_read::selected::StageWindow>,
    completion_domains: HashMap<String, (String, Vec<api_read::selected::InclusiveRange>)>,
}

fn inclusive_range_contains(
    outer: api_read::selected::InclusiveRange,
    inner: api_read::selected::InclusiveRange,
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
            stage_windows: Self::quest_windows(quests, true),
            signal_windows: Self::quest_windows(quests, false),
            completion_domains: Self::completion_domains(quests),
        }
    }

    /// The content-bounded quest windows of the rows whose journal colour is
    /// authoritative (`colour_authoritative`) or not, keyed by varp id.
    fn quest_windows(
        quests: Option<&QuestSource<'_>>,
        colour_authoritative: bool,
    ) -> HashMap<i32, api_read::selected::StageWindow> {
        quests
            .into_iter()
            .flat_map(|quests| &quests.facts.rows)
            .filter_map(|row| {
                let domain = row.stage_domain?;
                let (Some(min), Some(max)) = (domain.min, domain.max) else {
                    return None;
                };
                if row.colour_authoritative == colour_authoritative
                    && row.transmission == api_read::game_data::Transmission::NotTransmitted
                    && !row.varp.is_empty()
                    && row.varp_id >= 0
                    && row.complete > 0
                    && min == 0
                    && max >= row.complete
                {
                    Some((
                        row.varp_id,
                        api_read::selected::StageWindow {
                            quest: api_read::selected::FactKey::new(&row.id),
                            signal: api_read::selected::FactKey::new(&row.varp),
                            values: domain,
                        },
                    ))
                } else {
                    None
                }
            })
            .collect()
    }

    /// The completion domain of each quest row whose varp is not transmitted,
    /// keyed by quest id.
    fn completion_domains(
        quests: Option<&QuestSource<'_>>,
    ) -> HashMap<String, (String, Vec<api_read::selected::InclusiveRange>)> {
        quests
            .into_iter()
            .flat_map(|quests| &quests.facts.rows)
            .filter_map(|row| {
                let completion = row.completion_domain.as_ref()?;
                if row.transmission == api_read::game_data::Transmission::NotTransmitted
                    && !row.varp.is_empty()
                    && !completion.is_empty()
                    && row.varp_id >= 0
                    && row.complete > 0
                {
                    Some((row.id.clone(), (row.varp.clone(), completion.clone())))
                } else {
                    None
                }
            })
            .collect()
    }
    pub(super) fn completed_quest_name(
        &self,
        varp: &str,
        completion_constant: &str,
    ) -> Option<&str> {
        let completion = self.journal.constant(completion_constant)?;
        self.journal.completed_name(varp, completion)
    }

    pub(super) fn stage_window(&self, varp_id: i32) -> Option<&api_read::selected::StageWindow> {
        self.stage_windows.get(&varp_id)
    }

    /// Return a content-bounded signal even when its journal colour is shared.
    pub(super) fn signal_window(&self, varp_id: i32) -> Option<&api_read::selected::StageWindow> {
        self.stage_window(varp_id)
            .or_else(|| self.signal_windows.get(&varp_id))
    }

    fn window_gate(
        &self,
        window: api_read::selected::StageWindow,
    ) -> api_read::selected::QuestGate {
        let Some((signal, domains)) = self.completion_domains.get(window.quest.0.as_ref()) else {
            return api_read::selected::QuestGate::Window(window);
        };
        if signal != window.signal.0.as_ref()
            || domains.is_empty()
            || !domains
                .iter()
                .all(|domain| inclusive_range_contains(window.values, *domain))
        {
            return api_read::selected::QuestGate::Window(window);
        }
        api_read::selected::QuestGate::WindowOrComplete(window)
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
                let Some(gate) = self.clipped_window_gate(window, min) else {
                    *audit.omitted.entry(id).or_default() += 1;
                    return false;
                };
                windows.push(gate);
                continue;
            }
            let Some(name) = self.completed_name_for(id, min) else {
                *audit.omitted.entry(id).or_default() += 1;
                return false;
            };
            proofs.push(name);
        }
        Self::attach_window_gates(&mut edge, windows);
        audit.converted += proofs.len();
        edge.quest_req.extend(proofs.into_iter().map(str::to_owned));
        edge.varp_req
            .retain(|(id, _)| self.transmitted.contains(id));
        graph.edges.push(edge);
        true
    }

    /// The clipped stage-window gate of one varp requirement, or `None` when the
    /// requirement lies above the window's bounded domain.
    fn clipped_window_gate(
        &self,
        window: &api_read::selected::StageWindow,
        min: i32,
    ) -> Option<api_read::selected::QuestGate> {
        let mut window = window.clone();
        let max = window.values.max.expect("prepared bounded domain");
        if min > max {
            return None;
        }
        window.values.min = Some(min.max(0));
        Some(self.window_gate(window))
    }

    /// The completed-journal quest name that proves a varp requirement, if any.
    fn completed_name_for(&self, id: i32, min: i32) -> Option<&str> {
        self.names_by_id
            .get(&id)
            .and_then(|varp| self.journal.completed_name(varp, min))
    }

    /// Attach the admitted quest-window gates to the edge's existing gates.
    fn attach_window_gates(edge: &mut TransportEdge, windows: Vec<api_read::selected::QuestGate>) {
        if windows.is_empty() {
            return;
        }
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

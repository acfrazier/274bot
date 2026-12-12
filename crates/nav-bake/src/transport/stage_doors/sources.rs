//! The script facts an opener evaluation reads: every `[oploc…]`/`[label]`/
//! `[timer]`/`[proc]` block of the content corpus, the quest rows behind it,
//! and the object wear positions its slot gates need.
use std::cell::RefCell;

use super::super::rs2_syntax::parse_body;
use super::*;

/// The script facts an opener evaluation reads.
pub(in crate::transport) struct Sources {
    pub(in crate::transport) oplocs: [HashMap<String, Vec<Option<Block>>>; 5],
    pub(in crate::transport) oplocu: HashMap<String, Vec<Option<Block>>>,
    pub(in crate::transport) quest_complete: HashMap<String, (api_read::selected::FactKey, i32)>,
    pub(in crate::transport) quest_stage: HashMap<String, QuestStageFacts>,
    /// Selected quest identity for each unambiguous named progress signal,
    /// including quests whose completion value is not positive.
    pub(in crate::transport) quest_signals: HashMap<String, api_read::selected::FactKey>,
    /// Varp names whose every possible source write is bounded by completion.
    pub(in crate::transport) quest_exact: HashSet<String>,
    pub(in crate::transport) labels: HashMap<String, Vec<Option<Block>>>,
    pub(in crate::transport) timers: HashMap<String, Vec<Option<Block>>>,
    /// Proc name → each definition's normalized header parameters + body,
    /// and its parsed body.
    pub(in crate::transport) procs: HashMap<String, Vec<ProcDef>>,
    /// Procs proven (or refuted) never to move the player.
    pub(in crate::transport) non_moving: RefCell<HashMap<String, bool>>,
    pub(in crate::transport) constants: HashMap<String, i32>,
    pub(in crate::transport) coord_constants: HashMap<String, WorldTile>,
    pub(in crate::transport) varps: HashMap<String, i32>,
    pub(in crate::transport) objs: HashMap<String, i32>,
    pub(in crate::transport) ids: HashMap<String, i32>,
    /// Obj id → unambiguous primary equipment slot from its content config.
    pub(in crate::transport) worn_slots: HashMap<i32, i32>,
}

impl Sources {
    pub(in crate::transport) fn read(
        content_root: &Path,
        ids: &HashMap<String, i32>,
        quests: Option<&QuestSource<'_>>,
    ) -> Self {
        let mut oplocs: [HashMap<String, Vec<Option<Block>>>; 5] =
            std::array::from_fn(|_| HashMap::new());
        let mut oplocu: HashMap<String, Vec<Option<Block>>> = HashMap::new();
        let mut labels: HashMap<String, Vec<Option<Block>>> = HashMap::new();
        let mut timers: HashMap<String, Vec<Option<Block>>> = HashMap::new();
        let mut procs: HashMap<String, Vec<ProcDef>> = HashMap::new();
        let constants = script_constants(content_root);
        let coord_constants = script_coord_constants(content_root);
        let quest_signals = quest_signal_identities(quests);
        let quest_complete = quest_complete_map(quests);
        let quest_stage = quest_stage_map(quests);
        let mut quest_exact = quest_complete.keys().cloned().collect();
        let all_scripts_read = visit_rs2(&content_root.join("scripts"), &mut |text| {
            retain_quest_upper_bounds(text, &quest_complete, &constants, &mut quest_exact);
            index_script_blocks(
                text,
                &mut oplocs,
                &mut oplocu,
                &mut labels,
                &mut timers,
                &mut procs,
            );
        });
        if !all_scripts_read {
            quest_exact.clear();
        }
        let objs = obj_ids_by_name(content_root);
        let worn_slots = worn_slot_facts(content_root, &objs, &constants);
        Self {
            oplocs,
            quest_complete,
            quest_stage,
            quest_signals,
            quest_exact,
            oplocu,
            labels,
            timers,
            procs,
            non_moving: RefCell::new(HashMap::new()),
            constants,
            coord_constants,
            varps: varp_ids_by_name(content_root),
            objs,
            ids: ids.clone(),
            worn_slots,
        }
    }

    /// The [`MODELLED_PROCS`] this content defines exactly once, and whose
    /// whole call closure is modelled and defined exactly once too.
    pub(in crate::transport) fn supported_procs(&self) -> HashSet<String> {
        MODELLED_PROCS
            .into_iter()
            .filter(|name| self.modelled_closure(name))
            .map(str::to_owned)
            .collect()
    }

    pub(in crate::transport) fn has_member_reads(&self, block: &Block) -> bool {
        if block.reads_members {
            return true;
        }
        forced::reachable_calls(block, self)
            .iter()
            .any(|call| self.call_reads_members(call))
    }

    /// Whether a proc provably never moves the player: defined once, parsed,
    /// and every statement of it certified ([`Sources::certified`]). A proc
    /// on a call cycle is unproven.
    pub(in crate::transport) fn proc_non_moving(&self, name: &str) -> bool {
        if let Some(&known) = self.non_moving.borrow().get(name) {
            return known;
        }
        self.non_moving.borrow_mut().insert(name.to_string(), false);
        let proven = match self.procs.get(name).map(Vec::as_slice) {
            Some(
                [ProcDef {
                    block: Some(block), ..
                }],
            ) => block.body.iter().all(|s| self.certified(s)),
            _ => false,
        };
        self.non_moving
            .borrow_mut()
            .insert(name.to_string(), proven);
        proven
    }

    /// Whether a statement provably never moves the player or hands control
    /// elsewhere: it is fully structured (no [`Stmt::Other`]) and every call
    /// it makes — in conditions, arguments, arithmetic, returned values and
    /// string interpolations — is a [`NON_MOVING_COMMANDS`] command or a
    /// `~proc` proven non-moving. An `@label` jump or any other command is
    /// uncertified.
    pub(in crate::transport) fn certified(&self, stmt: &Stmt) -> bool {
        if stmt.has_unstructured() {
            return false;
        }
        let mut calls = Vec::new();
        stmt.calls(&mut calls);
        calls.iter().all(|c| match c.strip_prefix('~') {
            Some(p) => self.proc_non_moving(p),
            None => NON_MOVING_COMMANDS.contains(&c.as_str()),
        })
    }

    pub(in crate::transport) fn one<'s>(
        map: &'s HashMap<String, Vec<Option<Block>>>,
        name: &str,
    ) -> Lookup<'s> {
        match map.get(name).map(Vec::as_slice) {
            None => Lookup::Missing,
            Some([Some(block)]) => Lookup::Found(block),
            Some(_) => Lookup::Unusable,
        }
    }

    /// The named proc's whole call closure stays inside [`MODELLED_PROCS`]
    /// with every member defined exactly once.
    fn modelled_closure(&self, name: &str) -> bool {
        let defined_once = |name: &str| match self.procs.get(name).map(Vec::as_slice) {
            Some([definition]) => Some(definition),
            _ => None,
        };
        let mut seen = HashSet::new();
        let mut pending = vec![name];
        while let Some(n) = pending.pop() {
            if !seen.insert(n) {
                continue;
            }
            if !MODELLED_PROCS.contains(&n) {
                return false;
            }
            let Some(definition) = defined_once(n) else {
                return false;
            };
            pending.extend(definition.calls.iter().map(String::as_str));
        }
        true
    }

    /// One reachable `~proc`/`@label` call of a member-read search: its
    /// single definition (if any) marks the member read.
    fn call_reads_members(&self, call: &str) -> bool {
        let block = if let Some(name) = call.strip_prefix('~') {
            match self.procs.get(name).map(Vec::as_slice) {
                Some(
                    [ProcDef {
                        block: Some(block), ..
                    }],
                ) => Some(block),
                _ => None,
            }
        } else if let Some(name) = call.strip_prefix('@') {
            match Self::one(&self.labels, name) {
                Lookup::Found(block) => Some(block),
                _ => None,
            }
        } else {
            None
        };
        block.is_some_and(|block| block.reads_members)
    }
}

/// Completed quest varps: name → (fact key, completion value).
fn quest_complete_map(
    quests: Option<&QuestSource<'_>>,
) -> HashMap<String, (api_read::selected::FactKey, i32)> {
    quests
        .into_iter()
        .flat_map(|quests| &quests.facts.rows)
        .filter(|row| !row.varp.is_empty() && row.varp_id >= 0 && row.complete > 0)
        .map(|row| {
            (
                row.varp.clone(),
                (api_read::selected::FactKey::new(&row.id), row.complete),
            )
        })
        .collect()
}

/// Per-quest stage facts: name → authoritative colour, stage domain and
/// transmission.
fn quest_stage_map(quests: Option<&QuestSource<'_>>) -> HashMap<String, QuestStageFacts> {
    quests
        .into_iter()
        .flat_map(|quests| &quests.facts.rows)
        .filter(|row| !row.varp.is_empty() && row.varp_id >= 0 && row.complete > 0)
        .map(|row| {
            (
                row.varp.clone(),
                QuestStageFacts {
                    colour_authoritative: row.colour_authoritative,
                    stage_domain: row.stage_domain,
                    transmission: row.transmission,
                },
            )
        })
        .collect()
}

/// Selected quest identity for each unambiguous named progress signal.
fn quest_signal_identities(
    quests: Option<&QuestSource<'_>>,
) -> HashMap<String, api_read::selected::FactKey> {
    let mut quest_signals = HashMap::new();
    for row in quests
        .into_iter()
        .flat_map(|quests| &quests.facts.rows)
        .filter(|row| !row.varp.is_empty() && row.varp_id >= 0)
    {
        quest_signals
            .entry(row.varp.clone())
            .and_modify(|identity| *identity = None)
            .or_insert_with(|| Some(api_read::selected::FactKey::new(&row.id)));
    }
    quest_signals
        .into_iter()
        .filter_map(|(signal, identity)| Some((signal, identity?)))
        .collect()
}

/// One script file's `[kind,name]` blocks into their maps.
fn index_script_blocks(
    text: &str,
    oplocs: &mut [HashMap<String, Vec<Option<Block>>>; 5],
    oplocu: &mut HashMap<String, Vec<Option<Block>>>,
    labels: &mut HashMap<String, Vec<Option<Block>>>,
    timers: &mut HashMap<String, Vec<Option<Block>>>,
    procs: &mut HashMap<String, Vec<ProcDef>>,
) {
    for (kind, name, params, body) in header_blocks(text) {
        let reads_members = body.contains("map_members");
        if kind == "oplocu" {
            oplocu
                .entry(name)
                .or_default()
                .push(make_block(params, &body, reads_members));
            continue;
        }
        if let Some(option) = oploc_option(&kind).filter(|op| (1..=5).contains(op)) {
            oplocs[(option - 1) as usize]
                .entry(name)
                .or_default()
                .push(make_block(params, &body, reads_members));
            continue;
        }
        match kind.as_str() {
            "label" => {
                labels
                    .entry(name)
                    .or_default()
                    .push(make_block(params, &body, reads_members))
            }
            "timer" => {
                timers
                    .entry(name)
                    .or_default()
                    .push(make_block(params, &body, reads_members))
            }
            "proc" => procs.entry(name).or_default().push(ProcDef {
                calls: proc_calls(&body),
                block: make_block(params, &body, reads_members),
            }),
            _ => {}
        }
    }
}

/// One `[kind,name]` body parsed into a [`Block`], or `None` when the body
/// does not parse.
fn make_block(params: Vec<String>, body: &str, reads_members: bool) -> Option<Block> {
    parse_body(body).map(|body| Block {
        params,
        body,
        reads_members,
    })
}

/// A named object's primary `wearpos` determines where the engine equips
/// it. Slot-sensitive gates are representable by equipped ids only when
/// this declaration agrees with the script's slot. Missing, unresolved or
/// conflicting declarations prove nothing; secondary coverage slots do
/// not contain the object and are deliberately not admitted.
pub(in crate::transport) fn worn_slot_facts(
    content_root: &Path,
    objs: &HashMap<String, i32>,
    constants: &HashMap<String, i32>,
) -> HashMap<i32, i32> {
    let mut out = HashMap::new();
    let mut conflicted = HashSet::new();
    visit_configs(&content_root.join("scripts"), "obj", &mut |text| {
        read_obj_wear_config(text, objs, constants, &mut out, &mut conflicted);
    });
    out
}

/// One `obj` config: its `wearpos=` line resolves to the engine's slot id.
fn read_obj_wear_config(
    text: &str,
    objs: &HashMap<String, i32>,
    constants: &HashMap<String, i32>,
    out: &mut HashMap<i32, i32>,
    conflicted: &mut HashSet<i32>,
) {
    let mut row: Option<(i32, Option<i32>, bool)> = None;
    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if let Some(name) = config_header(line) {
            flush_wear_row(&mut row, out, conflicted);
            row = objs.get(name).map(|&id| (id, None, true));
        } else if let (Some((_, previous, valid)), Some(slot)) =
            (row.as_mut(), line.strip_prefix("wearpos="))
        {
            merge_wearpos_line(slot, constants, valid, previous);
        }
    }
    flush_wear_row(&mut row, out, conflicted);
}

/// A config's resolved slot row into the admitted map: a missing, invalid
/// or conflicting declaration removes every earlier claim for the id.
fn flush_wear_row(
    row: &mut Option<(i32, Option<i32>, bool)>,
    out: &mut HashMap<i32, i32>,
    conflicted: &mut HashSet<i32>,
) {
    let Some((id, slot, valid)) = row.take() else {
        return;
    };
    match (out.get(&id).copied(), slot.filter(|_| valid)) {
        (_, None) => {
            out.remove(&id);
            conflicted.insert(id);
        }
        (Some(previous), Some(value)) if previous != value => {
            out.remove(&id);
            conflicted.insert(id);
        }
        (_, Some(value)) if !conflicted.contains(&id) => {
            out.insert(id, value);
        }
        _ => {}
    }
}

fn merge_wearpos_line(
    slot: &str,
    constants: &HashMap<String, i32>,
    valid: &mut bool,
    previous: &mut Option<i32>,
) {
    let slot = match slot.trim() {
        "righthand" => "rhand",
        "lefthand" => "lhand",
        slot => slot,
    };
    let slot = constants.get(&format!("wearpos_{slot}")).copied();
    *valid &= slot.is_some() && previous.is_none_or(|value| slot == Some(value));
    *previous = slot;
}

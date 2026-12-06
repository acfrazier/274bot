//! The File check enum, its authoring signatures, and the admission and
//! observation predicates each check answers.

use api::game_data::SelectedGameData;
use api::snapshot::GameSnapshot;
use serde_json::{Map, Value};

use crate::file_journal::{CheckContext, FileJournal, RecordKind};
use crate::{NamedPredicateGate, Proof};

use super::args::{object, take_string};
use super::container::{
    Amount, Container, CountEnd, Exactness, InventoryMatcher, Item, MessageMatcher, RecordMatcher,
    SilentMessageFilter, StatMatcher, VarMatcher,
};
use super::journal_check::require_packet_provider;
use super::root_domain::RootDomain;
use super::snapshot_proof::SnapshotProof;

#[derive(Debug)]
pub enum FileCheck {
    Native(Proof),
    Named(NamedPredicateGate),
    All(Vec<FileCheck>),
    ActionSent(u64),
    ExactTile {
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    TileUnchanged(u64),
    Stat {
        skill: i32,
        base: Option<Amount>,
        effective: Option<Amount>,
        xp: Option<Amount>,
    },
    XpSince {
        skill: i32,
        mark: u64,
        amount: Amount,
    },
    Item {
        item: Item,
        container: Container,
        since: Option<u64>,
        amount: Amount,
    },
    ContainerUnchanged {
        container: Container,
        since: u64,
    },
    Received {
        after: u64,
        exact: Exactness,
        stats: Vec<StatMatcher>,
        inventories: Vec<InventoryMatcher>,
        messages: Vec<MessageMatcher>,
        vars: Vec<VarMatcher>,
    },
    Silent {
        after: u64,
        ticks: u64,
        exact: Exactness,
        stats: Vec<StatMatcher>,
        inventories: Vec<InventoryMatcher>,
        vars: Vec<VarMatcher>,
        messages: Option<SilentMessageFilter>,
        dialogue: bool,
    },
    Count {
        record: RecordMatcher,
        from: u64,
        to: Option<CountEnd>,
        amount: Amount,
        exact: Exactness,
    },
    Order {
        first: String,
        then: String,
        gap: Option<Amount>,
    },
    Var {
        id: i32,
        value: Amount,
    },
    Dialogue {
        open: Option<bool>,
        root: Option<i32>,
        continue_component: Option<i32>,
        lines: Option<Vec<String>>,
        options: Option<Vec<String>>,
    },
    Hint {
        kind: String,
        x: i32,
        z: i32,
        level: i32,
        radius: i32,
    },
    Signal(String),
    Snapshot(SnapshotProof),
}

#[derive(Clone, Copy, Debug)]
pub struct CheckField {
    pub name: &'static str,
    pub ty: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct CheckSignature {
    pub name: &'static str,
    pub fields: &'static [CheckField],
}

macro_rules! check_signatures {
    ($($name:literal { $($field:literal : $ty:literal),* $(,)? }),* $(,)?) => {
        pub const FILE_CHECK_SIGNATURES: &[CheckSignature] = &[
            $(CheckSignature {
                name: $name,
                fields: &[$(CheckField { name: $field, ty: $ty }),*],
            }),*
        ];
        pub const FILE_CHECK_ENTRIES: &[(&str, &str, &str)] = &[
            $((concat!("expect.", $name), concat!("watch.", $name), concat!("probe.", $name))),*
        ];
    };
}

check_signatures!(
    "action_sent" { "after": "positive integer" },
    "active_continue" {},
    "all" { "of": "predicate list" },
    "amount_prompt" {},
    "arrived" { "x": "integer", "z": "integer", "level": "integer" },
    "arrived_near" { "x": "integer", "z": "integer", "level": "integer", "radius": "integer" },
    "arrived_ring" { "x": "integer", "z": "integer", "level": "integer", "min": "integer", "max": "integer" },
    "bank_closed" {},
    "bank_exact" { "expected": "expected item totals" },
    "bank_item" { "name": "string", "count": "integer" },
    "bank_item_id" { "id": "integer", "count": "integer" },
    "bank_item_id_any" { "ids": "integer list", "count": "integer" },
    "bank_item_id_at_most" { "id": "integer", "count": "integer" },
    "bank_item_at_most" { "name": "string", "count": "integer" },
    "bank_open" {},
    "chat" { "needle": "string" },
    "chat_closed" {},
    "chat_choice" {},
    "clue_replaced" { "seeded": "integer", "since": "positive integer" },
    "clue_protect_window" { "seeded": "integer" },
    "container_unchanged" { "where": "container", "since": "positive integer" },
    "count" { "record": "record matcher", "from": "positive integer", "to": "to mark or label", "amount": "amount", "exact": "exactness" },
    "dialogue" { "open": "boolean", "root": "integer", "continue": "integer", "lines": "dialogue lines", "options": "dialogue options" },
    "equipment_id" { "id": "integer" },
    "essence_mine" {},
    "fresh_chat" { "needle": "string", "since": "positive integer" },
    "fresh_chat_since_previous_step" { "needle": "string", "since": "positive integer" },
    "fresh_quest_completion" { "chat_needle": "string", "main_root_component_id": "integer", "component_id": "integer", "text": "string", "since": "positive integer" },
    "fresh_stat_xp_gain" { "id": "integer", "min": "integer", "since": "positive integer" },
    "fresh_tutorial" { "since": "positive integer" },
    "ground_item_ids_absent_near" { "ids": "integer list", "x": "integer", "z": "integer", "level": "integer", "radius": "integer" },
    "hint" { "kind": "hint kind", "at": "tile", "radius": "integer" },
    "ingame_scene_2" {},
    "input_consumed" { "id": "integer", "count": "integer", "since": "positive integer" },
    "item" { "name": "string", "count": "integer" },
    "item_at_most" { "name": "string", "count": "integer" },
    "item_count" { "item": "integer", "where": "container", "amount": "amount" },
    "item_delta" { "item": "integer", "where": "container", "since": "positive integer", "amount": "amount" },
    "item_id" { "id": "integer", "count": "integer" },
    "item_id_any" { "ids": "integer list", "count": "integer" },
    "item_id_at_most" { "id": "integer", "count": "integer" },
    "item_id_in_full_pack" { "id": "integer", "count": "integer" },
    "loc_action_near" { "id": "integer", "x": "integer", "z": "integer", "level": "integer", "radius": "integer", "action": "string", "present": "boolean" },
    "loc_id_near" { "id": "integer", "x": "integer", "z": "integer", "level": "integer", "radius": "integer" },
    "loc" { "at": "tile", "name": "string", "form": "integer", "options": "string list", "first_option": "string", "no_option": "string" },
    "logged_out" {},
    "login_packets" { "family": "packet family", "form": "packet form", "amount": "amount" },
    "local_targeting_npc_name" { "name": "string" },
    "npc" { "type": "integer", "near": "tile", "radius": "integer", "index": "integer", "form": "integer", "options": "string list", "no_option": "string", "sequence": "integer", "frame": "integer", "present": "boolean" },
    "npc_at" { "type": "integer", "x": "integer", "z": "integer" },
    "npc_ids_absent_near" { "ids": "integer list", "radius": "integer" },
    "npc_name_near" { "name": "string", "x": "integer", "z": "integer", "level": "integer", "radius": "integer" },
    "npc_name_targeting_local" { "name": "string" },
    "npc_name_unengaged_in_sight" { "name": "string", "radius": "integer" },
    "npc_near" { "type": "integer", "radius": "integer" },
    "no_active_continue" {},
    "order" { "first": "string", "then": "string", "gap": "amount" },
    "product_delta" { "id": "integer", "count": "integer", "since": "positive integer" },
    "quest_done" { "name": "string" },
    "received" { "after": "positive integer", "stats": "stat matchers", "inventories": "inventory matchers", "messages": "message matchers", "vars": "var matchers", "exact": "exactness" },
    "render_view_ready" { "x": "integer", "z": "integer", "level": "integer", "orbit_yaw": "integer", "orbit_pitch": "integer" },
    "side_tab_available" { "index": "integer" },
    "script_idle" {},
    "script_receipt" { "prefix": "string" },
    "script_running" {},
    "signal" { "name": "signal name" },
    "silent" { "after": "positive integer", "ticks": "positive integer", "stats": "stat matchers", "inventories": "inventory matchers", "vars": "var matchers", "messages": "message filter", "dialogue": "boolean", "exact": "exactness" },
    "standing_bank_closed" { "stand": "tile" },
    "stat" { "id": "integer", "min": "integer" },
    "stat_at_most" { "id": "integer", "max": "integer" },
    "stat_value" { "skill": "skill", "base": "amount", "effective": "amount", "xp": "amount" },
    "stat_xp_gain" { "id": "integer", "min": "integer", "since": "positive integer" },
    "tile" { "x": "integer", "z": "integer", "level": "integer", "radius": "integer" },
    "tutorial_closed" {},
    "var" { "id": "integer", "value": "amount" },
    "varp" { "id": "integer", "min": "integer" },
    "varp_exact" { "id": "integer", "value": "integer" },
    "visited_within" { "min_x": "integer", "max_x": "integer", "min_z": "integer", "max_z": "integer", "level": "integer" },
    "xp_delta" { "id": "integer", "min": "integer", "since": "positive integer" },
    "xp_since" { "skill": "skill", "since": "positive integer", "amount": "amount" },
    "world_speed_changed" { "ms": "integer" },
);

impl FileCheck {
    pub fn from_literal(value: Value) -> Result<Self, String> {
        if let Value::String(name) = value {
            return Self::parse(&name, Map::new());
        }
        let mut args = object(value, "predicate")?;
        let name = take_string(&mut args, "is")?;
        Self::parse(&name, args)
    }

    pub fn terminal(&self) -> bool {
        match self {
            Self::All(rows) => rows.iter().all(Self::terminal),
            Self::ActionSent(_)
            | Self::XpSince { .. }
            | Self::TileUnchanged(_)
            | Self::ContainerUnchanged { .. }
            | Self::Item { since: Some(_), .. }
            | Self::Received { .. }
            | Self::Silent { .. }
            | Self::Count { .. }
            | Self::Order { .. }
            | Self::Var { .. } => false,
            _ => true,
        }
    }

    pub fn is_gameplay(&self) -> bool {
        match self {
            Self::ActionSent(_)
            | Self::Signal(_)
            | Self::Native(
                Proof::IngameScene2
                | Proof::TutorialClosed
                | Proof::RenderViewReady { .. }
                | Proof::LoggedOut,
            ) => false,
            Self::All(rows) => rows.iter().any(Self::is_gameplay),
            _ => true,
        }
    }

    pub fn admit(&self, journal: &FileJournal) -> Result<(), String> {
        match self {
            Self::All(rows) => {
                for row in rows {
                    row.admit(journal)?;
                }
            }
            Self::Received { .. } => admit_received(self, journal)?,
            Self::Silent { .. } => admit_silent(self, journal)?,
            Self::Count { record, exact, .. } => {
                if *exact == Exactness::Packet {
                    if record.kind() == RecordKind::Message {
                        return Err("count: message packet provider is unavailable".into());
                    }
                    require_packet_provider(journal, record.kind(), true)?;
                } else if record.kind() == RecordKind::Varp {
                    return Err("count: var values are not observed in value mode".into());
                }
            }
            Self::Var { .. } => require_packet_provider(journal, RecordKind::Varp, true)?,
            _ => {}
        }
        Ok(())
    }

    pub fn limitation(&self) -> Option<&'static str> {
        match self {
            Self::All(rows) => rows.iter().find_map(Self::limitation),
            Self::Received {
                exact: Exactness::Value,
                ..
            }
            | Self::Silent {
                exact: Exactness::Value,
                ..
            }
            | Self::Count {
                exact: Exactness::Value,
                ..
            } => Some("exact=value compares sampled endpoints and can miss intermediate states"),
            _ => None,
        }
    }

    pub fn check(
        &self,
        snapshot: &GameSnapshot,
        selected: &SelectedGameData,
        journal: &FileJournal,
        session: u64,
    ) -> Result<bool, String> {
        Ok(self
            .check_matched(
                snapshot,
                selected,
                journal,
                session,
                &CheckContext::default(),
            )?
            .is_some())
    }

    /// A walk root needs its own fresh observed arrival, not an unrelated true check.
    pub fn checks_tile(&self, target: (i32, i32, i32), max_radius: i32) -> bool {
        match self {
            Self::Native(Proof::Arrived { x, z, level }) => (*x, *z, *level) == target,
            Self::ExactTile {
                x,
                z,
                level,
                radius,
            }
            | Self::Native(Proof::ArrivedNear {
                x,
                z,
                level,
                radius,
            }) => (*x, *z, *level) == target && *radius <= max_radius,
            Self::All(rows) => rows.iter().any(|row| row.checks_tile(target, max_radius)),
            _ => false,
        }
    }

    /// Whether this check observes `domain` itself: one of the item ids in
    /// that container, or that exact type-0 message. A direct action root
    /// closes only from a check that observes its own terminal domain, never
    /// from an unrelated true predicate (LD2 §5.1 route 1).
    pub fn observes(&self, domain: RootDomain<'_>, selected: &SelectedGameData) -> bool {
        match (self, domain) {
            (Self::All(rows), _) => rows.iter().any(|row| row.observes(domain, selected)),
            (
                Self::Item {
                    item, container, ..
                },
                RootDomain::Items {
                    container: wanted,
                    ids,
                },
            ) => *container == wanted && observes_item(item, ids, selected),
            (
                Self::Native(Proof::ItemId { id, .. } | Proof::ItemIdAtMost { id, .. }),
                RootDomain::Items {
                    container: Container::Inventory,
                    ids,
                },
            )
            | (
                Self::Native(Proof::BankItemId { id, .. } | Proof::BankItemIdAtMost { id, .. }),
                RootDomain::Items {
                    container: Container::Bank,
                    ids,
                },
            )
            | (
                Self::Native(Proof::EquipmentId { id }),
                RootDomain::Items {
                    container: Container::Equipment,
                    ids,
                },
            ) => ids.contains(id),
            (
                Self::Received {
                    inventories,
                    messages,
                    ..
                },
                _,
            ) => {
                inventories
                    .iter()
                    .any(|matcher| observes_inventory(matcher, domain))
                    || messages
                        .iter()
                        .any(|matcher| observes_message(matcher, domain))
            }
            (Self::Count { record, .. }, _) => match record {
                RecordMatcher::Inventory(matcher) => observes_inventory(matcher, domain),
                RecordMatcher::Message(matcher) => observes_message(matcher, domain),
                RecordMatcher::Stat(_) | RecordMatcher::Var(_) => false,
            },
            _ => false,
        }
    }
}

fn observes_item(item: &Item, ids: &[i32], selected: &SelectedGameData) -> bool {
    match item {
        Item::Id(id) => ids.contains(id),
        Item::Alias(alias) => selected
            .item_by_alias(alias)
            .is_some_and(|item| ids.contains(&item.id)),
    }
}

fn observes_inventory(matcher: &InventoryMatcher, domain: RootDomain<'_>) -> bool {
    match domain {
        RootDomain::Items { container, ids } => {
            matcher.container == Some(container)
                && matcher.item.is_none_or(|item| ids.contains(&item))
        }
        RootDomain::Message(_) => false,
    }
}

fn observes_message(matcher: &MessageMatcher, domain: RootDomain<'_>) -> bool {
    match domain {
        RootDomain::Message(text) => {
            matcher.type_.is_none_or(|type_| type_ == 0)
                && matcher.text.as_ref().is_some_and(|own| own.matches(text))
        }
        RootDomain::Items { .. } => false,
    }
}

/// A `received` check in packet mode needs a provider per observed kind;
/// its messages have none, and its vars are value-only.
fn admit_received(check: &FileCheck, journal: &FileJournal) -> Result<(), String> {
    let FileCheck::Received {
        exact,
        stats,
        inventories,
        messages,
        vars,
        ..
    } = check
    else {
        return Ok(());
    };
    if *exact == Exactness::Packet {
        if !messages.is_empty() {
            return Err("received: message packet provider is unavailable".into());
        }
        require_packet_provider(journal, RecordKind::Stat, !stats.is_empty())?;
        require_packet_provider(journal, RecordKind::Inventory, !inventories.is_empty())?;
        require_packet_provider(journal, RecordKind::Varp, !vars.is_empty())?;
    } else if !vars.is_empty() {
        return Err("received: var values are not observed in value mode".into());
    }
    Ok(())
}

/// A `silent` check in packet mode needs a provider per observed kind;
/// messages and dialogue have none, and its vars are value-only.
fn admit_silent(check: &FileCheck, journal: &FileJournal) -> Result<(), String> {
    let FileCheck::Silent {
        exact,
        stats,
        inventories,
        vars,
        messages,
        dialogue,
        ..
    } = check
    else {
        return Ok(());
    };
    if *exact == Exactness::Packet {
        if messages.is_some() || *dialogue {
            return Err("silent: messages and dialogue have no packet provider".into());
        }
        require_packet_provider(journal, RecordKind::Stat, !stats.is_empty())?;
        require_packet_provider(journal, RecordKind::Inventory, !inventories.is_empty())?;
        require_packet_provider(journal, RecordKind::Varp, !vars.is_empty())?;
    } else if !vars.is_empty() {
        return Err("silent: var values are not observed in value mode".into());
    }
    Ok(())
}

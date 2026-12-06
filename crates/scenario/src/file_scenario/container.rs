//! Containers and the record matchers the journal checks read.

use api::snapshot::{GameSnapshot, ItemView};
use serde_json::Value;

use crate::file_journal::RecordKind;
use crate::Proof;

use super::args::integer;

pub(crate) type Slots = Vec<(i32, i32, i32)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Inventory,
    Equipment,
    Bank,
    Component(i32),
}

impl Container {
    pub(super) fn parse(value: Value) -> Result<Self, String> {
        match value.as_str() {
            Some("inventory") => Ok(Self::Inventory),
            Some("worn") => Ok(Self::Equipment),
            Some("bank") => Ok(Self::Bank),
            Some(_) => Err("unknown container".into()),
            None => integer(&value, 0, i32::MAX, "where").map(Self::Component),
        }
    }

    pub(crate) fn slots(self, snapshot: &GameSnapshot) -> Option<Slots> {
        self.items(snapshot).map(slots_of)
    }

    pub(super) fn items(self, snapshot: &GameSnapshot) -> Option<&[ItemView]> {
        match self {
            Self::Inventory => (snapshot.inventory_ready() && snapshot.inventory_size() > 0)
                .then(|| snapshot.inventory()),
            Self::Equipment => snapshot.equipment_posted().then(|| snapshot.equipment()),
            Self::Bank => Proof::BankOpen
                .check(snapshot, None)
                .then(|| snapshot.bank()),
            Self::Component(id) => {
                if snapshot.inventory_ready()
                    && snapshot
                        .inventory()
                        .iter()
                        .any(|row| row.component_id == id)
                {
                    Some(snapshot.inventory())
                } else if snapshot.equipment_posted()
                    && snapshot
                        .equipment()
                        .iter()
                        .any(|row| row.component_id == id)
                {
                    Some(snapshot.equipment())
                } else if Proof::BankOpen.check(snapshot, None)
                    && snapshot.bank().iter().any(|row| row.component_id == id)
                {
                    Some(snapshot.bank())
                } else {
                    None
                }
            }
        }
    }

    pub(super) fn total(self, snapshot: &GameSnapshot, id: i32) -> Option<i64> {
        let rows = self.items(snapshot)?;
        Some(component_total(self, rows, id))
    }

    fn count(self, rows: impl Iterator<Item = (i32, i32, i32)>, id: i32) -> i64 {
        rows.filter(|(component, object, _)| {
            *object == id
                && (!matches!(self, Self::Component(_))
                    || matches!(self, Self::Component(expected) if expected == *component))
        })
        .map(|(_, _, count)| i64::from(count))
        .sum()
    }
}

/// Sum the row counts whose object id matches. A component container also
/// pins its own component slot, so only its own rows count.
fn component_total(container: Container, rows: &[ItemView], id: i32) -> i64 {
    let tuples = rows
        .iter()
        .map(|row| (row.component_id, row.def.id, row.count));
    container.count(tuples, id)
}

fn slots_of(items: &[ItemView]) -> Slots {
    items
        .iter()
        .map(|item| (item.slot, item.def.id, item.count))
        .collect()
}

#[derive(Clone, Debug)]
pub struct Amount {
    pub(super) min: i64,
    pub(super) max: i64,
}

impl Amount {
    pub(super) fn matches(&self, n: i64) -> bool {
        (self.min..=self.max).contains(&n)
    }
}

#[derive(Debug)]
pub enum Item {
    Alias(String),
    Id(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exactness {
    Value,
    Packet,
}

#[derive(Clone, Debug)]
pub enum TextMatcher {
    Exact(String),
    Contains(String),
    Prefix(String),
}
impl TextMatcher {
    pub(super) fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(expected) => text == expected,
            Self::Contains(needle) => text.contains(needle),
            Self::Prefix(prefix) => text.starts_with(prefix),
        }
    }
}

#[derive(Clone, Debug)]
pub struct StatMatcher {
    pub(super) skill: i32,
    pub(super) base: Option<Amount>,
    pub(super) effective: Option<Amount>,
    pub(super) xp: Option<Amount>,
}

#[derive(Clone, Debug)]
pub struct InventoryMatcher {
    pub(super) container: Option<Container>,
    pub(super) slot: Option<i32>,
    pub(super) item: Option<i32>,
    pub(super) delta: Option<Amount>,
}

#[derive(Clone, Debug)]
pub struct MessageMatcher {
    pub(super) type_: Option<i32>,
    pub(super) text: Option<TextMatcher>,
}

#[derive(Clone, Debug)]
pub struct VarMatcher {
    pub(super) id: i32,
    pub(super) value: Option<Amount>,
}

#[derive(Clone, Debug)]
pub enum RecordMatcher {
    Stat(StatMatcher),
    Inventory(InventoryMatcher),
    Message(MessageMatcher),
    Var(VarMatcher),
}

impl RecordMatcher {
    pub(super) fn kind(&self) -> RecordKind {
        match self {
            Self::Stat(_) => RecordKind::Stat,
            Self::Inventory(_) => RecordKind::Inventory,
            Self::Message(_) => RecordKind::Message,
            Self::Var(_) => RecordKind::Varp,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SilentMessageFilter {
    pub(super) type_: Option<i32>,
    pub(super) allow: Vec<TextMatcher>,
}

#[derive(Clone, Debug)]
pub enum CountEnd {
    Mark(u64),
    Label(String),
}

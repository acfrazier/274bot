use crate::hunt::fight::Tile;
use crate::hunt::scene::{self, Scene};
use std::ops::ControlFlow;

#[derive(Clone, Debug)]
pub struct BankRow {
    pub id: i32,
    pub count: i32,
    pub name: String,
    pub slot: i32,
    pub has_slot: bool,
    pub ops: Vec<String>,
    pub noted: bool,
}

/// The hunt's cloned row behind the kernel's row interface, so its
/// transfer label decisions scan the same way as every other caller's.
impl script::bank::ops::BankRow for BankRow {
    fn id(&self) -> i32 {
        self.id
    }

    fn count(&self) -> i32 {
        self.count
    }

    fn name(&self) -> Option<&str> {
        Some(&self.name)
    }

    fn slot(&self) -> Option<i32> {
        self.has_slot.then_some(self.slot)
    }

    fn component_id(&self) -> Option<i32> {
        None
    }

    fn op_len(&self) -> i32 {
        i32::try_from(self.ops.len()).unwrap_or(i32::MAX)
    }

    fn op_label(&self, one_based: i32) -> Option<&str> {
        usize::try_from(one_based)
            .ok()?
            .checked_sub(1)
            .and_then(|index| self.ops.get(index))
            .map(String::as_str)
            .filter(|label| !label.is_empty())
    }
}

impl BankRow {
    /// One owned copy of a borrowed pack row.
    fn from_ref(row: scene::ItemRef<'_>) -> Self {
        let slot = row.slot_or_unset();
        Self {
            id: row.id,
            count: row.count,
            name: row.name_or_empty().to_string(),
            slot,
            has_slot: row.slot.is_some() && slot >= 0,
            ops: row.ops.iter().map(|op| op.to_string()).collect(),
            noted: row.noted,
        }
    }
}

#[derive(Clone, Debug)]
pub struct BankObservation {
    pub here: Option<Tile>,
    pub ingame: bool,
    pub hold: bool,
    pub ours: bool,
    pub inv: Vec<BankRow>,
    pub inv_size: i32,
    pub equipment: Vec<BankRow>,
    pub bank: Vec<BankRow>,
    pub bank_side: Vec<BankRow>,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub bank_generation: u64,
    pub bank_op_result_seq: u64,
    pub bank_op_result: bool,
    pub withdraw_x_result_seq: u64,
    pub withdraw_x_result: bool,
    pub hp_base: i32,
    pub hp_effective: i32,
}

/// The rows of one pack page as one owned copy each, straight from the
/// borrowed lens; an unposted page reads as no rows.
fn pack_rows(
    scan: impl FnOnce(&mut dyn FnMut(scene::ItemRef<'_>) -> ControlFlow<()>),
) -> Vec<BankRow> {
    let mut rows = Vec::new();
    scan(&mut |row| {
        rows.push(BankRow::from_ref(row));
        ControlFlow::Continue(())
    });
    rows
}

/// One posted page field over the `empty` default: an unposted field keeps
/// the value the caller already holds.
fn or_posted<T>(posted: Option<T>, fallback: T) -> T {
    posted.unwrap_or(fallback)
}

/// The pack/equipment/bank page rows of the latest post.
fn page_rows(
    latest: &dyn scene::Pages,
) -> (Vec<BankRow>, Vec<BankRow>, Vec<BankRow>, Vec<BankRow>) {
    (
        pack_rows(|each| latest.for_each_inv(each)),
        pack_rows(|each| latest.for_each_equipment(each)),
        pack_rows(|each| latest.for_each_bank(each)),
        pack_rows(|each| latest.for_each_bank_side(each)),
    )
}

/// The latest post's bank operation bookkeeping over the `empty` default.
fn bank_fields(
    latest: &dyn scene::Pages,
    empty: &BankObservation,
) -> (bool, bool, u64, u64, bool, u64, bool) {
    (
        or_posted(latest.bank_open(), empty.bank_open),
        or_posted(latest.bank_loaded(), empty.bank_loaded),
        or_posted(latest.bank_generation(), empty.bank_generation),
        or_posted(latest.bank_op_result_seq(), empty.bank_op_result_seq),
        or_posted(latest.bank_op_result(), empty.bank_op_result),
        or_posted(latest.withdraw_x_result_seq(), empty.withdraw_x_result_seq),
        or_posted(latest.withdraw_x_result(), empty.withdraw_x_result),
    )
}

impl BankObservation {
    /// Fields read from the isolate scene over the `empty` defaults. A
    /// logout clears `here` (a tile posted with the logout still counts);
    /// every other page keeps its last posted value. Each pack page's
    /// rows are converted once, straight from the borrowed lens.
    fn from_scene(scene: &dyn Scene) -> Self {
        let empty = Self::empty();
        let latest = scene.latest();
        let hp = latest.stats().and_then(|skills| skills.hitpoints);
        let (inv, equipment, bank, bank_side) = page_rows(latest);
        let (
            bank_open,
            bank_loaded,
            bank_generation,
            bank_op_result_seq,
            bank_op_result,
            withdraw_x_result_seq,
            withdraw_x_result,
        ) = bank_fields(latest, &empty);
        Self {
            here: scene.since_logout().here(),
            ingame: or_posted(latest.ingame(), empty.ingame),
            hold: or_posted(latest.hold(), empty.hold),
            ours: or_posted(latest.ours(), empty.ours),
            inv,
            inv_size: or_posted(latest.inv_size(), empty.inv_size),
            equipment,
            bank,
            bank_side,
            bank_open,
            bank_loaded,
            bank_generation,
            bank_op_result_seq,
            bank_op_result,
            withdraw_x_result_seq,
            withdraw_x_result,
            hp_base: hp.map_or(empty.hp_base, |row| row.base),
            hp_effective: hp.map_or(empty.hp_effective, |row| row.effective),
        }
    }

    pub fn empty() -> Self {
        Self {
            here: None,
            ingame: true,
            hold: false,
            ours: false,
            inv: Vec::new(),
            inv_size: 28,
            equipment: Vec::new(),
            bank: Vec::new(),
            bank_side: Vec::new(),
            bank_open: false,
            bank_loaded: false,
            bank_generation: 0,
            bank_op_result_seq: 0,
            bank_op_result: false,
            withdraw_x_result_seq: 0,
            withdraw_x_result: false,
            hp_base: 99,
            hp_effective: 99,
        }
    }
}

pub(super) fn observation() -> BankObservation {
    crate::hunt::scene::with_scene(BankObservation::from_scene)
}

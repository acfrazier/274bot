//! The `bank-teleport-*` rows over [`script::bank::teleport`]: the isolate's
//! selected content and wilderness rules, the native bank child and the
//! `Game.teleport` row the tasks compose.

use crate::compat::task_host::{self, Kids};
use crate::compat::teleport::Teleport;
use crate::machine::{Begin, Cx, Family, NativeBankChild, Step};
use crate::scene::selected_data::{selected_data, GAME_DATA_UNAVAILABLE};
use api::snapshot::WorldTile;
use script::bank::request::BankSeatArgs;
use script::bank::teleport::{self as core, CastArgs, DepartArgs, HopArgs, NoContent, StockArgs};
use script::interact::InteractReq;
use script::surface::WildernessLevels;
use script::task::{BankChild, Start, Tick};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::Arc;

pub(crate) use script::bank::teleport::{unlocked, MagicUnposted, Spell, MAX_WILDERNESS, OPTIONS};

/// `bankTeleportSpec(name)` on this isolate's selected content.
pub(crate) fn with_spell<R>(
    name: &str,
    with: impl FnOnce(&Spell<'_>) -> R,
) -> Result<Option<R>, &'static str> {
    core::with_spell(name, selected_data, with).map_err(|NoContent| GAME_DATA_UNAVAILABLE)
}

thread_local! {
    /// The Play's shared wilderness rules, the rule behind `wildernessLevelAt`.
    static WILDERNESS: RefCell<Option<Arc<dyn WildernessLevels>>> = const { RefCell::new(None) };
}

/// Use `rules` for this isolate's wilderness checks.
pub(crate) fn configure(rules: Arc<dyn WildernessLevels>) {
    WILDERNESS.with(|slot| *slot.borrow_mut() = Some(rules));
}

fn wilderness_level(tile: WorldTile) -> i32 {
    WILDERNESS.with(|slot| level_in(slot, tile))
}

fn level_in(slot: &RefCell<Option<Arc<dyn WildernessLevels>>>, tile: WorldTile) -> i32 {
    slot.borrow().as_ref().map_or(0, |rules| rules.level(tile))
}

/// The native bank request a task runs, under the row's lineage.
#[derive(Default)]
pub(crate) struct BankSlot(Option<NativeBankChild>);

impl<'a> BankChild<Cx<'a>> for BankSlot {
    fn start(&mut self, cx: &mut Cx<'a>, args: BankSeatArgs) -> Result<(), String> {
        self.0 = Some(NativeBankChild::start(args, &[], cx)?);
        Ok(())
    }

    fn step(&mut self, cx: &mut Cx<'a>) -> Tick<Value, crate::machine::Thrown> {
        let Some(child) = self.0.as_mut() else {
            return Tick::Wait;
        };
        let step = child.step(cx);
        if matches!(step, Step::Done(_)) {
            self.0 = None;
        }
        task_host::tick(step)
    }
}

/// The `Game.teleport` row the cast runs.
#[derive(Default)]
struct TeleportSlot(Option<Teleport>);

impl<'a> core::TeleportChild<Cx<'a>> for TeleportSlot {
    fn start(&mut self, cx: &mut Cx<'a>, name: &str) -> Start<(), bool> {
        let args =
            serde_json::from_value(json!({ "name": name })).expect("teleport arguments are a name");
        match <Teleport as Family>::begin(args, cx) {
            Begin::Run(teleport) => {
                self.0 = Some(teleport);
                Start::Run(())
            }
            Begin::Done(landed) => Start::Done(landed),
            Begin::Refuse(reason) => Start::Refuse(reason),
        }
    }

    fn step(&mut self, cx: &mut Cx<'a>) -> Tick<bool, crate::machine::Thrown> {
        let Some(teleport) = self.0.as_mut() else {
            return Tick::Done(false);
        };
        let step = teleport.step(cx);
        if matches!(step, Step::Done(_)) {
            self.0 = None;
        }
        task_host::tick(step)
    }
}

pub(crate) struct Stock {
    core: core::Stock,
    bank: BankSlot,
}

impl Family for Stock {
    const NAME: &'static str = "bank-teleport-stock";
    /// The bank children settle on posted evidence, like `bank_withdraw_to`.
    const SNAPSHOT_SENSITIVE: bool = true;
    const KICK_ON_START: bool = true;
    type Args = StockArgs;
    type Output = ();

    fn begin(args: StockArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let start = core::Stock::begin(args, cx, selected_data, GAME_DATA_UNAVAILABLE);
        task_host::begin(start, |core| Self {
            core,
            bank: BankSlot::default(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<()> {
        task_host::step(self.core.step(cx, &mut self.bank))
    }
}

pub(crate) struct Cast {
    core: core::Cast,
    kids: Kids,
    teleport: TeleportSlot,
}

impl Family for Cast {
    const NAME: &'static str = "bank-teleport-cast";
    const CALLBACKS: &'static [&'static str] = core::CAST_CALLBACKS;
    const KICK_ON_START: bool = true;
    type Args = CastArgs;
    type Output = bool;

    fn begin(args: CastArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let mut kids = Kids::default();
        let start = core::Cast::begin(
            args,
            cx,
            &mut kids,
            &wilderness_level,
            selected_data,
            GAME_DATA_UNAVAILABLE,
        );
        task_host::begin(start, |core| Self {
            core,
            kids,
            teleport: TeleportSlot::default(),
        })
    }

    fn release(&self) -> Option<InteractReq> {
        self.core
            .walking()
            .then(|| self.kids.release_walk())
            .flatten()
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(
            self.core
                .step(cx, &mut self.kids, &mut self.teleport, &wilderness_level),
        )
    }
}

pub(crate) struct Depart {
    core: core::Depart,
    bank: BankSlot,
}

impl Family for Depart {
    const NAME: &'static str = "bank-teleport-depart";
    const SNAPSHOT_SENSITIVE: bool = true;
    const KICK_ON_START: bool = true;
    type Args = DepartArgs;
    type Output = bool;

    fn begin(args: DepartArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let start = core::Depart::begin(
            args,
            cx,
            &wilderness_level,
            selected_data,
            GAME_DATA_UNAVAILABLE,
        );
        task_host::begin(start, |core| Self {
            core,
            bank: BankSlot::default(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.core.step(cx, &mut self.bank))
    }
}

pub(crate) struct Hop {
    core: core::Hop,
    teleport: TeleportSlot,
}

impl Family for Hop {
    const NAME: &'static str = "teleport-execute-hop";
    const CALLBACKS: &'static [&'static str] = core::HOP_CALLBACKS;
    const KICK_ON_START: bool = true;
    type Args = HopArgs;
    type Output = bool;

    fn begin(args: HopArgs, cx: &mut Cx<'_>) -> Begin<Self> {
        let start = core::Hop::begin(args, cx);
        task_host::begin(start, |core| Self {
            core,
            teleport: TeleportSlot::default(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        task_host::step(self.core.step(cx, &mut self.teleport))
    }
}

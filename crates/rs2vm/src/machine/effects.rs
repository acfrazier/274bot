use super::values::{CondClass, Pred, Text, Value};
use crate::world::LocObj;
use crate::{Coord, LocTypeId, Site, Ticks, VarpId};

/// One full branch decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cond {
    /// Unweakened predicate.
    pub pred: Pred,
    /// The path's selected truth value.
    pub truth: bool,
    /// Least controllable input of the predicate.
    pub class: CondClass,
    /// Branch location.
    pub site: Site,
    /// Fork identity.
    pub choice: u32,
}
/// The player's final or current tile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlayerPos {
    /// Concrete packed coordinate.
    Tile(Coord),
    /// Offsets from an unknown entry stand.
    Rel {
        /// X offset.
        dx: i32,
        /// Level offset.
        dlevel: i32,
        /// Z offset.
        dz: i32,
    },
    /// A random nearby tile, without a proved outcome set.
    Near(Site),
    /// A typed coordinate argument with no concrete or stand-relative value.
    Unknown(Value),
}
/// Whether a script certainly suspended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suspension {
    /// No suspension occurred.
    No,
    /// A suspension might have occurred.
    Maybe,
    /// A suspension occurred.
    Yes,
}
/// Modal interfaces that can own an input pause.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Modal {
    /// Main interface, if open.
    pub main: Option<i32>,
    /// Chat interface, if open.
    pub chat: Option<i32>,
    /// Side interface, if open.
    pub side: Option<i32>,
}
/// Movement command class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveKind {
    /// Ordinary teleport.
    Teleport,
    /// Jump teleport.
    Telejump,
    /// Exact movement with original engine operands.
    Exact {
        /// Start coordinate.
        start: Value,
        /// End coordinate.
        end: Value,
        /// Start cycle.
        start_cycle: Value,
        /// End cycle.
        end_cycle: Value,
        /// Facing direction.
        direction: Value,
    },
}
/// Integer or string varp storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    /// An integer value.
    Int(Value),
    /// A string value.
    Str(Text),
}
/// A loc mutation's operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocKind {
    /// An add command, possibly changing a placed object.
    Add,
    /// A type change.
    Change,
    /// A removal.
    Del,
}
/// Deferred work operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeferKind {
    /// Start work that this machine does not run.
    Start,
    /// Cancel deferred work.
    Cancel,
}
/// An observable engine action, in dispatch order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The player moved.
    Move {
        /// Command class.
        kind: MoveKind,
        /// Resulting position.
        to: PlayerPos,
    },
    /// Zone allocation prevented movement.
    NoMove {
        /// Rejected destination.
        to: Coord,
    },
    /// A script delay.
    Delay {
        /// Least ticks.
        min: u32,
        /// Greatest ticks.
        max: u32,
    },
    /// An update to a backing variable.
    VarWrite {
        /// Backing varp.
        varp: VarpId,
        /// Written bit range, or whole value.
        bits: Option<(u8, u8)>,
        /// Stored value.
        value: Stored,
    },
    /// Inventory mutation.
    Inv {
        /// Command arguments.
        args: [Value; 3],
    },
    /// Loc mutation.
    Loc {
        /// Mutation class.
        kind: LocKind,
        /// Stable object identity.
        obj: LocObj,
        /// New or removed type.
        ty: LocTypeId,
        /// Resolved mutation tile, including path-local created objects.
        tile: Coord,
        /// Resolved engine loc shape.
        shape: u8,
        /// Resolved engine loc angle.
        angle: u8,
        /// Engine duration.
        duration: i32,
    },
    /// An NPC effect outside the navigation view.
    Npc {
        /// Command name.
        command: &'static str,
    },
    /// A ground-object effect outside the navigation view.
    Obj {
        /// Command name.
        command: &'static str,
    },
    /// Deferred work.
    Defer {
        /// Start or cancel.
        kind: DeferKind,
        /// Command name.
        command: &'static str,
    },
    /// An interface opened or closed.
    Modal {
        /// New modal state.
        state: Modal,
    },
    /// The weak queue was cleared by explicit close or cancellation.
    WeakQueueCleared,
    /// A player message.
    Message {
        /// Displayed text.
        text: Text,
    },
    /// Cosmetic action.
    Cosmetic {
        /// Command name.
        command: &'static str,
    },
}
/// An effect with its engine location and elapsed ticks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectRecord {
    /// The action.
    pub effect: Effect,
    /// Producing instruction.
    pub site: Site,
    /// Elapsed ticks at the action.
    pub ticks: Ticks,
}
/// Effect classes compared at joins and live-loop summaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct View(pub u16);
impl View {
    /// Movement effects.
    pub const MOVE: Self = Self(1);
    /// Time effects.
    pub const TIME: Self = Self(2);
    /// Varp effects.
    pub const VAR: Self = Self(4);
    /// Inventory effects.
    pub const INV: Self = Self(8);
    /// Loc effects.
    pub const LOC: Self = Self(16);
    /// NPC effects.
    pub const NPC: Self = Self(32);
    /// Ground-object effects.
    pub const OBJ: Self = Self(64);
    /// Deferred work effects.
    pub const DEFER: Self = Self(128);
    /// Modal state effects.
    pub const MODAL: Self = Self(256);
    /// Message effects.
    pub const MESSAGE: Self = Self(512);
    /// Cosmetic effects.
    pub const COSMETIC: Self = Self(1024);
    /// Everything that navigation compares.
    pub const NAV: Self = Self(1 | 2 | 4 | 8 | 16 | 128 | 256);
    /// Every effect class.
    pub const ALL: Self = Self(2047);
    pub(crate) fn holds(self, e: &Effect) -> bool {
        self.0 & effect_class(e).0 != 0
    }
}
impl std::ops::BitOr for View {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

fn effect_class(e: &Effect) -> View {
    match e {
        Effect::Move { .. } | Effect::NoMove { .. } => View::MOVE,
        Effect::Delay { .. } => View::TIME,
        Effect::VarWrite { .. } => View::VAR,
        Effect::Inv { .. } => View::INV,
        Effect::Loc { .. } => View::LOC,
        Effect::Npc { .. } => View::NPC,
        Effect::Obj { .. } => View::OBJ,
        other => other_class(other),
    }
}

fn other_class(e: &Effect) -> View {
    match e {
        Effect::Defer { .. } => View::DEFER,
        Effect::Modal { .. } | Effect::WeakQueueCleared => View::MODAL,
        Effect::Message { .. } => View::MESSAGE,
        Effect::Cosmetic { .. } => View::COSMETIC,
        _ => View::ALL,
    }
}

use crate::{Site, VarpId};

/// An interned expression in one entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExprId(pub u32);
/// An interned input or observation in one entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AtomId(pub u32);
/// An integer stack value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Value {
    /// An engine integer.
    Known(i32),
    /// An expression over observations.
    Sym(ExprId),
    /// An unmodelled result, identified by its producing instruction.
    Opaque(Site),
}
/// A string stack value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Text {
    /// A known string.
    Lit(Box<str>),
    /// An unmodelled string.
    Unknown(Site),
}
/// A packed coordinate component.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Axis {
    /// East-west coordinate.
    X,
    /// Height plane.
    Level,
    /// North-south coordinate.
    Z,
}
/// A modelled expression. Arithmetic outside these forms is opaque.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Expr {
    /// A direct observation.
    Atom(AtomId),
    /// Engine-truncated addition.
    AddConst {
        /// Base expression.
        of: ExprId,
        /// Added integer.
        c: i32,
    },
    /// Inclusive bit range.
    Bits {
        /// Base expression.
        of: ExprId,
        /// First bit.
        lo: u8,
        /// Last bit.
        hi: u8,
    },
    /// Masked update of an inclusive bit range.
    WithBits {
        /// Base expression.
        of: ExprId,
        /// First bit.
        lo: u8,
        /// Last bit.
        hi: u8,
        /// Replacement bits.
        to: Value,
    },
    /// Masked coordinate offsets.
    CoordPlus {
        /// Base coordinate expression.
        of: ExprId,
        /// X offset.
        dx: i32,
        /// Level offset.
        dlevel: i32,
        /// Z offset.
        dz: i32,
    },
    /// One component of a coordinate.
    CoordPart {
        /// Base coordinate expression.
        of: ExprId,
        /// Selected component.
        axis: Axis,
    },
}
/// A text-layout observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LayoutKind {
    /// Number of pages after initialization.
    Pages,
    /// Number of lines on a proved-valid page.
    Lines(Value),
}
/// An observation's source, independent of its value.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AtomKind {
    /// A whole backing varp.
    Varp(VarpId),
    /// A current or base skill level.
    Stat {
        /// Skill index.
        id: i32,
        /// True for the base level.
        base: bool,
    },
    /// An inventory item count.
    InvTotal {
        /// Inventory id.
        inv: i32,
        /// Object type.
        obj: i32,
    },
    /// An inventory category count.
    InvCat {
        /// Inventory id.
        inv: i32,
        /// Category id.
        category: i32,
    },
    /// The object in an inventory slot.
    InvSlot {
        /// Inventory id.
        inv: i32,
        /// Slot index.
        slot: i32,
    },
    /// Whether this world is members-only.
    Members,
    /// An unknown entry tile.
    Stand,
    /// An unknown procedure argument.
    Arg(u8),
    /// The one player's unique id.
    Uid,
    /// A layout result.
    Layout(LayoutKind),
    /// A fresh observation that can change between reads.
    Live(&'static str),
}
/// An observation's stable identity across sibling paths.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Atom {
    /// Observation source.
    pub kind: AtomKind,
    /// Suspension generation.
    pub epoch: u32,
    /// Earlier executions of the producing instruction on this path.
    pub nth: u32,
    /// Producing instruction.
    pub site: Site,
    /// How the caller can control this observation.
    pub class: CondClass,
    /// Initial inclusive numeric domain.
    pub bounds: (i32, i32),
}
/// Interned entry-local expressions. No value outlives its run.
#[derive(Debug, Default)]
pub struct Arena {
    /// Stable observation records.
    pub atoms: Vec<Atom>,
    /// Stable expression records.
    pub exprs: Vec<Expr>,
    /// Instructions that produced a random nearby coordinate.
    pub near: Vec<Site>,
}
impl Arena {
    /// Read an expression without indexing malformed input.
    pub fn expr(&self, id: ExprId) -> Option<&Expr> {
        self.exprs.get(id.0 as usize)
    }
    /// Read an observation without indexing malformed input.
    pub fn atom(&self, id: AtomId) -> Option<&Atom> {
        self.atoms.get(id.0 as usize)
    }
    /// Resolve a plain atom value.
    pub fn atom_of(&self, value: Value) -> Option<&Atom> {
        let Value::Sym(id) = value else {
            return None;
        };
        let Expr::Atom(atom) = self.expr(id)? else {
            return None;
        };
        self.atom(*atom)
    }
}
/// Comparison in engine integer order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CmpOp {
    /// Equal.
    Eq,
    /// Unequal.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
}
impl CmpOp {
    /// The complementary relation.
    pub const fn negate(self) -> Self {
        match self {
            Self::Eq => Self::Ne,
            Self::Ne => Self::Eq,
            Self::Lt => Self::Ge,
            Self::Le => Self::Gt,
            Self::Gt => Self::Le,
            Self::Ge => Self::Lt,
        }
    }
    /// The relation with operands exchanged.
    pub const fn reverse(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
            other => other,
        }
    }
    /// Compare concrete engine integers.
    pub const fn test(self, a: i32, b: i32) -> bool {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => a < b,
            Self::Le => a <= b,
            Self::Gt => a > b,
            Self::Ge => a >= b,
        }
    }
}
/// A complete branch predicate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pred {
    /// A relation between integer values.
    Cmp {
        /// Left value.
        lhs: Value,
        /// Relation.
        op: CmpOp,
        /// Right value.
        rhs: Value,
    },
    /// The keys that share one switch target.
    In {
        /// Switch key.
        of: Value,
        /// Distinct keys.
        set: Box<[i32]>,
    },
}
/// How the caller can control a predicate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CondClass {
    /// Observable account requirement.
    Requirement,
    /// Account state unavailable to the planner.
    Hidden,
    /// An entry argument or stand.
    Input,
    /// A changing observation.
    Live,
    /// An unmodelled value.
    Opaque,
}

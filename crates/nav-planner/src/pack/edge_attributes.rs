//! The EDGE attribute vocabulary: wire names and word widths.

/// V21 reserves six words for an EDGE attribute, including a future stand window.
pub const MAX_EDGE_ATTRIBUTE_WORDS: u8 = 6;

/// Edge-body attributes understood by this reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EdgeAttribute {
    Takeoff,
    PlayerRelative,
    Dir,
    OpenLoc,
    Approach,
    WalkThrough,
    Sequence,
}

impl EdgeAttribute {
    /// The canonical attribute-table order written by nav-bake.
    pub const ALL: [Self; 7] = [
        Self::Takeoff,
        Self::PlayerRelative,
        Self::Dir,
        Self::OpenLoc,
        Self::Approach,
        Self::WalkThrough,
        Self::Sequence,
    ];

    /// Canonical wire name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Takeoff => "takeoff",
            Self::PlayerRelative => "player_relative",
            Self::Dir => "dir",
            Self::OpenLoc => "open_loc",
            Self::Approach => "approach",
            Self::WalkThrough => "walk_through",
            Self::Sequence => "sequence",
        }
    }

    /// Word width in the EDGE attribute declaration.
    pub const fn words(self) -> u8 {
        match self {
            Self::Takeoff | Self::Approach => 3,
            Self::PlayerRelative | Self::WalkThrough => 0,
            Self::Dir | Self::OpenLoc | Self::Sequence => 1,
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|attribute| attribute.name() == name)
    }
}

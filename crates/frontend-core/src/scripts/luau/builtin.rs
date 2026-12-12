//! The first-party Luau scripts the product ships. Their sources are embedded,
//! read through the same manifest reader as imported files, and started from
//! memory: nothing is imported, written to disk or removable.

/// One shipped Luau script: its stable identity and its embedded source.
pub(in crate::scripts) struct BuiltinLuau {
    /// The persisted identity; assignments and settings bags key on it.
    pub(in crate::scripts) id: &'static str,
    pub(in crate::scripts) source: &'static str,
}

/// The shipped scripts this build offers. A script that needs a host
/// capability is listed only in a build that has it.
pub(in crate::scripts) static BUILTIN_LUAU_SCRIPTS: &[BuiltinLuau] = &[
    #[cfg(feature = "neural-combat")]
    BuiltinLuau {
        id: "kalphite_queen",
        source: include_str!("../../../../../docs/examples/kalphite_queen.luau"),
    },
];

pub(super) fn find(id: &str) -> Option<&'static BuiltinLuau> {
    BUILTIN_LUAU_SCRIPTS.iter().find(|entry| entry.id == id)
}

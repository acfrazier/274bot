//! The run state, a card's source and runtime, the loader shape and the
//! load stage — the small lifecycle enums the front ends name.

#[cfg(feature = "js")]
use script_js::LoadShape as ScriptLoadShape;
#[cfg(feature = "js")]
use script_js::LoadStage as ScriptLoadStage;

/// The script slot's lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScriptRunState {
    /// No script.
    Idle,
    /// The Load-setup window: spawned, not ready.
    Starting,
    /// Running.
    Running,
    /// Operator Pause, or the not-up gate.
    Paused,
    /// The Load-join window.
    Stopping,
    /// The run failed.
    Error,
}

impl ScriptRunState {
    pub(crate) fn from_script(state: script::RunState) -> Self {
        match state {
            script::RunState::Idle => Self::Idle,
            script::RunState::Starting => Self::Starting,
            script::RunState::Running => Self::Running,
            script::RunState::Paused => Self::Paused,
            script::RunState::Stopping => Self::Stopping,
            script::RunState::Error => Self::Error,
        }
    }

    pub(crate) fn to_script(self) -> script::RunState {
        match self {
            Self::Idle => script::RunState::Idle,
            Self::Starting => script::RunState::Starting,
            Self::Running => script::RunState::Running,
            Self::Paused => script::RunState::Paused,
            Self::Stopping => script::RunState::Stopping,
            Self::Error => script::RunState::Error,
        }
    }

    /// Starting, running or paused: a run a logout would interrupt.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Starting | Self::Running | Self::Paused)
    }

    /// Starting, running, paused or stopping: the run still owns its slot.
    /// This is the one definition of an "active script" for Stop eligibility
    /// and for tying a published script walk to its run.
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Paused | Self::Stopping
        )
    }
}

/// Where a script card's metadata came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardSource {
    /// The rs2b0t catalogue.
    Catalog,
    /// A loaded file.
    File,
    /// Built in.
    Builtin,
}

impl CardSource {
    pub(crate) fn from_script(source: script::ScriptSource) -> Self {
        match source {
            script::ScriptSource::Catalog => Self::Catalog,
            script::ScriptSource::File => Self::File,
            script::ScriptSource::Builtin => Self::Builtin,
        }
    }

    pub(crate) fn to_script(self) -> script::ScriptSource {
        match self {
            Self::Catalog => script::ScriptSource::Catalog,
            Self::File => script::ScriptSource::File,
            Self::Builtin => script::ScriptSource::Builtin,
        }
    }
}

/// The short badge a card paints for where its metadata came from.
pub fn source_badge(source: CardSource) -> &'static str {
    match source {
        CardSource::Catalog => "Catalog",
        CardSource::File => "File",
        CardSource::Builtin => "Builtin",
    }
}

/// How a card runs in the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardRuntime {
    /// An rs2b0t compat script.
    Compat,
    /// A compiled (native) card.
    Compiled,
    /// A native Luau script.
    Luau,
}

#[cfg(feature = "js")]
impl CardRuntime {
    pub(crate) fn from_script(kind: script::ScriptKind) -> Self {
        match kind {
            script::ScriptKind::Compat => Self::Compat,
            script::ScriptKind::Compiled => Self::Compiled,
        }
    }
}

#[cfg(feature = "js")]
/// Which loader a JS source belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadShape {
    /// Old rs2b0t `defineBot(...)` / manifest-flagged source.
    CompatDefineBot,
    /// Catalogue shape: a default-export bot subclass.
    CompatClass,
    /// Not a recognised bot shape.
    Reject,
}

#[cfg(feature = "js")]
impl LoadShape {
    pub(crate) fn from_script(shape: ScriptLoadShape) -> Self {
        match shape {
            ScriptLoadShape::CompatDefineBot => Self::CompatDefineBot,
            ScriptLoadShape::CompatClass => Self::CompatClass,
            ScriptLoadShape::Reject => Self::Reject,
        }
    }
}

#[cfg(any(feature = "js", feature = "luau"))]
/// Stage of a retained per-source load failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoadStage {
    /// Reading the file.
    Read,
    /// Parsing or transpiling it.
    ParseTranspile,
    /// Resolving its imports.
    ImportResolution,
    /// Loading it in the runtime.
    RuntimeLoad,
}

#[cfg(any(feature = "js", feature = "luau"))]
impl LoadStage {
    #[cfg(feature = "js")]
    pub(crate) fn from_script(stage: ScriptLoadStage) -> Self {
        match stage {
            ScriptLoadStage::Read => Self::Read,
            ScriptLoadStage::ParseTranspile => Self::ParseTranspile,
            ScriptLoadStage::ImportResolution => Self::ImportResolution,
            ScriptLoadStage::RuntimeLoad => Self::RuntimeLoad,
        }
    }

    /// The stage's label.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::ParseTranspile => "parse/transpile",
            Self::ImportResolution => "import",
            Self::RuntimeLoad => "runtime-load",
        }
    }
}

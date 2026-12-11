use std::time::Duration;

pub(crate) const SOFT_MEMORY_LIMIT_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const HARD_MEMORY_LIMIT_BYTES: usize = 17 * 1024 * 1024;
pub(crate) const DISPATCH_BUDGET: Duration = Duration::from_millis(600);
pub(crate) const LOAD_BUDGET: Duration = Duration::from_millis(50);
pub(crate) const HOOK_BUDGET: Duration = Duration::from_millis(50);
pub(crate) const NO_DEADLINE: u64 = u64::MAX;
pub(crate) const MEMORY_ERROR: &[u8] = b"not enough memory";
pub(crate) const LOST_ERROR: &str = "error in error handling";
pub(crate) const MAX_ERROR_BYTES: usize = 8 * 1024;
pub(crate) const MAX_LOG_LINE_BYTES: usize = 4 * 1024;
pub(crate) const MAX_LOG_LINES_PER_ENTRY: usize = 256;
pub(crate) const MAX_LOG_BYTES_PER_ENTRY: usize = 64 * 1024;
pub(crate) const MAX_LOG_QUEUE_LINES: usize = 1024;
pub(crate) const MAX_LOG_QUEUE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_TICK_OUTCOMES: usize = 256;

pub(crate) const GLOBAL_ALLOWLIST: &[&str] = &[
    "api",
    "scenario",
    "assert",
    "bit32",
    "buffer",
    "error",
    "getmetatable",
    "ipairs",
    "math",
    "next",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "string",
    "table",
    "tonumber",
    "tostring",
    "type",
    "typeof",
    "utf8",
    "xpcall",
];

/// The input-dependent base fast calls observed in the pinned Luau census, and
/// `unpack`, which rule C1 step 5 removes. In a safe environment the VM runs a
/// built-in fast call without a read of the global table, so each is switched
/// off: its call reads the global, and `unpack` then raises. A source that
/// writes one of these names makes it no built-in at all.
pub(crate) const DISABLED_BUILTINS: &[&str] = &[
    "assert",
    "getmetatable",
    "rawget",
    "rawlen",
    "rawset",
    "select",
    "setmetatable",
    "tonumber",
    "tostring",
    "unpack",
];

/// Libraries with no fast call at all. The compiler emits a fast call of
/// `lib.fn` while `lib` is an unwritten global, but it honors a disabled
/// `lib.fn` only while `fn` is unwritten too (`luau0-src` 0.22.0+luau740,
/// `Compiler/src/Builtins.cpp:53,415-424`). So `max = false` re-enabled the fast
/// `math.max` past its N_v guard, and `create = 1` re-enabled `vector.create`,
/// which is off the allow-list (review R1 of SLICE-L3-1125). A mutable library
/// global is never a built-in object (`Builtins.cpp:46,53`), so each call of
/// these libraries is an ordinary call with a check before it.
/// - `math`, `bit32`, `string`, `table`: each has a fast call that is not
///   constant-time (`max`, `min`, `band`, `bor`, `btest`, `bxor`, `byte`,
///   `char`, `sub`, `insert`, `unpack`).
/// - `vector`, `integer`: never loaded; `integer` fast calls also need a flag
///   that the crate does not set.
///
/// `utf8` has no fast call. `buffer` has only constant-time fast calls.
pub(crate) const NO_FAST_CALL_LIBRARIES: &[&str] =
    &["bit32", "integer", "math", "string", "table", "vector"];

pub(crate) const LATCH_EMPTY: u8 = 0;
pub(crate) const LATCH_SELF_STOP: u8 = 1;
pub(crate) const LATCH_WATCHDOG: u8 = 2;
pub(crate) const LATCH_MEMORY: u8 = 3;
pub(crate) const LATCH_INTERNAL: u8 = 4;
/// A Stop of a control thread asked the run to end the entry in flight
/// (ADR 0023 item 29). Not a verdict: the Stop that follows runs `onStop`.
pub(crate) const LATCH_STOP_REQUEST: u8 = 5;

pub(crate) const PHASE_SETUP: u8 = 0;
pub(crate) const PHASE_LOAD: u8 = 1;
pub(crate) const PHASE_TICK: u8 = 2;
pub(crate) const PHASE_PAINT: u8 = 3;
pub(crate) const PHASE_HOOK: u8 = 4;

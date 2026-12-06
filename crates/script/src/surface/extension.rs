//! Bounded, plain-value protocol between one surface run and its host.
//!
//! The dock carries no gameplay API. The slot owns its lifecycle, and the host
//! consumes only calls that an accepted Tick dispatch committed.

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::AtomicBool;

mod dock;

/// Maximum calls retained in either dispatch staging or the host queue.
pub const EXTENSION_QUEUE_CAPACITY: usize = 64;
/// Maximum nesting depth in one extension argument.
pub const EXTENSION_MAX_DEPTH: usize = 8;
/// Maximum scalar leaves in one extension argument.
pub const EXTENSION_MAX_LEAVES: usize = 256;
/// Maximum encoded size of one extension argument.
pub const EXTENSION_MAX_BYTES: usize = 64 * 1024;
/// Maximum bytes in a fault detail or namespace label.
pub const EXTENSION_MAX_TEXT_BYTES: usize = 160;

/// Maximum live request handles retained by one run.
pub const EXTENSION_MAX_HANDLES: usize = 256;
/// The identity of one admitted VM run and its private dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RunBinding {
    /// The lifetime identity of the slot.
    pub slot_incarnation: u64,
    /// The runtime generation admitted for this Start.
    pub run_key: u64,
    /// The host-issued identity of this dock.
    pub dock_id: u64,
}

impl RunBinding {
    /// Make an immutable identity for one admitted Start.
    pub const fn new(slot_incarnation: u64, run_key: u64, dock_id: u64) -> Self {
        Self {
            slot_incarnation,
            run_key,
            dock_id,
        }
    }
}

/// A bounded, VM-free value carried by an extension call or header.
#[derive(Debug, Clone, PartialEq)]
pub enum ExtensionValue {
    /// Named fields in source order.
    Named(Vec<(String, Self)>),
    /// Positional values in source order.
    List(Vec<Self>),
    /// UTF-8 text.
    String(String),
    /// Boolean value.
    Boolean(bool),
    /// Signed integer value.
    Integer(i64),
    /// Finite floating-point value.
    Number(f64),
}
/// A host-declared extension function and its fixed call mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionFunction {
    /// Canonical dotted name.
    pub name: &'static str,
    /// Request, await, or terminal finish behavior.
    pub mode: ExtensionMode,
}

impl ExtensionFunction {
    /// Declare one function without a script-provided closure.
    pub const fn new(name: &'static str, mode: ExtensionMode) -> Self {
        Self { name, mode }
    }
}

/// One host-declared constant in a named extension namespace.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionConstant {
    /// Constant name within its namespace.
    pub name: &'static str,
    /// Plain, bounded constant data.
    pub value: ExtensionValue,
}

impl ExtensionConstant {
    /// Declare one immutable plain constant.
    pub fn new(name: &'static str, value: ExtensionValue) -> Self {
        Self { name, value }
    }
}

/// A host-declared namespace with plain immutable constants.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionNamespace {
    /// Canonical dotted path below `scenario`.
    pub name: &'static str,
    /// Constants exported by this namespace.
    pub constants: Vec<ExtensionConstant>,
}

impl ExtensionNamespace {
    /// Declare one namespace and its immutable constants.
    pub fn new(name: &'static str, constants: Vec<ExtensionConstant>) -> Self {
        Self { name, constants }
    }
}

/// A failed conversion from a plain extension value to JSON or bounded data.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExtensionValueError {
    /// A floating-point value was not finite.
    #[error("number must be finite")]
    NonFiniteNumber,
    /// A named value repeated one key.
    #[error("named value contains duplicate key `{0}`")]
    DuplicateKey(String),
    /// A value exceeded the safe conversion depth.
    #[error("value exceeds the conversion depth limit")]
    TooDeep,
    /// A value exceeded the scalar count.
    #[error("value exceeds the scalar-leaf limit")]
    TooManyLeaves,
    /// A value exceeded the encoded-byte bound.
    #[error("value exceeds the encoded-byte limit")]
    TooLarge,
    /// A name or label exceeded its UTF-8 byte bound.
    #[error("text exceeds the UTF-8 byte limit")]
    TextTooLong,
}

impl ExtensionValue {
    /// Convert a plain value into JSON without executing or interpreting it.
    pub fn into_json(self) -> Result<serde_json::Value, ExtensionValueError> {
        self.into_json_at(0)
    }

    /// Validate the extension argument bounds without copying or allocating.
    pub fn validate_bounded(&self) -> Result<(), ExtensionValueError> {
        ValueBudget::default().visit(self, 0)
    }

    fn into_json_at(self, depth: usize) -> Result<serde_json::Value, ExtensionValueError> {
        if depth > 16 {
            return Err(ExtensionValueError::TooDeep);
        }
        match self {
            Self::Named(fields) => {
                let mut object = serde_json::Map::new();
                for (key, value) in fields {
                    if object.contains_key(&key) {
                        return Err(ExtensionValueError::DuplicateKey(key));
                    }
                    object.insert(key, value.into_json_at(depth + 1)?);
                }
                Ok(serde_json::Value::Object(object))
            }
            Self::List(values) => values
                .into_iter()
                .map(|value| value.into_json_at(depth + 1))
                .collect::<Result<Vec<_>, _>>()
                .map(serde_json::Value::Array),
            Self::String(value) => Ok(serde_json::Value::String(value)),
            Self::Boolean(value) => Ok(serde_json::Value::Bool(value)),
            Self::Integer(value) => Ok(serde_json::Value::Number(value.into())),
            Self::Number(value) => serde_json::Number::from_f64(value)
                .map(serde_json::Value::Number)
                .ok_or(ExtensionValueError::NonFiniteNumber),
        }
    }
}

#[derive(Default)]
struct ValueBudget {
    leaves: usize,
    bytes: usize,
}

impl ValueBudget {
    fn visit(&mut self, value: &ExtensionValue, depth: usize) -> Result<(), ExtensionValueError> {
        if depth > EXTENSION_MAX_DEPTH {
            return Err(ExtensionValueError::TooDeep);
        }
        match value {
            ExtensionValue::Named(fields) => self.visit_named(fields, depth)?,
            ExtensionValue::List(values) => self.visit_list(values, depth)?,
            ExtensionValue::String(value) => self.scalar(json_string_len(value))?,
            ExtensionValue::Boolean(value) => self.scalar(if *value { 4 } else { 5 })?,
            ExtensionValue::Integer(value) => self.scalar(integer_encoded_len(*value))?,
            ExtensionValue::Number(value) => {
                if !value.is_finite() {
                    return Err(ExtensionValueError::NonFiniteNumber);
                }
                self.scalar(24)?;
            }
        }
        Ok(())
    }

    /// Charge a named value's braces, separators, keys and fields.
    fn visit_named(
        &mut self,
        fields: &[(String, ExtensionValue)],
        depth: usize,
    ) -> Result<(), ExtensionValueError> {
        self.add_bytes(2)?;
        for (index, (key, value)) in fields.iter().enumerate() {
            if key.len() > EXTENSION_MAX_TEXT_BYTES {
                return Err(ExtensionValueError::TextTooLong);
            }
            if index > 0 {
                self.add_bytes(1)?;
            }
            self.add_bytes(json_string_len(key).saturating_add(1))?;
            self.visit(value, depth + 1)?;
        }
        Ok(())
    }

    /// Charge a list value's brackets, separators and elements.
    fn visit_list(
        &mut self,
        values: &[ExtensionValue],
        depth: usize,
    ) -> Result<(), ExtensionValueError> {
        self.add_bytes(2)?;
        for (index, value) in values.iter().enumerate() {
            if index > 0 {
                self.add_bytes(1)?;
            }
            self.visit(value, depth + 1)?;
        }
        Ok(())
    }

    fn scalar(&mut self, bytes: usize) -> Result<(), ExtensionValueError> {
        self.leaves = self.leaves.saturating_add(1);
        if self.leaves > EXTENSION_MAX_LEAVES {
            return Err(ExtensionValueError::TooManyLeaves);
        }
        self.add_bytes(bytes)
    }

    fn add_bytes(&mut self, bytes: usize) -> Result<(), ExtensionValueError> {
        self.bytes = self.bytes.saturating_add(bytes);
        if self.bytes > EXTENSION_MAX_BYTES {
            return Err(ExtensionValueError::TooLarge);
        }
        Ok(())
    }
}

fn integer_encoded_len(value: i64) -> usize {
    let mut magnitude = i128::from(value).abs();
    let mut digits = 1;
    while magnitude >= 10 {
        magnitude /= 10;
        digits += 1;
    }
    digits + usize::from(value < 0)
}

fn json_string_len(value: &str) -> usize {
    let mut bytes = 2usize;
    for character in value.chars() {
        bytes = bytes.saturating_add(match character {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{08}' | '\u{0c}' => 2,
            character if character <= '\u{1f}' => 6,
            character => character.len_utf8(),
        });
    }
    bytes
}

/// The lifecycle entry that attempted an extension operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionEntry {
    /// VM setup before source loading.
    Setup,
    /// Top-level source execution.
    Load,
    /// The ordinary script Tick.
    Tick,
    /// The paint callback.
    Paint,
    /// The Stop hook.
    Hook,
}

/// How the VM and host exchange one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionMode {
    /// Queue one request and return its sequence as a host handle.
    Request,
    /// Queue one request and suspend until its matching payload arrives.
    Await,
    /// Queue the terminal request, seal admissions, and suspend forever.
    Finish,
}

/// One committed plain-value call from a surface run.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionCall {
    /// The run that owns this request.
    pub binding: RunBinding,
    /// Monotonic request identity within the dock.
    pub sequence: u64,
    /// The VM entry that staged the request.
    pub entry: ExtensionEntry,
    /// Canonical dotted function name supplied by the host registry.
    pub name: &'static str,
    /// The declared call mode.
    pub mode: ExtensionMode,
    /// The converted arguments, with no VM handles.
    pub arguments: ExtensionValue,
}

/// The only values that can resume an awaited extension call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionPayload {
    /// The host completed the operation without a value.
    Unit,
    /// A probe returned one Boolean value.
    Boolean(bool),
}

/// The durable first-fault classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionFaultCode {
    /// A retained Start tried to claim an already-claimed dock.
    AlreadyClaimed,
    /// A caller used a different run identity.
    WrongBinding,
    /// An operation ran outside Tick.
    WrongEntry,
    /// A function name is not present in the host registry.
    UnknownFunction,
    /// An argument could not be converted to bounded plain data.
    Conversion,
    /// A bounded staging or host queue is full.
    Capacity,
    /// A call followed Finish or host sealing.
    PostSeal,
    /// A call followed revocation or close.
    Revoked,
    /// The extension protocol received an inconsistent transition.
    Protocol,
    /// Gameplay work was attempted after the host fence.
    PostFreezeGameplay,
    /// The host supplied stale or duplicate completion ownership.
    HostProtocol,
    /// A scenario Tick raised an uncaught error (LD2 V08). An ordinary
    /// script keeps its last-error behaviour; a scenario run fails.
    UncaughtError,
}

/// UTF-8 diagnostic stored inline at the protocol's fixed text bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundedText {
    bytes: [u8; EXTENSION_MAX_TEXT_BYTES],
    len: u8,
}

impl BoundedText {
    /// Copy the longest complete UTF-8 prefix that fits the fixed bound.
    pub fn new(value: &str) -> Self {
        let mut len = value.len().min(EXTENSION_MAX_TEXT_BYTES);
        while !value.is_char_boundary(len) {
            len -= 1;
        }
        let mut bytes = [0; EXTENSION_MAX_TEXT_BYTES];
        bytes[..len].copy_from_slice(&value.as_bytes()[..len]);
        Self {
            bytes,
            len: len as u8,
        }
    }

    /// Read the retained text without allocation.
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..usize::from(self.len)])
            .expect("BoundedText only stores a UTF-8 prefix")
    }
}

impl From<&str> for BoundedText {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for BoundedText {
    fn from(value: String) -> Self {
        Self::new(&value)
    }
}

impl std::fmt::Display for BoundedText {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}
/// One immutable, binding-first failure record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionFault {
    /// The dock's owning execution.
    pub binding: RunBinding,
    /// The call sequence, when a call already had one.
    pub sequence: Option<u64>,
    /// The lifecycle entry that observed the failure.
    pub entry: ExtensionEntry,
    /// The stable failure category.
    pub code: ExtensionFaultCode,
    /// Bounded diagnostic text.
    pub detail: BoundedText,
}

/// Why the slot or VM closed this dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionEndCause {
    /// The slot completed an ordinary Stop.
    Stopped,
    /// The run completed its own terminal operation.
    Completed,
    /// The runtime or extension failed.
    Failed,
    /// The owner revoked the run.
    Cancelled,
    /// The admitted Load did not produce a run.
    LoadFailed,
}

/// A bounded failure from the ordinary Stop hook.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionHookFailure {
    /// Stable Luau failure code.
    pub code: BoundedText,
    /// Bounded error detail.
    pub detail: BoundedText,
}

impl ExtensionHookFailure {
    /// Store a bounded ordinary Stop-hook failure.
    pub fn new(code: &str, detail: &str) -> Self {
        Self {
            code: BoundedText::new(code),
            detail: BoundedText::new(detail),
        }
    }
}

/// Counts bounded records discarded when the VM closed its dock.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionDisposalCounts {
    /// Calls discarded from dispatch staging.
    pub staged: usize,
    /// Calls discarded from the host queue.
    pub queued: usize,
    /// Whether one completion payload was discarded.
    pub completion: bool,
    /// Request handles discarded before the script consumed or finished them.
    pub handles: usize,
}

/// Typed terminal record retained after the dock closes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionEnd {
    /// The execution whose VM ended.
    pub binding: RunBinding,
    /// The terminal cause.
    pub cause: ExtensionEndCause,
    /// Whether the VM was dropped before this record was published.
    pub vm_dropped: bool,
    /// Failure from the ordinary onStop hook, if one occurred.
    pub hook_failure: Option<ExtensionHookFailure>,
    /// The durable first extension fault, if one occurred.
    pub first_fault: Option<ExtensionFault>,
    /// A bounded setup/Load diagnostic, if setup failed.
    pub load_error: Option<BoundedText>,
    /// Queue and completion disposal counts.
    pub disposal_counts: ExtensionDisposalCounts,
}

impl ExtensionEnd {
    /// Make a terminal record for one run.
    pub fn new(binding: RunBinding, cause: ExtensionEndCause) -> Self {
        Self {
            binding,
            cause,
            vm_dropped: false,
            hook_failure: None,
            first_fault: None,
            load_error: None,
            disposal_counts: ExtensionDisposalCounts::default(),
        }
    }

    /// Test a normal terminal cause and a fault-free, fully drained closed end.
    pub fn is_clean_end(&self, binding: RunBinding, expected: ExtensionEndCause) -> bool {
        self.binding == binding
            && matches!(
                expected,
                ExtensionEndCause::Stopped | ExtensionEndCause::Completed
            )
            && self.cause == expected
            && self.vm_dropped
            && self.hook_failure.is_none()
            && self.first_fault.is_none()
            && self.load_error.is_none()
            && self.disposal_counts == ExtensionDisposalCounts::default()
    }
}

/// A rejected dock transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ExtensionError {
    /// The dock has no claimed execution.
    #[error("extension dock has no claimed execution")]
    NotClaimed,
    /// The Start already claimed this dock.
    #[error("this Start already ran")]
    AlreadyClaimed,
    /// The operation used a different execution identity.
    #[error("extension run binding does not match")]
    WrongBinding,
    /// The operation tried to use a full queue.
    #[error("extension queue is full")]
    Capacity,
    /// The operation tried to use an invalid awaited-call transition.
    #[error("extension completion does not match the pending await")]
    CompletionMismatch,
    /// The dock no longer accepts calls.
    #[error("extension dock is sealed or closed")]
    Sealed,
    /// The host revoked this run.
    #[error("extension run was revoked")]
    Revoked,
    /// The dock already retains its terminal record.
    #[error("extension dock already has an end record")]
    AlreadyClosed,
    /// Argument data exceeded a plain-value bound.
    #[error("extension argument is not valid bounded plain data")]
    InvalidValue,
    /// The dock rejected an inconsistent protocol transition.
    #[error("extension protocol transition is invalid")]
    Protocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExtensionHandleState {
    Staged,
    Queued,
    Taken,
    Awaiting,
}

struct ExtensionHandle {
    sequence: u64,
    state: ExtensionHandleState,
}
struct DockState {
    binding: Option<RunBinding>,
    claimed: bool,
    sealed: bool,
    finished: bool,
    closed: bool,
    next_sequence: u64,
    sequence_exhausted: bool,
    staged: VecDeque<ExtensionCall>,
    queued: VecDeque<ExtensionCall>,
    handles: VecDeque<ExtensionHandle>,
    staged_awaiting: Option<u64>,
    staged_await_handle: Option<u64>,
    awaiting: Option<u64>,
    await_delivered: bool,
    completion: Option<(u64, ExtensionPayload)>,
    staged_finish: bool,
    disposed: ExtensionDisposalCounts,
    first_fault: Option<ExtensionFault>,
    end: Option<ExtensionEnd>,
}

/// One bounded bridge between a VM and its host owner.
pub struct ExtensionDock {
    state: Mutex<DockState>,
    fenced: AtomicBool,
    revoked: AtomicBool,
}

impl std::fmt::Debug for ExtensionDock {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExtensionDock")
            .field("binding", &self.binding())
            .field("fenced", &self.is_fenced())
            .field("has_fault", &self.fault().is_some())
            .field("has_end", &self.end().is_some())
            .finish()
    }
}

impl Default for ExtensionDock {
    fn default() -> Self {
        Self::new()
    }
}

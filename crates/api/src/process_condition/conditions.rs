use super::*;

/// `(process_incarnation, code)`: at most one latched condition per code per
/// incarnation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConditionId {
    incarnation: ProcessIncarnation,
    code: ProcessServiceCode,
}

impl ConditionId {
    /// The id for `code` in `incarnation`.
    pub const fn new(incarnation: ProcessIncarnation, code: ProcessServiceCode) -> Self {
        Self { incarnation, code }
    }

    /// The incarnation.
    pub const fn incarnation(self) -> ProcessIncarnation {
        self.incarnation
    }

    /// The code.
    pub const fn code(self) -> ProcessServiceCode {
        self.code
    }
}

/// Upper bound of a [`Diagnostic`] in bytes.
pub const DIAGNOSTIC_MAX_BYTES: usize = 256;

/// Optional redacted diagnostic text, at most [`DIAGNOSTIC_MAX_BYTES`] of
/// UTF-8. Stable code and cause control behaviour; this text does not.
#[derive(Debug, PartialEq, Eq)]
pub struct Diagnostic(Box<str>);

impl Diagnostic {
    /// Build a diagnostic from already-redacted text, truncating on a char
    /// boundary to the bound. The caller redacts credentials and private
    /// payloads through [`crate::hostlog::redact`] before calling.
    pub fn bounded(text: &str) -> Self {
        let mut end = text.len().min(DIAGNOSTIC_MAX_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Self(Box::from(&text[..end]))
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A latched process-service condition (§26 §3.1): accessor-based, with no
/// per-slot fan-out, Client pointer, reactor handle, cancellation token or
/// transport acknowledgement.
#[derive(Debug, PartialEq, Eq)]
pub struct ProcessServiceCondition {
    id: ConditionId,
    cause: ConditionCause,
    detected_at: ProcessTime,
    diagnostic: Option<Diagnostic>,
}

impl ProcessServiceCondition {
    /// A condition detected at `detected_at` (process time) with `cause`.
    pub const fn new(
        id: ConditionId,
        cause: ConditionCause,
        detected_at: ProcessTime,
        diagnostic: Option<Diagnostic>,
    ) -> Self {
        Self {
            id,
            cause,
            detected_at,
            diagnostic,
        }
    }

    /// `(process_incarnation, code)`.
    pub const fn id(&self) -> ConditionId {
        self.id
    }

    /// The code; it determines the service.
    pub const fn code(&self) -> ProcessServiceCode {
        self.id.code
    }

    /// Why.
    pub const fn cause(&self) -> ConditionCause {
        self.cause
    }

    /// Process time of detection.
    pub const fn detected_at(&self) -> ProcessTime {
        self.detected_at
    }

    /// Always true for these codes.
    pub const fn restart_required(&self) -> bool {
        self.id.code.restart_required()
    }

    /// The bounded, redacted diagnostic, if any.
    pub fn diagnostic(&self) -> Option<&str> {
        self.diagnostic.as_ref().map(Diagnostic::as_str)
    }

    /// The exact operator text for this condition's code.
    pub const fn operator_text(&self) -> &'static str {
        self.id.code.operator_text()
    }
}

impl fmt::Display for ProcessServiceCondition {
    /// The one process-condition log record (§26 §3.3): identity, code, cause
    /// and detection time.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "process condition code={} cause={} detected_at_ms={} incarnation={:?} restart_required=true",
            self.id.code.code(),
            self.cause.label(),
            self.detected_at.as_duration().as_millis(),
            self.id.incarnation
        )?;
        if let Some(diagnostic) = &self.diagnostic {
            write!(
                f,
                " diagnostic={diagnostic:?}",
                diagnostic = diagnostic.as_str()
            )?;
        }
        Ok(())
    }
}

/// Why a publication into the ledger was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PublishError {
    /// The condition belongs to another process incarnation; composition
    /// fences obsolete-incarnation notifications before publication.
    #[error("process condition from another incarnation; not current health")]
    StaleIncarnation,
    /// This code is already latched for this incarnation; the first
    /// publication stands.
    #[error("process condition {0} already latched for this incarnation")]
    AlreadyLatched(ProcessServiceCode),
}

/// Upper bound of entries a snapshot borrows (§26 §3.1: at most three).
pub const MAX_CONDITIONS: usize = ProcessServiceCode::ALL.len();

/// The per-incarnation ledger of latched conditions: at most one per code,
/// never cleared before process exit. T1's composition owns it; T3 borrows
/// its snapshot.
#[derive(Debug)]
pub struct ProcessConditions {
    incarnation: ProcessIncarnation,
    entries: [Option<ProcessServiceCondition>; MAX_CONDITIONS],
}

impl ProcessConditions {
    /// An empty ledger for `incarnation`.
    pub const fn new(incarnation: ProcessIncarnation) -> Self {
        Self {
            incarnation,
            entries: [None, None, None],
        }
    }

    /// The incarnation this ledger describes.
    pub const fn incarnation(&self) -> ProcessIncarnation {
        self.incarnation
    }

    const fn index(code: ProcessServiceCode) -> usize {
        match code {
            ProcessServiceCode::ReactorUnavailable => 0,
            ProcessServiceCode::ResolverUnavailable => 1,
            ProcessServiceCode::WorkAdmissionUnavailable => 2,
        }
    }

    /// Latch `condition`. Refused for another incarnation or a code already
    /// latched; a refusal changes nothing.
    pub fn publish(&mut self, condition: ProcessServiceCondition) -> Result<(), PublishError> {
        if condition.id.incarnation != self.incarnation {
            return Err(PublishError::StaleIncarnation);
        }
        let slot = &mut self.entries[Self::index(condition.code())];
        if slot.is_some() {
            return Err(PublishError::AlreadyLatched(condition.code()));
        }
        *slot = Some(condition);
        Ok(())
    }

    /// The latched condition for `code`, if any.
    pub fn latched(&self, code: ProcessServiceCode) -> Option<&ProcessServiceCondition> {
        self.entries[Self::index(code)].as_ref()
    }

    /// Whether any latched condition affects `capability`.
    pub fn blocks(&self, capability: ProcessCapability) -> Option<&ProcessServiceCondition> {
        self.entries
            .iter()
            .flatten()
            .find(|condition| condition.code().affects(capability))
    }

    /// Every latched condition, oldest code first; at most three.
    pub fn snapshot(&self) -> impl Iterator<Item = &ProcessServiceCondition> {
        self.entries.iter().flatten()
    }

    /// Decide admission of an operation needing `capability` for the request
    /// `identity`: refused with the exact condition while latched.
    pub fn admit(
        &self,
        capability: ProcessCapability,
        request: Option<RequestId>,
        scope: Scope,
    ) -> Result<(), AdmissionRefusal> {
        match self.blocks(capability) {
            Some(condition) => Err(AdmissionRefusal::Unavailable(UnavailableRefusal {
                condition: condition.id,
                capability,
                request,
                scope,
            })),
            None => Ok(()),
        }
    }

    /// Whether an automatic retry needing `capability` may be scheduled:
    /// never while the capability is blocked (§26 §3.2: suppress until
    /// process restart).
    pub fn retry_allowed(&self, capability: ProcessCapability) -> bool {
        self.blocks(capability).is_none()
    }
}

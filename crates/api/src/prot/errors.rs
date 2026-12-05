/// A refusal before any output cursor or cipher state changes.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PacketError {
    /// An integer cannot be represented by its wire field or protocol domain.
    #[error("{field} value {value} is outside {min}..={max}")]
    IntegerOutOfRange {
        /// The packet field.
        field: &'static str,
        /// The rejected value.
        value: i64,
        /// The inclusive minimum.
        min: i64,
        /// The inclusive maximum.
        max: i64,
    },
    /// The engine cannot decode this account name.
    #[error("invalid base-37 account name {0}")]
    InvalidName(i64),
    /// The report reason is not one of the twelve engine reasons.
    #[error("invalid abuse reason {0}")]
    InvalidAbuseReason(i32),
    /// A body exceeds its framing or decoder limit.
    #[error("packet body has {length} bytes, maximum {max}")]
    BodyTooLong {
        /// The rejected body length.
        length: usize,
        /// The applicable maximum.
        max: usize,
    },
    /// A packet has an incomplete or unsupported internal shape.
    #[error("invalid packet shape: {0}")]
    InvalidShape(&'static str),
    /// Text cannot pass through the client codec without loss or truncation.
    #[error("chat text is not representable within the client codec's 80-character limit")]
    InvalidText,
    /// A cheat is absent from the selected catalog or has invalid arguments.
    #[error("invalid catalog cheat: {0}")]
    InvalidCheat(String),
    /// Catalog validation and the live session select different revisions.
    #[error("packet catalog revision differs from the session revision")]
    RevisionMismatch,
}

/// The engine's framing limit, separate from each decoder's internal shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketLength {
    /// An exact fixed body size.
    Fixed(usize),
    /// An unsigned one-byte prefix.
    VarByte,
    /// A two-byte prefix, with the engine's 1600-byte ceiling.
    VarShort,
}

impl PacketLength {
    /// Validate a body before writing its opcode or its length prefix.
    pub fn validate(self, length: usize) -> Result<(), PacketError> {
        match self {
            Self::Fixed(expected) if length != expected => {
                Err(PacketError::InvalidShape("fixed body length"))
            }
            Self::VarByte if length > 255 => Err(PacketError::BodyTooLong { length, max: 255 }),
            Self::VarShort if length > 1600 => Err(PacketError::BodyTooLong { length, max: 1600 }),
            _ => Ok(()),
        }
    }
}

/// An account name accepted by `JString.fromBase37` in the selected engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Base37Name(i64);

impl Base37Name {
    /// Reject zero, negative names, trailing base-37 zeroes and names of 13 digits.
    pub fn new(value: i64) -> Result<Self, PacketError> {
        if value <= 0 || value >= 6_582_952_005_840_035_281 || value % 37 == 0 {
            return Err(PacketError::InvalidName(value));
        }
        Ok(Self(value))
    }

    /// The validated eight-byte wire value.
    pub fn value(self) -> i64 {
        self.0
    }
}

/// The twelve reasons accepted by `ReportAbuseHandler`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AbuseReason {
    /// Offensive language.
    OffensiveLanguage = 0,
    /// Item scamming.
    ItemScamming = 1,
    /// Password scamming.
    PasswordScamming = 2,
    /// Bug abuse.
    BugAbuse = 3,
    /// Staff impersonation.
    StaffImpersonation = 4,
    /// Account sharing or trading.
    AccountSharing = 5,
    /// Macroing.
    Macroing = 6,
    /// Multiple logging in.
    MultipleLoggingIn = 7,
    /// Encouraging rule breaking.
    EncouragingRuleBreaking = 8,
    /// Misuse of customer support.
    CustomerSupportMisuse = 9,
    /// Advertising websites.
    WebsiteAdvertising = 10,
    /// Real-world trading.
    RealWorldTrading = 11,
}

impl AbuseReason {
    /// The validated one-byte wire reason.
    pub fn value(self) -> u8 {
        self as u8
    }
}

impl TryFrom<i32> for AbuseReason {
    type Error = PacketError;

    fn try_from(value: i32) -> Result<Self, Self::Error> {
        const REASONS: [AbuseReason; 12] = [
            AbuseReason::OffensiveLanguage,
            AbuseReason::ItemScamming,
            AbuseReason::PasswordScamming,
            AbuseReason::BugAbuse,
            AbuseReason::StaffImpersonation,
            AbuseReason::AccountSharing,
            AbuseReason::Macroing,
            AbuseReason::MultipleLoggingIn,
            AbuseReason::EncouragingRuleBreaking,
            AbuseReason::CustomerSupportMisuse,
            AbuseReason::WebsiteAdvertising,
            AbuseReason::RealWorldTrading,
        ];
        usize::try_from(value)
            .ok()
            .and_then(|index| REASONS.get(index).copied())
            .ok_or(PacketError::InvalidAbuseReason(value))
    }
}

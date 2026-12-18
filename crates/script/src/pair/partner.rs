//! v1 `PartnerTrade.js` predicates and first-screen decisions: partner-name
//! matching, settings parsers and the receiver/giver offer-screen answer.

use crate::tile::{network_tile, Tile};
use std::rc::Rc;

/// One posted other-player row, borrowed from the page: its rendered
/// distance, its path-head facts and its targeting identity.
#[derive(Clone, Copy, Debug)]
pub struct PlayerRef<'a> {
    pub name: &'a str,
    pub level: i32,
    pub distance: i32,
    pub in_combat: bool,
    pub actions: &'a [Rc<str>],
    pub target_kind: i32,
    pub target_index: i32,
    /// The primary animation id, `-1` for none.
    pub animation: i32,
    /// Positive only when the path-head coordinates were posted.
    pub network_size: i32,
    pub network_x: i32,
    pub network_z: i32,
}

impl PlayerRef<'_> {
    /// The posted path head, absent for a row without one.
    pub fn network_tile(&self) -> Option<Tile> {
        network_tile(
            self.network_x,
            self.network_z,
            self.level,
            self.network_size,
        )
    }
}

/// Frozen `DEFAULT_TRADE_RANGE`.
pub const DEFAULT_TRADE_RANGE: i32 = 2;
/// Frozen `MULE_MODE_OPTIONS` settings labels.
pub const MULE_MODE_OPTIONS: [&str; 5] = ["Off", "Gatherer", "Mule", "Cooker", "Supplier"];

/// GatheringBot partner role (`MuleMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MuleMode {
    Off,
    Gatherer,
    Mule,
    Cooker,
    Supplier,
}

impl MuleMode {
    /// A `MuleMode` value as the frozen `===` checks see it; anything else is no role.
    pub fn from_mode(mode: &str) -> Self {
        match mode {
            "gatherer" => Self::Gatherer,
            "mule" => Self::Mule,
            "cooker" => Self::Cooker,
            "supplier" => Self::Supplier,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Gatherer => "gatherer",
            Self::Mule => "mule",
            Self::Cooker => "cooker",
            Self::Supplier => "supplier",
        }
    }
}

/// Comma-separated settings string to trimmed, non-empty partner names.
pub fn parse_partner_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// Strip the frozen `Trade.ts` offer-screen header into a bare display name.
pub fn parse_trade_partner_header(header: &str) -> Option<String> {
    let mut name = header.trim_matches(is_ecmascript_whitespace);
    if name.is_empty() {
        return None;
    }
    if let Some(colon) = name.find(':') {
        name = name[colon + 1..].trim_matches(is_ecmascript_whitespace);
    } else if let Some(rest) = strip_trading_with(name) {
        name = rest.trim_matches(is_ecmascript_whitespace);
    }
    (!name.is_empty()).then(|| name.to_owned())
}

fn strip_trading_with(name: &str) -> Option<&str> {
    const PREFIX: &str = "trading with";
    let prefix = name.get(..PREFIX.len())?;
    let rest = name.get(PREFIX.len()..)?;
    if !prefix.eq_ignore_ascii_case(PREFIX)
        || !rest.chars().next().is_some_and(is_ecmascript_whitespace)
    {
        return None;
    }
    let start = rest
        .char_indices()
        .find_map(|(index, character)| (!is_ecmascript_whitespace(character)).then_some(index))
        .unwrap_or(rest.len());
    Some(&rest[start..])
}

fn is_ecmascript_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{0009}'..='\u{000D}'
            | '\u{0020}'
            | '\u{00A0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200A}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

/// Trimmed, case-insensitive name equality.
pub fn names_match(a: &str, b: &str) -> bool {
    a.trim().to_lowercase() == b.trim().to_lowercase()
}

/// `name` is one of `partners` (trimmed, case-insensitive); no name never is.
pub fn is_configured_partner(name: Option<&str>, partners: &[String]) -> bool {
    let Some(name) = name.filter(|name| !name.trim().is_empty()) else {
        return false;
    };
    partners.iter().any(|partner| names_match(partner, name))
}

/// One offer slot: a name (or none) and its count.
pub struct OfferSlot {
    pub name: Option<String>,
    pub count: f64,
}

/// Sum of slot counts (at least 1 each) whose name equals `item_name`.
/// A NaN count poisons the sum, as JS `Math.max(1, NaN)` does.
pub fn count_offer_by_name(items: &[OfferSlot], item_name: &str) -> f64 {
    items
        .iter()
        .filter(|slot| names_match(slot.name.as_deref().unwrap_or(""), item_name))
        .map(|slot| {
            if slot.count.is_nan() {
                f64::NAN
            } else {
                slot.count.max(1.0)
            }
        })
        .sum()
}

/// Receiver side of the first trade screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReceiverOfferDecision {
    WaitHeader,
    Decline(String),
    WaitOffer,
    Accept,
}

/// Frozen `decideReceiverOfferScreen`. `<= 0` is false for NaN in JS, so
/// an unknown product count falls through to accept.
pub fn decide_receiver_offer_screen(
    partner_header: Option<&str>,
    partners: &[String],
    my_offer_slots: f64,
    their_product_count: f64,
) -> ReceiverOfferDecision {
    let Some(header) = partner_header else {
        return ReceiverOfferDecision::WaitHeader;
    };
    if !is_configured_partner(Some(header), partners) {
        return ReceiverOfferDecision::Decline(format!("not a configured partner ({header})"));
    }
    if my_offer_slots > 0.0 {
        return ReceiverOfferDecision::Decline("safety: own offer not empty".to_string());
    }
    if their_product_count <= 0.0 {
        return ReceiverOfferDecision::WaitOffer;
    }
    ReceiverOfferDecision::Accept
}

/// Giver side of the first trade screen: offer the haul, then accept.
pub fn decide_giver_offer_screen(my_offer_slots: f64) -> &'static str {
    if my_offer_slots <= 0.0 {
        "offer"
    } else {
        "accept"
    }
}

/// Settings string to a role, trimmed and case-insensitive.
pub fn parse_mule_mode(raw: &str) -> MuleMode {
    MuleMode::from_mode(&raw.trim().to_lowercase())
}

/// Gatherer hands off instead of banking (power mode forces bank/drop).
pub fn mule_gatherer_handoff_active(mode: MuleMode, partners: usize, power_mode: bool) -> bool {
    mode == MuleMode::Gatherer && partners > 0 && !power_mode
}

/// Mule accepts a haul, then banks it.
pub fn mule_receiver_active(mode: MuleMode, partners: usize) -> bool {
    mode == MuleMode::Mule && partners > 0
}

/// Cooker accepts raw, cooks and banks the cooked.
pub fn mule_cooker_active(mode: MuleMode, partners: usize) -> bool {
    mode == MuleMode::Cooker && partners > 0
}

/// Supplier withdraws raw and trades at the meet.
pub fn mule_supplier_active(mode: MuleMode, partners: usize, power_mode: bool) -> bool {
    mode == MuleMode::Supplier && partners > 0 && !power_mode
}

/// Any non-gathering partner role.
pub fn mule_non_gatherer_active(mode: MuleMode, partners: usize) -> bool {
    mule_receiver_active(mode, partners)
        || mule_cooker_active(mode, partners)
        || (mode == MuleMode::Supplier && partners > 0)
}

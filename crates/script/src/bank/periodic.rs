#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BankStrategy {
    Off,
    Items,
    Time,
    Either,
}

/// Parse frozen labels, the shim token `loot`, and the source token `items`.
/// Those two tokens are not treated as identical strings; both map to Items.
pub fn parse_bank_strategy(raw: &str) -> BankStrategy {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("loot count")
        || raw.eq_ignore_ascii_case("loot")
        || raw.eq_ignore_ascii_case("items")
    {
        BankStrategy::Items
    } else if raw.eq_ignore_ascii_case("time") {
        BankStrategy::Time
    } else if raw.eq_ignore_ascii_case("either") {
        BankStrategy::Either
    } else {
        BankStrategy::Off
    }
}

/// Parse the exact `shouldBankNow` strategy tokens without label aliases.
pub fn parse_bank_strategy_token(raw: &str) -> Option<BankStrategy> {
    match raw {
        "off" => Some(BankStrategy::Off),
        "items" => Some(BankStrategy::Items),
        "time" => Some(BankStrategy::Time),
        "either" => Some(BankStrategy::Either),
        _ => None,
    }
}

/// Frozen `shouldBankNow`.
pub fn should_bank_now(
    strategy: BankStrategy,
    loot_count: f64,
    items_threshold: f64,
    minutes_since_last_bank: f64,
    minutes_threshold: f64,
) -> bool {
    if loot_count <= 0.0 {
        return false;
    }
    let by_items = loot_count >= items_threshold;
    let by_time = minutes_since_last_bank >= minutes_threshold;
    match strategy {
        BankStrategy::Off => false,
        BankStrategy::Items => by_items,
        BankStrategy::Time => by_time,
        BankStrategy::Either => by_items || by_time,
    }
}

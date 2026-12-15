//! Operator-facing block and refusal text built from borrowed facts.

use super::*;

/// The bank clause of a block message, without its row count.
fn bank_seen_phrase(bank: BankSeen, now: std::time::SystemTime) -> String {
    let age = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(bank.observed_at_unix))
        .and_then(|seen| now.duration_since(seen).ok());
    let source = match bank.origin {
        Origin::Session | Origin::Unknown => "this session",
        Origin::Hint => "from a saved hint",
    };
    let seen = match age.map(|age| age.as_secs() / 60) {
        Some(0) => format!("less than a minute ago {source}"),
        Some(1) => format!("1 minute ago {source}"),
        Some(minutes) => format!("{minutes} minutes ago {source}"),
        None => source.to_string(),
    };
    format!("in the bank as seen {seen}")
}

/// Replace the bank clause of a retained block message after the bank memory's
/// provenance changes. A relog keeps the same observation but relabels it a
/// saved hint, so a parked reason must not keep claiming "this session".
pub(crate) fn rebank_message(
    message: &Arc<str>,
    bank: BankSeen,
    now: std::time::SystemTime,
) -> Arc<str> {
    const PREFIX: &str = "in the bank as seen ";
    let Some(start) = message.find(PREFIX) else {
        return Arc::clone(message);
    };
    let suffix = format!(" ({} rows)", bank.rows);
    let Some(end) = message[start..].find(&suffix).map(|at| at + start) else {
        return Arc::clone(message);
    };
    let phrase = bank_seen_phrase(bank, now);
    if phrase.as_str() == &message[start..end] {
        return Arc::clone(message);
    }
    Arc::from(format!("{}{phrase}{}", &message[..start], &message[end..]))
}

fn dag_waiting_clause(item: &str, reason: &BlockReason) -> Option<String> {
    match reason {
        BlockReason::MissingSkill {
            skill,
            have,
            need,
            step_item,
        } => Some(format!(
            "train {skill} to {need} (have {have}) for {step_item}, or put a {item} in the pack"
        )),
        BlockReason::MissingQuest { quest, step_item } => Some(format!(
            "complete the {quest} quest for {step_item}, or put a {item} in the pack"
        )),
        BlockReason::MembersOnlyItem { step_item } => Some(format!(
            "log in to a members world for {step_item}, or put a {item} in the pack"
        )),
        BlockReason::WildernessDisabled { step_item } => Some(format!(
            "enable Allow wilderness for {step_item}, or put a {item} in the pack"
        )),
        _ => None,
    }
}

/// The waiting clause a block reason leaves the operator with.
fn waiting_clause(item: &str, reason: &BlockReason, now_tick: u64) -> String {
    if let Some(clause) = dag_waiting_clause(item, reason) {
        return clause;
    }
    match reason {
        BlockReason::AuthoredShortage => unreachable!(),
        BlockReason::SupplyMissing | BlockReason::NoVendor => {
            format!("put a {item} in the pack")
        }
        BlockReason::TooFewCoins { .. } => format!("put a {item} or coins in the pack"),
        BlockReason::VendorUnreachable => "Stop, move closer, then Start".to_string(),
        BlockReason::VendorPickUndecided => {
            "Stop, allow the route in the card, then Start".to_string()
        }
        BlockReason::NoStock {
            restock_ticks,
            revisit_due,
            ..
        } => format!(
            "the shop restocks one every {restock_ticks} ticks, revisit in {} ticks",
            revisit_due.saturating_sub(now_tick)
        ),
        BlockReason::NoSpace { slots_needed } => format!(
            "free {slots_needed} pack {}",
            if *slots_needed == 1 { "slot" } else { "slots" }
        ),
        _ => unreachable!("dag_waiting_clause handled above"),
    }
}

/// Format a generated block message from borrowed facts. Authored bank
/// refusals keep their existing text and must not call this helper.
pub(crate) fn block_message(
    item: &str,
    reason: &BlockReason,
    looked: &Looked,
    vendor_line: &str,
    now: std::time::SystemTime,
    now_tick: u64,
) -> Arc<str> {
    if *reason == BlockReason::AuthoredShortage {
        unreachable!("authored refusals preserve their existing message");
    }
    let bank = match looked.bank {
        Some(bank) => format!("{} ({} rows)", bank_seen_phrase(bank, now), bank.rows),
        None => "in the observed bank".to_string(),
    };
    let waiting = waiting_clause(item, reason, now_tick);
    Arc::from(format!(
        "no {item} in the pack, worn, or {bank}; {vendor_line}; waiting: {waiting}"
    ))
}

/// Whether the counts still reach a tier: held or worn meets the quantity,
/// or the bank holds some of it.
fn tier_obtainable(counts: &dyn Counts, id: i32, qty: i32) -> bool {
    counts.held(id).is_some_and(|held| held >= qty)
        || counts
            .held(id)
            .zip(counts.worn(id))
            .is_some_and(|(held, worn)| held.saturating_add(worn) >= qty)
        || counts.banked(id).is_some_and(|banked| banked > 0)
}

/// Preserve the authored refusal text and partial-withdraw rule exactly.
pub(crate) fn session_shortage(
    actions: &[BankAction],
    partial_ok: bool,
    counts: &dyn Counts,
) -> Option<Arc<str>> {
    if counts.banked_origin() != Origin::Session {
        return None;
    }
    let mut unobtainable = Vec::new();
    let mut obtainable = false;
    for action in actions {
        match action {
            BankAction::Withdraw { item, qty } => {
                let (Some(held), Some(banked)) = (counts.held(item.id), counts.banked(item.id))
                else {
                    obtainable = true;
                    continue;
                };
                let short = qty.saturating_sub(held).max(0);
                if short > banked.max(0) {
                    let need = format!("need {qty} {}; held {held}, banked {banked}", item.name);
                    if !partial_ok {
                        return Some(Arc::from(need));
                    }
                    if banked <= 0 {
                        unobtainable.push(need);
                    } else {
                        obtainable = true;
                    }
                } else {
                    obtainable = true;
                }
            }
            BankAction::WithdrawAny { items, qty }
                if !items
                    .iter()
                    .any(|item| tier_obtainable(counts, item.id, *qty)) =>
            {
                return Some(Arc::from(format!(
                    "no permitted tier carried or banked: {}",
                    items
                        .iter()
                        .map(|item| item.name.as_ref())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            _ => {}
        }
    }
    (!obtainable && !unobtainable.is_empty()).then(|| Arc::from(unobtainable.join("; ")))
}

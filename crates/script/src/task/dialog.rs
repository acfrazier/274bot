//! The frozen chat-dialogue pacing and option pick the compatibility
//! dialogue drivers share (`primitives.ts`).

/// Bound for a dialogue page acknowledgement.
pub const PAGE_ACK_MS: u64 = 3_000;
/// Frozen `delayTicks(1)` after a continue ack.
pub const CONTINUE_TICKS: u64 = 1;
/// Frozen `delayTicks(2)` after a choice ack.
pub const CHOICE_TICKS: u64 = 2;

/// Frozen `pickPreferred`: the first fragment (in order) that some option
/// contains, case-insensitively; a matched empty option is no pick.
pub fn pick_preferred(options: &[String], prefer: &[String]) -> Option<usize> {
    prefer.iter().find_map(|fragment| {
        let want = fragment.to_lowercase();
        options
            .iter()
            .position(|option| option.to_lowercase().contains(&want))
            .filter(|&index| !options[index].is_empty())
    })
}

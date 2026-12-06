//! Withdraw goals, clicks and completion, and the compat load policy.

use super::*;

// --- withdraw click vs completion -------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletePolicy {
    /// Native `Withdraw` / `WithdrawAny` / BankBudget: `target` is the exact
    /// final inventory count; complete at `held >= target`.
    ExactAtLeast,
    /// Native `WithdrawTo`: complete at `held == target`; more is OverTarget.
    ExactEqual,
    /// Frozen `withdrawX` / `withdrawXById`: `target` was clipped once to the
    /// stock at begin; a full pack after progress also completes.
    AvailableLimited,
}

/// One withdraw request, built at begin and never updated per click.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithdrawGoal {
    pub bank_item_id: i32,
    pub name: Arc<str>,
    /// The caller's argument as given; its meaning follows `policy`: a native
    /// held target under `ExactAtLeast` / `ExactEqual` (`requested ==
    /// target`), a frozen `withdrawX` add-count under `AvailableLimited`
    /// (`target = baseline + min(requested, available)`). Nothing plans from
    /// it; the kernel reads `target` only.
    pub requested: i32,
    /// The observed landing id. Explicit; never rewritten to the source id.
    pub lands_as_id: i32,
    /// Held count of `lands_as_id` at begin.
    pub baseline: i32,
    /// The bank row's stock at begin.
    pub available: i32,
    /// The final held count this request must reach.
    pub target: i32,
    pub generation: u64,
    pub policy: CompletePolicy,
}

/// One withdraw request's bank row and session facts. `count` is the caller's
/// argument: the exact final count for the exact policies, the add-count for
/// [`WithdrawGoal::available_limited`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WithdrawSpec {
    pub bank_item_id: i32,
    pub name: Arc<str>,
    pub lands_as_id: i32,
    pub count: i32,
    pub available: i32,
    pub baseline: i32,
    pub generation: u64,
}

impl WithdrawGoal {
    /// Native `Withdraw` / `WithdrawAny` / BankBudget: `count` is the
    /// exact inventory count, whatever the stock.
    pub fn exact_at_least(spec: WithdrawSpec) -> Self {
        let WithdrawSpec {
            bank_item_id,
            name,
            lands_as_id,
            count,
            available,
            baseline,
            generation,
        } = spec;
        Self {
            bank_item_id,
            name,
            requested: count,
            lands_as_id,
            baseline,
            available,
            target: count,
            generation,
            policy: CompletePolicy::ExactAtLeast,
        }
    }

    /// Native `WithdrawTo`: exact equality; overshoot is rejected.
    pub fn exact_equal(spec: WithdrawSpec) -> Self {
        Self {
            policy: CompletePolicy::ExactEqual,
            ..Self::exact_at_least(spec)
        }
    }

    /// Frozen `withdrawX*`: add `requested`, clipped once to the stock at
    /// begin. Later stock only bounds a click.
    pub fn available_limited(spec: WithdrawSpec) -> Self {
        let WithdrawSpec {
            bank_item_id,
            name,
            lands_as_id,
            count,
            available,
            baseline,
            generation,
        } = spec;
        Self {
            bank_item_id,
            name,
            requested: count,
            lands_as_id,
            baseline,
            available,
            target: baseline.saturating_add(count.min(available).max(0)),
            generation,
            policy: CompletePolicy::AvailableLimited,
        }
    }
}

/// What the next click still needs. Not clipped to stock: [`withdraw_click`]
/// bounds the emitted count by the live row.
pub fn withdraw_remaining(goal: &WithdrawGoal, now_held: i32) -> i32 {
    goal.target.saturating_sub(now_held).max(0)
}

/// The next withdraw click on `row` for `remaining` of `goal`: an exact
/// Withdraw-1/5/10, else Withdraw-X, else the largest fixed op not above the
/// need. The click's count may be smaller than `remaining` (fixed-only 7 is
/// 5, live stock 5 is 5); it is never the request's completion. `None`: the
/// row is another item, empty, or has no compatible op.
pub fn withdraw_click<R: BankRow>(
    row: &R,
    remaining: i32,
    goal: &WithdrawGoal,
) -> Option<InteractReq> {
    if row.id() != goal.bank_item_id {
        return None;
    }
    let requested = remaining.min(row.count().max(0));
    if requested <= 0 {
        return None;
    }
    let (count, op) = exact_withdraw_op(row, requested)
        .or_else(|| Some((requested, action_op(row, "Withdraw-X")?)))
        .or_else(|| largest_fixed_withdraw(row, requested))?;
    Some(InteractReq::WithdrawX {
        name: goal.name.to_string(),
        count,
        bank_item_id: row.id(),
        lands_as_id: goal.lands_as_id,
        action: row.op_label(op)?.to_owned(),
        bank_generation: goal.generation,
    })
}

/// The exact `Withdraw-N` op for a requested count of 1, 5 or 10.
fn exact_withdraw_op<R: BankRow>(row: &R, requested: i32) -> Option<(i32, i32)> {
    let label = match requested {
        1 => "Withdraw-1",
        5 => "Withdraw-5",
        10 => "Withdraw-10",
        _ => return None,
    };
    Some((requested, action_op(row, label)?))
}

/// The largest fixed `Withdraw-10/5/1` op not above `requested`, with its count.
fn largest_fixed_withdraw<R: BankRow>(row: &R, requested: i32) -> Option<(i32, i32)> {
    [(10, "Withdraw-10"), (5, "Withdraw-5"), (1, "Withdraw-1")]
        .into_iter()
        .filter(|(count, _)| *count <= requested)
        .find_map(|(count, label)| Some((count, action_op(row, label)?)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Incomplete,
    Complete,
    /// [`CompletePolicy::AvailableLimited`] only: progressed, and the pack is full.
    PackFull,
    /// [`CompletePolicy::ExactEqual`] only: more than the target is held.
    OverTarget,
    /// The bank closed or another session opened.
    SessionGone,
}

/// The pack facts and session check a withdraw progress read consumes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WithdrawFlags {
    /// The pack has no free slot.
    pub pack_full: bool,
    /// The poll is still in the bank session the withdraw started in.
    pub same_session: bool,
}

/// Whether `goal` is done with `now_held` of its landing id held.
pub fn withdraw_progress(goal: &WithdrawGoal, now_held: i32, flags: WithdrawFlags) -> Progress {
    let WithdrawFlags {
        pack_full,
        same_session,
    } = flags;
    if !same_session {
        return Progress::SessionGone;
    }
    match goal.policy {
        CompletePolicy::ExactEqual => {
            if now_held == goal.target {
                Progress::Complete
            } else if now_held > goal.target {
                Progress::OverTarget
            } else {
                Progress::Incomplete
            }
        }
        CompletePolicy::ExactAtLeast => {
            if now_held >= goal.target {
                Progress::Complete
            } else {
                Progress::Incomplete
            }
        }
        CompletePolicy::AvailableLimited => {
            if now_held >= goal.target {
                Progress::Complete
            } else if now_held > goal.baseline && pack_full {
                Progress::PackFull
            } else {
                Progress::Incomplete
            }
        }
    }
}

/// One `withdrawLoad` click.
#[derive(Clone, Debug, PartialEq)]
pub enum LoadClick {
    /// The row's Withdraw-All, identity-fenced; no count dialog.
    All(InteractReq),
    /// No All op: the withdraw ladder for the free slots.
    Fill(InteractReq),
}

/// The `withdrawLoad` click on `row`: Withdraw-All when the row has it, else
/// [`withdraw_click`] for `free_slots` of `goal` (an available-limited goal).
pub fn load_click<R: BankRow>(row: &R, free_slots: i32, goal: &WithdrawGoal) -> Option<LoadClick> {
    if row.id() != goal.bank_item_id || row.count() <= 0 {
        return None;
    }
    if let Some(operation) = action_op(row, "Withdraw-All") {
        let (slot, component) = posted_position(row)?;
        return Some(LoadClick::All(InteractReq::InvButton {
            id: row.id(),
            slot,
            component,
            operation,
            bank_generation: goal.generation,
        }));
    }
    withdraw_click(row, free_slots, goal).map(LoadClick::Fill)
}

/// The All branch's posted-observation success. `bank_count_now` is this
/// row's id in the bank, not a name total.
pub fn load_all_progress(
    used_before: i32,
    used_now: i32,
    bank_count_now: i32,
    flags: WithdrawFlags,
) -> Progress {
    let WithdrawFlags {
        pack_full,
        same_session,
    } = flags;
    if !same_session {
        Progress::SessionGone
    } else if used_now > used_before || pack_full || bank_count_now == 0 {
        Progress::Complete
    } else {
        Progress::Incomplete
    }
}

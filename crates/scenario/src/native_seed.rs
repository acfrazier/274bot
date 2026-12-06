use api::interact::{cheat, tele_args, ActionSpec, Interactions, OpTarget, SendReason, SendResult};
use api::snapshot::{GameSnapshot, ItemView, WorldTile};
use client::client::Client;

use super::{Proof, Step, StepKind, Wait};

#[derive(Clone, Copy)]
pub(crate) struct NativeSeed {
    pub(crate) unnoted_id: i32,
    pub(crate) debug_alias: &'static str,
    /// Alias of the certificate object when this seed is bulk-noted.
    pub(crate) note_alias: Option<&'static str>,
    pub(crate) quantity: i32,
    pub(crate) note_id: Option<i32>,
}

fn native_seed_definition_valid(objs: &[client::config::ObjType], seed: NativeSeed) -> bool {
    let Some(base) = objs.get(seed.unnoted_id as usize) else {
        return false;
    };
    if base.id != seed.unnoted_id || base.certlink != -1 {
        return false;
    }
    if let Some(note_id) = seed.note_id {
        let Some(note) = objs.get(note_id as usize) else {
            return false;
        };
        note.id == note_id
            && note.stackable
            && note.certlink == seed.unnoted_id
            && note.certtemplate >= 0
    } else {
        base.stackable || seed.quantity <= 1
    }
}

pub(crate) fn native_bank_seed(
    name: &'static str,
    bank: WorldTile,
    seeds: Vec<NativeSeed>,
    skill: &'static str,
    stat: i32,
) -> Step {
    Step {
        name,
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                // Resolve every fixture against the loaded cache before
                // sending a command. A missing or contradictory certificate
                // definition must fail closed, never become a name-only seed.
                for seed in &seeds {
                    if !native_seed_definition_valid(&c.cache.objs, *seed) {
                        return false;
                    }
                }
                cheat(c, "~clearinv");
                cheat(c, &format!("setstat {skill} {stat}"));
                for seed in &seeds {
                    let alias = seed.note_alias.unwrap_or(seed.debug_alias);
                    cheat(c, &format!("give {alias} {}", seed.quantity));
                }
                cheat(c, &tele_args(bank.level, bank.x, bank.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: bank.x,
                z: bank.z,
                level: bank.level,
                radius: 8,
            },
            budget_ticks: 200,
        },
    }
}

/// Progress of one native seed-deposit attempt. Pending data re-arms the
/// attempt. An accepted send latches the step until its bank proof arrives
/// or the step's existing observed-game-tick budget expires.
///
/// Deposit All moves the item with `inv_moveitem_uncert`, without `p_delay`
/// (`interface_bank/scripts/bank_deposit.rs2:4,18-27`, `bank.rs2:87-107`,
/// move at `bank.rs2:102`). The bank inventory change is the proof signal,
/// not a separate post-send timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeedDepositProgress {
    /// The fresh bank already holds the seed and the pack no longer
    /// does. The attempt sent nothing.
    AlreadyDeposited,
    /// Bank-side data is not ready yet, or the dispatch raced the
    /// client's live state. The attempt sent no deposit.
    BankPending,
    /// The attempt sent the Deposit All interaction for the seed row.
    DepositSent,
}

/// The branch of a native seed-deposit attempt that failed after the
/// bank reported ready. The runner puts this text in the step
/// failure, so the receipt names the branch instead of a bare
/// driver rejection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeedDepositFailure {
    /// No bank-side row matches the seed's inventory id.
    MissingRow { inv_id: i32 },
    /// A matching bank-side row exists, but none carries Deposit All.
    MissingOperation { inv_id: i32 },
    /// The Deposit All interaction was refused before dispatch.
    SendRefused { inv_id: i32, reason: SendReason },
}

impl std::fmt::Display for SeedDepositFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SeedDepositFailure::MissingRow { inv_id } => write!(
                f,
                "native seed deposit: no bank-side row for item {inv_id} after bank-side readiness"
            ),
            SeedDepositFailure::MissingOperation { inv_id } => write!(
                f,
                "native seed deposit: bank-side row for item {inv_id} has no Deposit All operation"
            ),
            SeedDepositFailure::SendRefused { inv_id, reason } => write!(
                f,
                "native seed deposit: Deposit All send for item {inv_id} refused: {reason:?}"
            ),
        }
    }
}

/// True while the deposit pane cannot yet be judged: the bank is
/// closed or its main table has no current full, the side root is
/// down, or no packet for the side component has been observed.
/// These are the signals the native snapshot view uses to decide
/// that bank-side rows are posted (open withdraw component, raised
/// side root, side packet generation), plus the main table's own
/// loaded flag. A pending bank is never accepted as ready and never
/// hard-fails the deposit. The step's game-tick budget bounds the
/// wait.
fn native_seed_bank_side_pending(snapshot: &GameSnapshot) -> bool {
    snapshot.bank_component_id() < 0
        || !snapshot.bank_loaded()
        || snapshot.modals().side < 0
        || snapshot.bank_side_packet_generation().is_none()
}

/// One native seed-deposit attempt against the open bank window.
/// Pending bank-side data returns [`SeedDepositProgress::BankPending`]
/// and sends nothing. Once the readiness signals report complete
/// data, a missing row, a missing Deposit All operation, or a
/// refused send is a real failure and names its branch. The deposit
/// itself keeps the exact-id row match: bulk fixtures sit in the
/// bank-side pack as certificates, not as unnoted bases.
pub(crate) fn native_seed_deposit_attempt(
    c: &mut Client,
    snapshot: &GameSnapshot,
    unnoted_id: i32,
    quantity: i32,
    note_id: Option<i32>,
) -> Result<SeedDepositProgress, SeedDepositFailure> {
    let inv_id = note_id.unwrap_or(unnoted_id);
    if (Proof::BankItemId {
        id: unnoted_id,
        count: quantity,
    })
    .check(snapshot, None)
        && (Proof::ItemIdAtMost {
            id: inv_id,
            count: 0,
        })
        .check(snapshot, None)
    {
        return Ok(SeedDepositProgress::AlreadyDeposited);
    }
    if native_seed_bank_side_pending(snapshot) {
        return Ok(SeedDepositProgress::BankPending);
    }
    let mut rows = snapshot.bank_side().iter().filter(|item| {
        item.def.id == inv_id
            && match note_id {
                Some(_) => item.def.noted && item.def.certificate_link == unnoted_id,
                None => !item.def.noted,
            }
    });
    let Some(first) = rows.next() else {
        return Err(SeedDepositFailure::MissingRow { inv_id });
    };
    let Some((item, op)) = std::iter::once(first)
        .chain(rows)
        .find_map(deposit_operation_for)
    else {
        return Err(SeedDepositFailure::MissingOperation { inv_id });
    };
    let mut ix = Interactions::new(snapshot, c);
    match ix.interact(OpTarget::Item(item), ActionSpec::Operation(op)) {
        SendResult::Sent { .. } => Ok(SeedDepositProgress::DepositSent),
        // The snapshot raced the client's live state between rebuild
        // and dispatch. Retry on the next observed game tick. The
        // shop-banker opener treats the same reasons as transient.
        SendResult::Refused {
            reason: SendReason::SceneUnavailable | SendReason::OffScene | SendReason::StaleTarget,
            ..
        } => Ok(SeedDepositProgress::BankPending),
        SendResult::Refused { reason, .. } => {
            Err(SeedDepositFailure::SendRefused { inv_id, reason })
        }
    }
}

pub(crate) fn native_bank_deposit(name: &'static str, seeds: Vec<NativeSeed>) -> Vec<Step> {
    seeds
        .into_iter()
        .map(|seed| Step {
            name,
            kind: StepKind::NativeSeedDeposit {
                unnoted_id: seed.unnoted_id,
                quantity: seed.quantity,
                note_id: seed.note_id,
            },
            wait: Wait {
                arm: Proof::BankItemId {
                    id: seed.unnoted_id,
                    count: seed.quantity,
                },
                budget_ticks: 200,
            },
        })
        .collect()
}
/// True when an action label normalises to a bulk `Deposit All` action.
fn is_bulk_deposit_label(label: &str) -> bool {
    let normalised: String = label
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect();
    normalised.contains("deposit") && normalised.contains("all")
}

/// The bank-side op slot whose label is the bulk deposit (`Deposit All`),
/// 1-based, matched the way the host's own deposit path does (case and
/// separator insensitive). This is the ordinary bank window the player uses.
pub(crate) fn bank_deposit_all_op(actions: &[Option<String>]) -> Option<i32> {
    actions
        .iter()
        .position(|action| action.as_deref().is_some_and(is_bulk_deposit_label))
        .map(|slot| slot as i32 + 1)
}

/// The first bank row carrying a bulk-deposit op, paired with its 1-based op slot.
fn deposit_operation_for(item: &ItemView) -> Option<(&ItemView, i32)> {
    bank_deposit_all_op(&item.actions).map(|op| (item, op))
}

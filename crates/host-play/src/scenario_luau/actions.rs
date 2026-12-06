//! Open File roots for normal non-walk actions and their closure (LD2 §5.1).

use api::snapshot::{GameSnapshot, ItemView, NpcView, WorldTile};
use client::client::Client;
use script::interact::InteractReq;
use serde_json::{json, Value};

use super::barrier::Barrier;
use super::contracts::{BankEdge, Closure, Contract, Domain, FileAction, Terminal};

type Slots = Vec<(i32, i32, i32)>;

fn slots(items: &[ItemView]) -> Slots {
    items
        .iter()
        .map(|item| (item.slot, item.def.id, item.count))
        .collect()
}

fn total(slots: &Slots, id: i32) -> i64 {
    slots
        .iter()
        .filter(|(_, object, _)| *object == id)
        .map(|(_, _, count)| i64::from(*count))
        .sum()
}

/// Network indices of npcs in view whose type is one of `types`.
fn descendant_npcs(snapshot: &GameSnapshot, types: &[i32]) -> Vec<usize> {
    if types.is_empty() {
        return Vec::new();
    }
    snapshot
        .npcs()
        .iter()
        .filter(|npc| npc_in_types(npc, types))
        .map(|npc| npc.index)
        .collect()
}

fn npc_in_types(npc: &NpcView, types: &[i32]) -> bool {
    npc.r#type
        .and_then(|kind| i32::try_from(kind).ok())
        .is_some_and(|kind| types.contains(&kind))
}

fn chat_after(sequence: i32, baseline: Option<i32>) -> bool {
    baseline.is_none_or(|baseline| sequence.wrapping_sub(baseline) > 0)
}

/// Resolve the request the normal owner is about to send to exact types.
/// Anything that is not one exact posted row is refused, never guessed.
pub(crate) fn resolve(
    request: &InteractReq,
    snapshot: &GameSnapshot,
) -> Result<FileAction, String> {
    match request {
        InteractReq::UseOn {
            name,
            kind,
            target_name,
            source_item_id,
            source_item_slot,
            target_item_id,
            target_item_slot,
            ..
        } if matches!(kind.as_str(), "inv" | "held") => Ok(FileAction::UseOnHeld {
            source: carried(snapshot, *source_item_id, *source_item_slot, name)?,
            target: carried(
                snapshot,
                *target_item_id,
                *target_item_slot,
                target_name.as_deref().unwrap_or_default(),
            )?,
        }),
        InteractReq::Held {
            name,
            action,
            slot,
            target_item_id,
        } => held_action(snapshot, name, action, *slot, *target_item_id),
        InteractReq::HeldOp {
            item_id,
            slot,
            operation,
        } => held_op_action(snapshot, *item_id, *slot, *operation),
        InteractReq::Wear { name, id, slot } => wear_action(snapshot, name, *id, *slot),
        InteractReq::Unequip { name } => unequip_action(snapshot, name),
        InteractReq::Loc {
            x,
            z,
            level,
            action,
            id,
        } => loc_action(snapshot, (*x, *z, *level), action, *id),
        InteractReq::OpenBooth {
            x,
            z,
            level,
            id,
            action,
            ..
        } => booth_action(
            snapshot,
            WorldTile {
                x: *x,
                z: *z,
                level: *level,
            },
            *id,
            action.as_deref(),
        ),
        InteractReq::Withdraw { name, action } => withdraw_action(snapshot, name, action),
        InteractReq::Close => Ok(FileAction::CloseModal),
        _ => Err("native action family has no File root support".into()),
    }
}

/// Whether an optional request field admits the observed value.
fn matches_optional(actual: i32, wanted: Option<i32>) -> bool {
    wanted.is_none_or(|wanted| actual == wanted)
}

/// Whether a posted option label matches `label`, ignoring ASCII case.
fn option_is(option: &Option<String>, label: &str) -> bool {
    option
        .as_deref()
        .is_some_and(|option| option.eq_ignore_ascii_case(label))
}

/// The 0-based position of the first option matching `label`.
fn option_position(actions: &[Option<String>], label: &str) -> Option<usize> {
    actions.iter().position(|action| option_is(action, label))
}

fn row_named(row: &ItemView, name: &str) -> bool {
    row.def
        .name
        .as_deref()
        .is_some_and(|label| label.eq_ignore_ascii_case(name))
}

fn carried_row_matches(row: &ItemView, id: Option<i32>, slot: Option<i32>, name: &str) -> bool {
    let identity = match id {
        Some(id) => row.def.id == id,
        None => row_named(row, name),
    };
    identity && matches_optional(row.slot, slot)
}

/// The one carried item type a request names, refused when it names none or several.
fn carried(
    snapshot: &GameSnapshot,
    id: Option<i32>,
    slot: Option<i32>,
    name: &str,
) -> Result<i32, String> {
    let rows: Vec<&ItemView> = snapshot
        .inventory()
        .iter()
        .filter(|row| carried_row_matches(row, id, slot, name))
        .collect();
    match rows.as_slice() {
        [] => Err("File action item is not carried".into()),
        [first, rest @ ..] if rest.iter().all(|row| row.def.id == first.def.id) => Ok(first.def.id),
        _ => Err("File action item name selects more than one item type".into()),
    }
}

/// The 1-based option index of the carried item `row_id` that offers `label`.
fn held_op(snapshot: &GameSnapshot, row_id: i32, label: &str) -> Result<u8, String> {
    let row = snapshot
        .inventory()
        .iter()
        .find(|row| row.def.id == row_id)
        .ok_or("File held item is not carried")?;
    let ops: Vec<usize> = row
        .actions
        .iter()
        .enumerate()
        .filter(|(_, action)| option_is(action, label))
        .map(|(index, _)| index)
        .collect();
    match ops.as_slice() {
        [index] => u8::try_from(index + 1).map_err(|_| "held op out of range".into()),
        _ => Err("File held action does not select exactly one item option".into()),
    }
}

fn held_action(
    snapshot: &GameSnapshot,
    name: &str,
    action: &str,
    slot: Option<i32>,
    target_item_id: Option<i32>,
) -> Result<FileAction, String> {
    let item = carried(snapshot, target_item_id, slot, name)?;
    Ok(FileAction::HeldOp {
        item,
        op: held_op(snapshot, item, action)?,
    })
}

fn held_op_action(
    snapshot: &GameSnapshot,
    item_id: i32,
    slot: i32,
    operation: i32,
) -> Result<FileAction, String> {
    snapshot
        .inventory()
        .iter()
        .find(|row| row.def.id == item_id && row.slot == slot)
        .ok_or("File held item is not carried at its slot")?;
    Ok(FileAction::HeldOp {
        item: item_id,
        op: u8::try_from(operation)
            .ok()
            .filter(|op| (1..=5).contains(op))
            .ok_or("held op out of range")?,
    })
}

fn wear_action(
    snapshot: &GameSnapshot,
    name: &str,
    id: Option<i32>,
    slot: Option<i32>,
) -> Result<FileAction, String> {
    // Use the same carried identity as the host dispatch. The API
    // takes the first Wear, then Wield, then Equip option.
    let item = carried(snapshot, id, slot, name)?;
    let row = snapshot
        .inventory()
        .iter()
        .find(|row| row.def.id == item)
        .ok_or("File wear item is not carried")?;
    let index = ["Wear", "Wield", "Equip"]
        .iter()
        .find_map(|label| option_position(&row.actions, label))
        .ok_or("File wear item offers no Wear, Wield or Equip option")?;
    Ok(FileAction::HeldOp {
        item,
        op: u8::try_from(index + 1).map_err(|_| "held op out of range")?,
    })
}

fn unequip_action(snapshot: &GameSnapshot, name: &str) -> Result<FileAction, String> {
    let ids: Vec<i32> = snapshot
        .equipment()
        .iter()
        .filter(|row| row_named(row, name))
        .map(|row| row.def.id)
        .collect();
    match ids.as_slice() {
        [item] => Ok(FileAction::Unequip { item: *item }),
        _ => Err("File unequip does not select exactly one worn row".into()),
    }
}

fn loc_action(
    snapshot: &GameSnapshot,
    (x, z, level): (i32, i32, i32),
    action: &str,
    id: Option<i32>,
) -> Result<FileAction, String> {
    // script_interact::dispatch_loc takes the first row at the tile.
    let loc = snapshot
        .locs()
        .iter()
        .find(|loc| {
            (loc.tile.x, loc.tile.z, loc.tile.level) == (x, z, level)
                && matches_optional(loc.id, id)
        })
        .ok_or("File loc action has no posted loc at its tile")?;
    let ops: Vec<usize> = loc
        .actions
        .iter()
        .enumerate()
        .filter(|(_, label)| option_is(label, action))
        .map(|(index, _)| index)
        .collect();
    let [index] = ops.as_slice() else {
        return Err("File loc action does not select exactly one loc option".into());
    };
    Ok(FileAction::LocOp {
        loc: loc.id,
        tile: WorldTile { x, z, level },
        op: u8::try_from(index + 1).map_err(|_| "loc op out of range")?,
    })
}

/// An open booth names its option, or `Use-quickly` when none is named.
fn booth_action(
    snapshot: &GameSnapshot,
    tile: WorldTile,
    id: i32,
    action: Option<&str>,
) -> Result<FileAction, String> {
    // api open_booth_at sends Use-quickly; a named open sends `action`.
    let label = action.unwrap_or("Use-quickly");
    let loc = snapshot
        .locs()
        .iter()
        .find(|loc| loc.tile == tile && loc.id == id)
        .ok_or("File booth action has no posted booth at its tile")?;
    let op = option_position(&loc.actions, label)
        .ok_or("File booth action names no option of the posted booth")?;
    Ok(FileAction::LocOp {
        loc: loc.id,
        tile,
        op: u8::try_from(op + 1).map_err(|_| "loc op out of range")?,
    })
}

fn withdraw_action(
    snapshot: &GameSnapshot,
    name: &str,
    action: &str,
) -> Result<FileAction, String> {
    // script_interact::dispatch_withdraw takes the bank row of this
    // name and the option `action_op_in` selects.
    let rows: Vec<&ItemView> = snapshot
        .bank()
        .iter()
        .filter(|row| row_named(row, name))
        .collect();
    let [row] = rows.as_slice() else {
        return Err("File withdraw does not select exactly one bank row".into());
    };
    let op = script::bank::ops::action_op_in(&row.actions, action)
        .ok_or("File withdraw names no option of the bank row")?;
    Ok(FileAction::BankWithdraw {
        item: row.def.id,
        op: u8::try_from(op).map_err(|_| "withdraw op out of range")?,
    })
}

#[derive(Debug)]
struct SendState {
    tick: u64,
    player_info: u64,
    chat_baseline: Option<i32>,
    carried: Slots,
    worn: Slots,
    bank: Slots,
    bank_open: bool,
    /// Network indices of descendant-type npcs already in view at send.
    descendants: Vec<usize>,
    stats: Vec<(i32, i32, i32, i32)>,
}

/// A paired same-item positive control owed by a silent guard closure.
#[derive(Debug, Clone)]
pub(super) struct PairedControl {
    pub(super) item: i32,
    pub(super) skill: i32,
    pub(super) level: i32,
    pub(super) silent_root: u64,
}

pub(super) struct ActionRoot {
    pub(super) request: u64,
    pub(super) session: u64,
    pub(super) action: FileAction,
    pub(super) contract: Contract,
    /// Admitted from a sealed free-running subject (LD2 §10.1). Its closure
    /// is the contract's own terminal observer, never a pre-registered watch.
    pub(super) subject: bool,
    sent: Option<SendState>,
    terminal_seen: Option<i32>,
    /// PLAYER_INFO generation that first showed a settling terminal record.
    terminal_at: Option<u64>,
    /// An admitted silence window that started before this root held.
    pub(super) window_held: bool,
    barrier: Option<Barrier>,
}

impl ActionRoot {
    pub(super) fn new(
        request: u64,
        session: u64,
        action: FileAction,
        contract: Contract,
        subject: bool,
    ) -> Self {
        Self {
            request,
            session,
            action,
            contract,
            subject,
            sent: None,
            terminal_seen: None,
            terminal_at: None,
            window_held: false,
            barrier: None,
        }
    }

    pub(super) fn sent(&self) -> bool {
        self.sent.is_some()
    }

    /// Capture the pre-send state of the frame that sends this root.
    pub(super) fn note_send(&mut self, snapshot: &GameSnapshot) {
        self.sent = Some(SendState {
            tick: u64::from(snapshot.tick()),
            player_info: snapshot.gens().player_info,
            chat_baseline: snapshot.chat_lines().first().map(|line| line.sequence),
            carried: slots(snapshot.inventory()),
            worn: slots(snapshot.equipment()),
            bank: slots(snapshot.bank()),
            bank_open: snapshot.bank_component_id() >= 0 && snapshot.bank_loaded(),
            descendants: match &self.contract.closure {
                Closure::Terminal(terminal) => descendant_npcs(snapshot, terminal.descendants),
                _ => Vec::new(),
            },
            stats: snapshot
                .stats()
                .iter()
                .map(|stat| (stat.index, stat.base, stat.effective, stat.xp))
                .collect(),
        });
    }

    fn fresh_message(&self, snapshot: &GameSnapshot, text: &str) -> Option<i32> {
        let sent = self.sent.as_ref()?;
        snapshot
            .chat_lines()
            .iter()
            .find(|line| {
                line.type_ == 0
                    && chat_after(line.sequence, sent.chat_baseline)
                    && line.text == text
            })
            .map(|line| line.sequence)
    }

    /// The fresh post-send terminal record of a `Terminal` contract, if present.
    fn terminal_evidence(&self, snapshot: &GameSnapshot) -> Option<Value> {
        let Closure::Terminal(terminal) = &self.contract.closure else {
            return None;
        };
        let sent = self.sent.as_ref()?;
        if snapshot.gens().session != self.session
            || snapshot.gens().player_info <= sent.player_info
        {
            return None;
        }
        self.message_evidence(snapshot, terminal)
            .or_else(|| bank_edge_evidence(sent, terminal, snapshot))
            .or_else(|| item_evidence(sent, terminal, snapshot))
    }

    fn message_evidence(&self, snapshot: &GameSnapshot, terminal: &Terminal) -> Option<Value> {
        let text = terminal.message.as_ref()?;
        let sequence = self.fresh_message(snapshot, text)?;
        Some(json!({"terminal":"message","text":text,"sequence":sequence}))
    }

    /// The terminal closure record once it may close: at once, or, for a
    /// settling family, on a later PLAYER_INFO than the one that first
    /// showed the record (the queued follow-up has then run). A fresh npc of
    /// one of the family's descendant types is a pending effect of this root:
    /// the closure refuses it instead of certifying the root.
    pub(super) fn terminal_closure(
        &mut self,
        snapshot: &GameSnapshot,
    ) -> Result<Option<Value>, String> {
        let Some(mut evidence) = self.terminal_evidence(snapshot) else {
            return Ok(None);
        };
        let Closure::Terminal(terminal) = &self.contract.closure else {
            return Ok(None);
        };
        let before = self.sent.as_ref().map_or(&[][..], |sent| &sent.descendants);
        if let Some(index) = descendant_npcs(snapshot, terminal.descendants)
            .into_iter()
            .find(|index| !before.contains(index))
        {
            return Err(format!(
                "root {} spawned descendant npc {index} of contract {}; its effect is not closed",
                self.request, self.contract.id
            ));
        }
        if !terminal.settle {
            return Ok(Some(evidence));
        }
        let now = snapshot.gens().player_info;
        let first = *self.terminal_at.get_or_insert(now);
        if now <= first {
            return Ok(None);
        }
        evidence["first_terminal_player_info"] = json!(first);
        evidence["settled_player_info"] = json!(now);
        if !terminal.descendants.is_empty() {
            evidence["descendant_npcs_absent"] = json!(terminal.descendants);
        }
        Ok(Some(evidence))
    }

    /// Whether the level precondition of a silent guard held at send.
    pub(super) fn stat_at_send(&self, skill: i32) -> Option<i32> {
        self.sent
            .as_ref()?
            .stats
            .iter()
            .find(|stat| stat.0 == skill)
            .map(|stat| stat.2)
    }

    /// Drive a silent-guard or silent-return closure. Returns the closure
    /// certificate once the barrier and closure watch are complete.
    pub(super) fn poll_window(
        &mut self,
        client: &mut Client,
        snapshot: &GameSnapshot,
        varp: &str,
    ) -> Result<Option<Value>, String> {
        let Some(sent) = &self.sent else {
            return Ok(None);
        };
        if snapshot.gens().session != self.session {
            return Err("action root changed sessions before closure".into());
        }
        if !self.silent_window_open()? {
            return Ok(None);
        }
        let barrier = match &mut self.barrier {
            Some(barrier) => barrier,
            slot @ None => {
                *slot = Some(Barrier::start(client, snapshot, varp)?);
                return Ok(None);
            }
        };
        if !barrier.poll(client, snapshot)? {
            return Ok(None);
        }
        let boundary = barrier
            .boundary()
            .ok_or("barrier closed without a boundary")?;
        // Closure watch: no product effect from send through the applied reply 2.
        closure_watch(sent, barrier, snapshot, boundary)?;
        guard_stat_watch(sent, &self.contract.closure, snapshot)?;
        Ok(Some(json!({
            "root": self.request,
            "disposition": "EffectClosed",
            "route": "NoEffectWindow",
            "certificate": "ClosedNoPendingEffect",
            "branch_cause": "Unattributed",
            "contract": self.contract.id,
            "citations": self.contract.citations,
            "terminal_record_sequence": self.terminal_seen,
            "send_tick": sent.tick,
            "closing_tick": snapshot.tick(),
            "barrier": barrier.record(),
        })))
    }

    /// Whether the closure window is open. A silent guard's precondition must
    /// hold at send; a terminal contract never opens a silent window.
    fn silent_window_open(&self) -> Result<bool, String> {
        match &self.contract.closure {
            Closure::Terminal(_) => Ok(false),
            Closure::SilentGuard { skill, level, .. } => {
                if self
                    .stat_at_send(*skill)
                    .is_none_or(|effective| effective >= *level)
                {
                    return Err("silent guard precondition did not hold at send".into());
                }
                Ok(self.window_held)
            }
            Closure::SilentReturn => Ok(self.window_held),
        }
    }
}

/// The bank modal edge a terminal contract observes, if it has happened since send.
fn bank_edge_evidence(
    sent: &SendState,
    terminal: &Terminal,
    snapshot: &GameSnapshot,
) -> Option<Value> {
    match terminal.bank {
        Some(BankEdge::Opened)
            if !sent.bank_open && snapshot.bank_component_id() >= 0 && snapshot.bank_loaded() =>
        {
            Some(json!({"terminal":"bank","edge":"opened",
                "component":snapshot.bank_component_id(),"bank_session":snapshot.bank_session_generation()}))
        }
        Some(BankEdge::Closed)
            if sent.bank_open && snapshot.bank_component_id() < 0 && !snapshot.bank_loaded() =>
        {
            Some(json!({"terminal":"bank","edge":"closed",
                "bank_session":snapshot.bank_session_generation()}))
        }
        _ => None,
    }
}

/// The first inventory domain of a terminal contract whose watched item total changed since send.
fn item_evidence(sent: &SendState, terminal: &Terminal, snapshot: &GameSnapshot) -> Option<Value> {
    for domain in terminal.inventories {
        let (before, now) = match domain {
            Domain::Carried => (&sent.carried, slots(snapshot.inventory())),
            Domain::Worn => (&sent.worn, slots(snapshot.equipment())),
            Domain::Bank => (&sent.bank, slots(snapshot.bank())),
        };
        for item in &terminal.items {
            let (was, is) = (total(before, *item), total(&now, *item));
            if was != is {
                return Some(json!({"terminal":domain,"item":item,"before":was,"after":is}));
            }
        }
    }
    None
}

/// The closure watch: no product effect from send through the applied reply 2,
/// and the carried and worn inventory unchanged.
fn closure_watch(
    sent: &SendState,
    barrier: &Barrier,
    snapshot: &GameSnapshot,
    boundary: i32,
) -> Result<(), String> {
    for line in snapshot.chat_lines() {
        if line.type_ != 0
            || !chat_after(line.sequence, sent.chat_baseline)
            || line.sequence.wrapping_sub(boundary) > 0
            || barrier.is_control(line.sequence)
        {
            continue;
        }
        return Err(format!(
            "unexpected game message inside the closure window: {:?}",
            line.text
        ));
    }
    if slots(snapshot.inventory()) != sent.carried || slots(snapshot.equipment()) != sent.worn {
        return Err("carried or worn inventory changed inside the closure window".into());
    }
    Ok(())
}

/// A silent guard's skill must still match its send-time stat and stay below its level.
fn guard_stat_watch(
    sent: &SendState,
    closure: &Closure,
    snapshot: &GameSnapshot,
) -> Result<(), String> {
    if let Closure::SilentGuard { skill, level, .. } = closure {
        let now = snapshot
            .stats()
            .iter()
            .find(|stat| stat.index == *skill)
            .map(|stat| (stat.index, stat.base, stat.effective, stat.xp));
        if now != sent.stats.iter().copied().find(|stat| stat.0 == *skill)
            || now.is_none_or(|stat| stat.2 >= *level)
        {
            return Err(
                "silent guard skill or precondition changed inside the closure window".into(),
            );
        }
    }
    Ok(())
}

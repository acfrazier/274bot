//! Start entry points for shop, bank and in-isolate families.

use api::identity::RequestId;
use script::bank::request::{BankSeatArgs, BankSeatOperation};
use script::interact::InteractReq;
use script::native;
use serde_json::Value;
use std::cell::Cell;

use super::bank_child::{
    bank_hook_indices, enqueue_bank_child, require_bank_hooks, sort_failure, NativeBankChild,
};
use super::bank_family::{
    bank_family_descriptor, bank_family_for_operation, BankFamilyDescriptor, SHOP_BUY_BY_ID_FAMILY,
};
use super::bank_immediate::bank_op_immediate_outcome;
use super::bank_start::parse_bank_start;
use super::begin::{
    allocate_native_seat_identity, ensure_native_seat_start_capacity, native_kind_for_family,
    native_seat_start_context, start_native_seat_row, NativeSeatRowStart,
};
use super::cx::{Cx, Hook};
use super::family::{
    AbortReason, Handle, Machine, Outcome, Started, Step, MAX_PENDING_SEAT_STARTS,
};
use super::host::{flush_deferred_bank_cancels, Host, HOST, IN_BEGIN};
use super::registry::{Entry, FAMILIES};
use super::seat_start::{with_start_context, PendingSeatStart, SeatStartPayload, StartContext};

pub(super) fn start_shop_family(
    value: Value,
    hooks: Vec<Hook>,
    at: usize,
    parent: Option<Handle>,
) -> Started {
    let context = match admit_shop_start(&hooks, parent) {
        Ok(context) => context,
        Err(started) => return started,
    };
    let args = match serde_json::from_value::<script::native_shop::ShopBuyByIdArgs>(value) {
        Ok(args) => args,
        Err(error) => return Started::Refused(format!("shop.buyById arguments: {error}")),
    };
    let (handle, id) = match allocate_native_seat_identity("Shop") {
        Ok(identity) => identity,
        Err(started) => return started,
    };
    HOST.with(|host| {
        host.borrow_mut().pending_starts.push(PendingSeatStart {
            id,
            parent: context.seat_parent,
            local_parent: context.local_parent,
            kind: native::request::NativeKind::Shop,
            args: SeatStartPayload::Shop(args),
        });
    });
    start_native_seat_row(NativeSeatRowStart {
        family: SHOP_BUY_BY_ID_FAMILY,
        exclusive_group: Some(SHOP_BUY_BY_ID_FAMILY),
        handle,
        context,
        kind: native::request::NativeKind::Shop,
        hooks,
        machine: Box::new(ShopSeatMachine),
        at,
    })
}

/// Admit a `Shop.buyById` start: no begin in progress, no callbacks, a live parent, and seat
/// capacity.
fn admit_shop_start(hooks: &[Hook], parent: Option<Handle>) -> Result<StartContext, Started> {
    if IN_BEGIN.with(Cell::get) {
        return Err(Started::Refused(
            "a machine begin may not start a machine".into(),
        ));
    }
    if !hooks.is_empty() {
        return Err(Started::Refused(
            "Shop.buyById does not accept callbacks".into(),
        ));
    }
    let context = native_seat_start_context(parent, "Shop")?;
    ensure_native_seat_start_capacity()?;
    Ok(context)
}

pub(super) fn start_bank_family(
    family: &'static str,
    value: Value,
    hooks: Vec<Hook>,
    at: usize,
    parent: Option<Handle>,
) -> Started {
    let sort = family == "bank_task" && value.get("kind").and_then(Value::as_str) == Some("sort");
    match start_bank_family_inner(family, value, hooks, at, parent) {
        // A refused `sortBank` settles as a failed result with the refusal as its reason.
        Started::Refused(reason) if sort => Started::Settled(Outcome::Done(sort_failure(&reason))),
        started => started,
    }
}

pub(super) fn start_bank_family_inner(
    family: &'static str,
    value: Value,
    hooks: Vec<Hook>,
    at: usize,
    parent: Option<Handle>,
) -> Started {
    flush_deferred_bank_cancels();
    let admitted = match admit_bank_start(family, value, &hooks, parent) {
        Ok(admitted) => admitted,
        Err(started) => return started,
    };
    let (handle, id) = match allocate_native_seat_identity("bank") {
        Ok(identity) => identity,
        Err(started) => return started,
    };
    let AdmittedBank {
        context,
        args,
        hook_indices,
        descriptor,
        sort,
    } = admitted;
    if let Err(error) = enqueue_bank_child(id, family, args, context, handle) {
        return Started::Refused(error);
    }
    start_native_seat_row(NativeSeatRowStart {
        family,
        exclusive_group: descriptor.exclusive_group,
        handle,
        context,
        kind: descriptor.kind,
        hooks,
        machine: Box::new(BankSeatMachine(NativeBankChild {
            id,
            family,
            hook_indices,
            seen_prompt: 0,
            awaiting_reply: None,
            cancel_on_drop: false,
            finished: false,
            sort,
        })),
        at,
    })
}

/// A bank start that passed admission: its seat context, its validated arguments, and the hook
/// indices its callbacks map onto.
struct AdmittedBank {
    context: StartContext,
    args: BankSeatArgs,
    hook_indices: Vec<Option<usize>>,
    descriptor: &'static BankFamilyDescriptor,
    sort: bool,
}

/// Admit a bank start under `parent`: a known family, a live context, an immediate outcome or
/// valid arguments whose callbacks match the family, and seat capacity.
fn admit_bank_start(
    family: &'static str,
    value: Value,
    hooks: &[Hook],
    parent: Option<Handle>,
) -> Result<AdmittedBank, Started> {
    let Some(descriptor) = bank_family_descriptor(family) else {
        return Err(Started::Refused(format!("unknown bank family {family:?}")));
    };
    let context = native_seat_start_context(parent, "bank")?;
    match bank_op_immediate_outcome(family, &value) {
        Ok(None) => {}
        Ok(Some(outcome)) => return Err(Started::Settled(outcome)),
        Err(error) => return Err(Started::Refused(error)),
    }
    let mut args = parse_bank_start(family, value).map_err(Started::Refused)?;
    let operation = args.operation();
    let hook_indices = bank_hook_map(family, descriptor, &mut args, hooks)?;
    ensure_native_seat_start_capacity()?;
    Ok(AdmittedBank {
        context,
        args,
        hook_indices,
        descriptor,
        sort: operation == BankSeatOperation::Sort,
    })
}

/// Validate a bank start's arguments against its family, then map its callbacks onto the
/// descriptor's members in the family's own order.
fn bank_hook_map(
    family: &str,
    descriptor: &BankFamilyDescriptor,
    args: &mut BankSeatArgs,
    hooks: &[Hook],
) -> Result<Vec<Option<usize>>, Started> {
    let operation = args.operation();
    if bank_family_for_operation(operation) != family {
        return Err(Started::Refused(format!(
            "bank operation {:?} does not belong to {family}",
            operation
        )));
    }
    validate_bank_args(args, descriptor.kind)?;
    if family == "bank_deposit" && HOST.with(|host| any_open_mirror(&host.borrow(), family)) {
        return Err(Started::Settled(Outcome::Done(Value::Null)));
    }
    if hooks.len() != descriptor.callbacks.len() {
        return Err(Started::Refused(format!(
            "{family} callback count does not match its descriptor"
        )));
    }
    let (hook_indices, hooks_present) = map_hooks(family, descriptor, operation, hooks)?;
    require_bank_hooks(operation, hooks_present).map_err(Started::Refused)?;
    args.set_hooks_present(hooks_present);
    validate_bank_args(args, descriptor.kind)?;
    Ok(hook_indices)
}

/// Map a bank family's callbacks onto its descriptor's members, in the family's own order.
fn map_hooks(
    family: &str,
    descriptor: &BankFamilyDescriptor,
    operation: BankSeatOperation,
    hooks: &[Hook],
) -> Result<(Vec<Option<usize>>, u32), Started> {
    let mut hook_map = [("", 0usize); 3];
    if descriptor.callbacks.len() > hook_map.len() {
        return Err(Started::Refused(format!(
            "{family} has too many callback members"
        )));
    }
    for (index, callback) in descriptor.callbacks.iter().enumerate() {
        hook_map[index] = (*callback, index);
    }
    let hook_map = &hook_map[..descriptor.callbacks.len()];
    bank_hook_indices(descriptor, operation, hook_map, hooks.len(), |index| {
        hooks[index].present
    })
    .map_err(Started::Refused)
}

fn validate_bank_args(
    args: &BankSeatArgs,
    kind: native::request::NativeKind,
) -> Result<(), Started> {
    args.validate(kind)
        .map_err(|error| Started::Refused(error.to_string()))
}

/// Whether a bank mirror of `family` has no terminal yet.
fn any_open_mirror(host: &Host, family: &str) -> bool {
    host.bank_mirrors
        .iter()
        .any(|mirror| mirror.family == family && mirror.terminal.is_none())
}

struct BankSeatMachine(NativeBankChild);

impl Machine for BankSeatMachine {
    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        self.0.step(cx)
    }

    fn snapshot_sensitive(&self) -> bool {
        true
    }

    fn snapshot_step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        self.0.step(cx)
    }

    fn abort(&mut self, _why: AbortReason) {}

    fn release(&self) -> Option<InteractReq> {
        None
    }

    fn walking_operation(&self) -> bool {
        false
    }
}

struct ShopSeatMachine;

impl Machine for ShopSeatMachine {
    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<Value> {
        Step::Wait
    }

    fn snapshot_sensitive(&self) -> bool {
        true
    }

    fn snapshot_step(&mut self, _cx: &mut Cx<'_>) -> Step<Value> {
        Step::Wait
    }

    fn abort(&mut self, _why: AbortReason) {}

    fn release(&self) -> Option<InteractReq> {
        None
    }

    fn walking_operation(&self) -> bool {
        false
    }
}

pub(crate) fn start_with_parent(
    family: &str,
    args: Value,
    hooks: Vec<Hook>,
    at: usize,
    parent: Option<Handle>,
) -> Started {
    if IN_BEGIN.with(Cell::get) {
        return Started::Refused("a machine begin may not start a machine".into());
    }
    if family == SHOP_BUY_BY_ID_FAMILY {
        return start_shop_family(args, hooks, at, parent);
    }
    if let Some(descriptor) = bank_family_descriptor(family) {
        return start_bank_family(descriptor.name, args, hooks, at, parent);
    }
    start_registered_family(family, args, hooks, at, parent)
}

/// Start a family from the in-isolate registry under `parent`.
fn start_registered_family(
    family: &str,
    args: Value,
    hooks: Vec<Hook>,
    at: usize,
    parent: Option<Handle>,
) -> Started {
    let Some(entry) = FAMILIES.iter().find(|entry| entry.name == family) else {
        return Started::Refused(format!("unknown machine family {family:?}"));
    };
    let (context, needs_seat) = match machine_admission(entry, parent) {
        Ok(admitted) => admitted,
        Err(started) => return started,
    };
    let handle = match allocate_machine_handle(needs_seat) {
        Ok(handle) => handle,
        Err(started) => return started,
    };
    with_start_context(context, || (entry.begin)(handle, args, hooks, at))
}

/// Admit a registry family under `parent`: its start context is live, and a native family has seat
/// capacity. Also reports whether the family needs a seat.
fn machine_admission(
    entry: &Entry,
    parent: Option<Handle>,
) -> Result<(StartContext, bool), Started> {
    let context = HOST.with(|host| host.borrow().start_context_for(parent));
    if context.history_expired {
        return Err(Started::Refused("history expired".into()));
    }
    if context.parent_revoked {
        return Err(Started::Refused("parent not live".into()));
    }
    let needs_seat = HOST.with(|host| host.borrow().execution.is_some())
        && native_kind_for_family(entry.name).is_some();
    if needs_seat && HOST.with(|host| host.borrow().pending_starts.len() >= MAX_PENDING_SEAT_STARTS)
    {
        return Err(Started::Refused("native seat start carry is full".into()));
    }
    Ok((context, needs_seat))
}

/// The handle a registry family's row starts under; a native row also needs a valid seat identity.
fn allocate_machine_handle(needs_seat: bool) -> Result<Handle, Started> {
    let Some(handle) = HOST.with(|host| host.borrow_mut().allocate_handle()) else {
        return Err(Started::Refused("machine handle exhausted".into()));
    };
    if needs_seat && RequestId::isolate(handle).is_err() {
        return Err(Started::Refused(
            "native seat request identity exhausted".into(),
        ));
    }
    Ok(handle)
}

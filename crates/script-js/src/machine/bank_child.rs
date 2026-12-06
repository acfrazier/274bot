//! Isolate-side continuation over an admitted native bank seat row.

use api::identity::RequestId;
use api::script_contract::{CallbackCancelReason, DecisionSequence};
use script::native;
use serde_json::Value;
use std::cell::Cell;

use super::bank_family::{
    bank_family_descriptor, bank_family_for_operation, bank_hook_bit, bank_transfer_operation,
    BankFamilyDescriptor,
};
use super::cx::{Called, Cx, Ended, Ending};
use super::family::{Call, Handle, Outcome, Reply, Step, Thrown, MAX_PENDING_SEAT_STARTS};
use super::host::{defer_bank_cancel, flush_deferred_bank_cancels, Host, HOST, IN_BEGIN};
use super::seat_start::{
    BankMirror, BankPrompt, PendingSeatDecision, PendingSeatStart, SeatStartPayload, StartContext,
};

/// One isolate-side continuation over an admitted native bank seat row.
pub(crate) struct NativeBankChild {
    pub(super) id: RequestId,
    pub(super) family: &'static str,
    pub(super) hook_indices: Vec<Option<usize>>,
    pub(super) seen_prompt: u32,
    pub(super) awaiting_reply: Option<DecisionSequence>,
    pub(super) cancel_on_drop: bool,
    pub(super) finished: bool,
    /// `sortBank`: its result carries `unmatched` as channel chunks and its refusal or abort is a
    /// failed `BankSortResult`, not a thrown error.
    pub(super) sort: bool,
}

/// The failed `BankSortResult` a refused or aborted `sortBank` settles with.
pub(super) fn sort_failure(reason: &str) -> Value {
    serde_json::json!({ "sorted": false, "moves": 0, "mode": null, "unmatched": [], "reason": reason })
}

/// Join the consecutive `unmatched` chunks the bounded seat channel carries into one array.
pub(super) fn join_sort_chunks(mut result: Value) -> Value {
    if let Some(Value::Array(chunks)) = result.get_mut("unmatched") {
        let joined: Vec<Value> = chunks
            .drain(..)
            .flat_map(|chunk| match chunk {
                Value::Array(ids) => ids,
                other => vec![other],
            })
            .collect();
        *chunks = joined;
    }
    result
}

/// A `sortBank` seat terminal as the `BankSortResult` it settles with: chunks joined, a refusal or
/// abort a failed result. Idempotent, so an embedded child's step may apply it again.
pub(super) fn sort_outcome(outcome: Outcome) -> Outcome {
    match outcome {
        Outcome::Done(value) => Outcome::Done(join_sort_chunks(value)),
        Outcome::Aborted(reason) => Outcome::Done(sort_failure(reason.as_str())),
        Outcome::Refused(reason) => Outcome::Done(sort_failure(&reason)),
        failed @ Outcome::Failed(_) => failed,
    }
}

pub(super) fn bank_hook_indices(
    descriptor: &BankFamilyDescriptor,
    operation: script::bank::request::BankSeatOperation,
    hook_map: &[(&str, usize)],
    hook_count: usize,
    mut present: impl FnMut(usize) -> bool,
) -> Result<(Vec<Option<usize>>, u32), String> {
    let mut indices = vec![None; descriptor.callbacks.len()];
    let mut hooks_present = 0;
    for (member, index) in hook_map {
        if *index >= hook_count {
            return Err(format!(
                "bank callback {member:?} index {index} is out of range"
            ));
        }
        let Some(slot) = descriptor
            .callbacks
            .iter()
            .position(|callback| callback == member)
        else {
            return Err(format!(
                "bank callback {member:?} is not declared by {}",
                descriptor.name
            ));
        };
        if indices[slot].replace(*index).is_some() {
            return Err(format!("bank callback {member:?} is mapped more than once"));
        }
        if present(*index) {
            hooks_present |= bank_hook_bit(operation, member);
        }
    }
    Ok((indices, hooks_present))
}

pub(super) fn require_bank_hooks(
    operation: script::bank::request::BankSeatOperation,
    hooks_present: u32,
) -> Result<(), String> {
    use script::bank::request::{BankSeatOperation as Op, DEPOSIT_MATCH_HOOK_MATCH};
    if operation == Op::DepositMatch && hooks_present & DEPOSIT_MATCH_HOOK_MATCH == 0 {
        return Err("bank_deposit requires a match function".into());
    }
    Ok(())
}

pub(super) fn enqueue_bank_child(
    id: RequestId,
    family: &'static str,
    args: script::bank::request::BankSeatArgs,
    context: StartContext,
    owner: Handle,
) -> Result<(), String> {
    let descriptor =
        bank_family_descriptor(family).ok_or_else(|| format!("unknown bank family {family:?}"))?;
    let operation = args.operation();
    if bank_family_for_operation(operation) != family {
        return Err(format!(
            "bank operation {:?} does not belong to {family}",
            operation
        ));
    }
    args.validate(descriptor.kind)
        .map_err(|error| error.to_string())?;
    let transfer_busy = bank_transfer_operation(operation)
        || (operation == script::bank::request::BankSeatOperation::BankNearest
            && (args.deposit_all()
                || args.hooks_present() & script::bank::request::BANK_NEAREST_HOOK_DEPOSIT != 0));
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        if host.execution.is_none() {
            return Err("native bank seat requires an active execution".into());
        }
        if host.pending_starts.len() >= MAX_PENDING_SEAT_STARTS {
            return Err("native seat start carry is full".into());
        }
        if bank_mirror_registered(&host, id) {
            return Err("native bank seat identity is already registered".into());
        }
        host.pending_starts.push(PendingSeatStart {
            id,
            parent: context.seat_parent,
            local_parent: context.local_parent,
            kind: descriptor.kind,
            args: SeatStartPayload::Bank(args),
        });
        host.bank_mirrors.push(BankMirror {
            id,
            family,
            transfer_busy,
            prompt: None,
            terminal: None,
            admitted: false,
            orphaned: false,
            owner,
            prompt_seq_seen: 0,
            sort: operation == script::bank::request::BankSeatOperation::Sort,
        });
        Ok(())
    })
}

impl NativeBankChild {
    /// Start one typed native bank request under this row's captured lineage.
    pub(crate) fn start(
        mut args: script::bank::request::BankSeatArgs,
        hook_map: &[(&str, usize)],
        cx: &Cx<'_>,
    ) -> Result<Self, String> {
        flush_deferred_bank_cancels();
        if IN_BEGIN.with(Cell::get) {
            return Err("a machine begin may not start a machine".into());
        }
        if cx.context.history_expired {
            return Err("history expired".into());
        }
        if cx.context.parent_revoked {
            return Err("parent not live".into());
        }
        let operation = args.operation();
        let family = bank_family_for_operation(operation);
        let descriptor = bank_family_descriptor(family)
            .ok_or_else(|| format!("unknown bank family {family:?}"))?;
        let (hook_indices, hooks_present) =
            bank_hook_indices(descriptor, operation, hook_map, cx.hooks.len(), |index| {
                cx.has(index)
            })?;
        require_bank_hooks(operation, hooks_present)?;
        args.set_hooks_present(hooks_present);
        args.validate(descriptor.kind)
            .map_err(|error| error.to_string())?;
        let handle = HOST
            .with(|host| host.borrow_mut().allocate_handle())
            .ok_or_else(|| "native bank seat identity exhausted".to_owned())?;
        let id = RequestId::isolate(handle)
            .map_err(|error| format!("native bank seat identity: {error}"))?;
        enqueue_bank_child(id, family, args, cx.context, cx.handle)?;
        Ok(Self {
            id,
            family,
            hook_indices,
            seen_prompt: 0,
            awaiting_reply: None,
            cancel_on_drop: true,
            finished: false,
            sort: operation == script::bank::request::BankSeatOperation::Sort,
        })
    }

    /// Drive an admitted native bank request once.
    pub(crate) fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        if self.finished {
            return Step::Fail(Thrown::new("native bank child is already settled"));
        }
        let Some((admitted, prompt, terminal)) =
            HOST.with(|host| mirror_view(&host.borrow(), self.id))
        else {
            self.finished = true;
            return Step::Fail(Thrown::new("native bank seat mirror is unavailable"));
        };
        if let Some(outcome) = terminal {
            self.finished = true;
            clear_bank_mirror(self.id);
            return self.settle_step(outcome);
        }
        if !admitted {
            return Step::Wait;
        }
        if let Some(sequence) = self.awaiting_reply {
            return self.step_awaiting_reply(cx, sequence);
        }
        self.step_new_prompt(cx, prompt)
    }

    /// The step for the posted prompt, when it is newer than the last one this child answered.
    fn step_new_prompt(&mut self, cx: &mut Cx<'_>, prompt: Option<BankPrompt>) -> Step<Value> {
        let Some(prompt) = prompt else {
            return Step::Wait;
        };
        let sequence = prompt.sequence.get();
        if sequence <= self.seen_prompt {
            return Step::Wait;
        }
        self.seen_prompt = sequence;
        self.step_prompt(cx, &prompt)
    }

    /// The step that delivers this child's settled outcome to its JS await.
    fn settle_step(&self, outcome: Outcome) -> Step<Value> {
        match outcome {
            Outcome::Done(value) if self.sort => Step::Done(join_sort_chunks(value)),
            Outcome::Done(value) => Step::Done(value),
            Outcome::Failed(thrown) => Step::Fail(thrown),
            Outcome::Aborted(reason) if self.sort => Step::Done(sort_failure(reason.as_str())),
            Outcome::Aborted(reason) => Step::Fail(Thrown::new(format!(
                "native bank seat aborted: {}",
                reason.as_str()
            ))),
            Outcome::Refused(reason) if self.sort => Step::Done(sort_failure(&reason)),
            Outcome::Refused(reason) => {
                Step::Fail(Thrown::new(format!("native bank seat refused: {reason}")))
            }
        }
    }

    /// A callback this child awaited has settled: queue its answer, or fail the row.
    fn step_awaiting_reply(&mut self, cx: &mut Cx<'_>, sequence: DecisionSequence) -> Step<Value> {
        match cx.reply() {
            None => Step::Wait,
            Some(Reply::Value(value)) => {
                if let Err(error) = queue_bank_decision(self.id, sequence, value) {
                    self.fail_callback();
                    return Step::Fail(Thrown::new(error));
                }
                self.awaiting_reply = None;
                Step::Wait
            }
            Some(Reply::Threw(thrown)) => {
                self.fail_callback();
                Step::Fail(thrown)
            }
        }
    }

    /// One new bank prompt: its source-backed hook, its decoded arguments, then its hook path.
    fn step_prompt(&mut self, cx: &mut Cx<'_>, prompt: &BankPrompt) -> Step<Value> {
        let Some((point, hook_index)) =
            bank_prompt_hook(self.family, &prompt.point, &self.hook_indices)
        else {
            self.fail_callback();
            return Step::Fail(Thrown::not_implemented(format!(
                "not impl: no source-backed bank prompt {} / {:?}",
                self.family, prompt.point
            )));
        };
        if !cx.has(hook_index) {
            self.fail_callback();
            return Step::Fail(Thrown::not_implemented(format!(
                "not impl: bank prompt {} / {:?} has no held callback",
                self.family, prompt.point
            )));
        }
        let args = match decode_prompt_args(&prompt.args) {
            Ok(args) => args,
            Err(thrown) => {
                self.fail_callback();
                return Step::Fail(thrown);
            }
        };
        match point.path() {
            native::abi::HookPath::Awaited => {
                self.await_prompt(cx, prompt.sequence, hook_index, args)
            }
            path @ (native::abi::HookPath::CallSync | native::abi::HookPath::Ask) => {
                self.answer_prompt(cx, prompt, hook_index, &args, path)
            }
        }
    }

    /// A prompt whose callback is awaited: the row waits for its settlement.
    fn await_prompt(
        &mut self,
        cx: &mut Cx<'_>,
        sequence: DecisionSequence,
        hook_index: usize,
        args: Vec<Value>,
    ) -> Step<Value> {
        self.awaiting_reply = Some(sequence);
        cx.callback_path = Some(native::abi::HookPath::Awaited);
        Step::Call(Call {
            hook: hook_index,
            args,
        })
    }

    /// A prompt answered synchronously in this step: its value is queued as the decision.
    fn answer_prompt(
        &mut self,
        cx: &mut Cx<'_>,
        prompt: &BankPrompt,
        hook_index: usize,
        args: &[Value],
        path: native::abi::HookPath,
    ) -> Step<Value> {
        match cx.call_prompt(Some(hook_index), args, path) {
            Ok(Called::Settled(Reply::Value(value))) => {
                if let Err(error) = queue_bank_decision(self.id, prompt.sequence, value) {
                    self.fail_callback();
                    Step::Fail(Thrown::new(error))
                } else {
                    Step::Wait
                }
            }
            Ok(Called::Settled(Reply::Threw(_)) | Called::Pending(_) | Called::Terminated) => {
                unreachable!("call_prompt resolves synchronous bank callbacks")
            }
            Err(Ended) => {
                if matches!(cx.ending.as_ref(), Some(Ending::Failed(_))) {
                    self.fail_callback();
                } else {
                    self.mark_orphaned();
                }
                Step::Wait
            }
        }
    }

    pub(super) fn cancel_and_orphan(&mut self, reason: CallbackCancelReason) {
        let id = self.id;
        HOST.with(|host| {
            let mut host = host.borrow_mut();
            drop_pending_decisions(&mut host, id);
            host.queue_cancel(id, reason);
            orphan_mirror(&mut host, id);
        });
        self.awaiting_reply = None;
        self.finished = true;
    }

    pub(super) fn fail_callback(&mut self) {
        if self.cancel_on_drop {
            self.cancel_and_orphan(CallbackCancelReason::HookThrew);
        } else {
            self.mark_orphaned();
        }
    }

    pub(super) fn mark_orphaned(&mut self) {
        let id = self.id;
        HOST.with(|host| orphan_mirror(&mut host.borrow_mut(), id));
        self.finished = true;
    }

    pub(crate) fn cancel(&mut self) {
        if !self.finished {
            self.awaiting_reply = None;
            self.finished = true;
            defer_bank_cancel(self.id);
        }
    }
}

impl Drop for NativeBankChild {
    fn drop(&mut self) {
        if self.cancel_on_drop && !self.finished {
            self.cancel();
        }
    }
}

pub(super) fn bank_prompt_hook(
    family: &str,
    point: &str,
    hook_indices: &[Option<usize>],
) -> Option<(native::PromptPoint, usize)> {
    let descriptor = bank_family_descriptor(family)?;
    let mut rows = native::abi::HOOK_CHARACTERIZATIONS
        .iter()
        .filter(|row| row.families().contains(&family) && row.member() == point);
    let characterization = rows.next()?;
    if rows.next().is_some() {
        return None;
    }
    let point = native::PromptPoint::from_contract_row(characterization)?;
    let index = descriptor
        .callbacks
        .iter()
        .position(|member| *member == point.member())?;
    Some((point, hook_indices.get(index).copied().flatten()?))
}

pub(super) fn queue_bank_decision(
    id: RequestId,
    sequence: DecisionSequence,
    answer: Value,
) -> Result<(), String> {
    let answer = script::channel::encode(&answer).map_err(|error| error.to_string())?;
    if answer.len() > native::seat_rows::MAX_SEAT_BINARY_BYTES {
        return Err(format!(
            "native bank decision exceeds {} bytes",
            native::seat_rows::MAX_SEAT_BINARY_BYTES
        ));
    }
    HOST.with(|host| {
        let mut host = host.borrow_mut();
        if host.execution.is_none() {
            return Err("native bank decision has no active execution".into());
        }
        if decision_queued(&host, id, sequence) {
            return Ok(());
        }
        if host.pending_decisions.len() >= native::seat_rows::MAX_SEAT_DECISIONS {
            return Err("native bank decision carry is full".into());
        }
        host.pending_decisions.push(PendingSeatDecision {
            of: id,
            sequence,
            answer,
        });
        Ok(())
    })
}

pub(super) fn clear_bank_mirror(id: RequestId) {
    HOST.with(|host| clear_mirror_state(&mut host.borrow_mut(), id));
}

fn clear_mirror_state(host: &mut Host, id: RequestId) {
    host.bank_mirrors.retain(|mirror| mirror.id != id);
    host.pending_decisions.retain(|decision| decision.of != id);
    host.pending_cancels.retain(|cancel| cancel.of != id);
}

pub(super) fn bank_mirror_registered(host: &Host, id: RequestId) -> bool {
    host.bank_mirrors.iter().any(|mirror| mirror.id == id)
}

fn decision_queued(host: &Host, id: RequestId, sequence: DecisionSequence) -> bool {
    host.pending_decisions
        .iter()
        .any(|decision| decision.of == id && decision.sequence == sequence)
}

pub(super) fn drop_pending_decisions(host: &mut Host, id: RequestId) {
    host.pending_decisions.retain(|decision| decision.of != id);
}

pub(super) fn orphan_mirror(host: &mut Host, id: RequestId) {
    if let Some(mirror) = host.bank_mirrors.iter_mut().find(|row| row.id == id) {
        mirror.orphaned = true;
    }
}

fn mirror_view(host: &Host, id: RequestId) -> Option<(bool, Option<BankPrompt>, Option<Outcome>)> {
    host.bank_mirrors
        .iter()
        .find(|mirror| mirror.id == id)
        .map(|mirror| {
            (
                mirror.admitted,
                mirror.prompt.clone(),
                mirror.terminal.clone(),
            )
        })
}

fn decode_prompt_args(bytes: &[u8]) -> Result<Vec<Value>, Thrown> {
    match script::channel::decode(bytes) {
        Ok(Value::Array(args)) => Ok(args),
        Ok(_) => Err(Thrown::new("native bank prompt arguments are not an array")),
        Err(error) => Err(Thrown::new(format!(
            "native bank prompt arguments: {error}"
        ))),
    }
}

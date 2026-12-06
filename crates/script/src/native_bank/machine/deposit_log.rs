//! The host-log record of one deposit click: its trace, dispatch receipt, and
//! each observation the awaiting wait reads.

use crate::native::{ActionContext, BankDepositTrace};
use api::quest_progress::EvidenceStamp;
use std::sync::Arc;

/// The observed inventory and bank facts one deposit observation saw.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DepositObservationKey {
    pub(super) main_now: Option<i32>,
    pub(super) side_now: Option<i32>,
    pub(super) bank_now: Option<i32>,
    pub(super) main_revision: Option<u64>,
    pub(super) side_revision: Option<u64>,
}

/// How one observation is labelled in the log, and whether it ends the wait.
pub(super) struct DepositVerdict {
    pub(super) same_session: bool,
    pub(super) terminal: bool,
    pub(super) decision: &'static str,
}

/// The dispatch receipt of a deposit click, as an await reads it.
pub(super) struct Dispatch {
    /// The receipt's evidence, or the awaiting evidence before one posts.
    pub(super) evidence: EvidenceStamp,
    pub(super) accepted: Option<bool>,
    pub(super) chat_since: Option<i32>,
}

pub(super) struct DepositLogState {
    pub(super) request: u64,
    pub(super) trace: Arc<BankDepositTrace>,
    pub(super) last_observation: Option<DepositObservationKey>,
    pub(super) last_logged_tick: u64,
    pub(super) dispatch_evidence: Option<EvidenceStamp>,
    pub(super) dispatch_accepted: Option<bool>,
    pub(super) chat_since: Option<i32>,
}

impl DepositLogState {
    pub(super) fn new(request: u64, trace: Arc<BankDepositTrace>) -> Self {
        Self {
            request,
            last_observation: None,
            last_logged_tick: trace.click_tick,
            trace,
            dispatch_evidence: None,
            dispatch_accepted: None,
            chat_since: None,
        }
    }

    /// Reads the click's dispatch receipt, recording it the first time the
    /// host posts one for this request.
    pub(super) fn observe_dispatch(
        &mut self,
        cx: &ActionContext<'_>,
        evidence: EvidenceStamp,
    ) -> Dispatch {
        if self.dispatch_evidence.is_none() {
            if let Some(receipt) = cx.interaction_receipt(self.request).copied() {
                self.dispatch_evidence = Some(receipt.evidence);
                self.dispatch_accepted = Some(
                    receipt.accepted
                        && receipt.evidence.run == evidence.run
                        && receipt.evidence.sequence >= evidence.sequence,
                );
                self.chat_since = Some(receipt.chat_since);
            }
        }
        Dispatch {
            evidence: self.dispatch_evidence.unwrap_or(evidence),
            accepted: self.dispatch_accepted,
            chat_since: self.chat_since,
        }
    }

    /// Logs one observation, unless it repeats the last one at the same tick
    /// and does not end the wait.
    pub(super) fn observe(
        &mut self,
        stamp: EvidenceStamp,
        key: DepositObservationKey,
        verdict: &DepositVerdict,
    ) {
        let fresh = stamp.tick > self.last_logged_tick;
        if !verdict.terminal && !fresh && self.last_observation == Some(key) {
            return;
        }
        let trace = &self.trace;
        api::host_log!(
            api::hostlog::Category::BankOp,
            api::hostlog::Level::Debug,
            "bank-deposit-observe run={:?} bank_generation={} transfer={} request={} click_tick={} tick={} sequence={} fresh={} id={} main_before={} main_now={:?} side_now={:?} bank_now={:?} main_revision={:?} side_revision={:?} same_session={} elapsed_observed_ticks={} decision={}",
            stamp.run,
            trace.generation,
            trace.transfer,
            self.request,
            trace.click_tick,
            stamp.tick,
            stamp.sequence,
            fresh,
            trace.id,
            trace.main_before,
            key.main_now,
            key.side_now,
            key.bank_now,
            key.main_revision,
            key.side_revision,
            verdict.same_session,
            stamp.tick.saturating_sub(trace.click_tick),
            verdict.decision,
        );
        self.last_observation = Some(key);
        self.last_logged_tick = stamp.tick;
    }

    /// Logs the deposit's settlement result.
    pub(super) fn result(
        &self,
        stamp: EvidenceStamp,
        key: DepositObservationKey,
        result: &str,
        reason: &str,
        level: api::hostlog::Level,
    ) {
        let trace = &self.trace;
        api::host_log!(
            api::hostlog::Category::BankOp,
            level,
            "bank-deposit-result run={:?} bank_generation={} transfer={} request={} click_tick={} tick={} id={} slot={} component={} option={} operation={} main_before={} main_now={:?} side_now={:?} bank_now={:?} elapsed_observed_ticks={} result={} reason={}",
            stamp.run,
            trace.generation,
            trace.transfer,
            self.request,
            trace.click_tick,
            stamp.tick,
            trace.id,
            trace.slot,
            trace.component,
            trace.option,
            trace.operation,
            trace.main_before,
            key.main_now,
            key.side_now,
            key.bank_now,
            stamp.tick.saturating_sub(trace.click_tick),
            result,
            reason,
        );
    }
}

//! Bank seat selection state, the run settings and the seat's start and result surface.

use super::*;
use crate::bank::ops::NoteIntent;
use crate::bank::request::{BankSeatArgs, BankSeatOperation, BANK_NEAREST_HOOK_LOG, HOOK_LOG};
use crate::bank::seat_transfer::TransferHooks;
use crate::native::snapshot_source::BankSelectionInput;
use crate::native::ActionError;
use crate::native_bank::{PickKind, SelectedBank};
use api::named_banks::BankPreferences;
use serde_json::Value;
use std::sync::Mutex;

pub(in crate::slot) fn bank_run_settings(
    bag: Option<&crate::native::SettingsBag>,
    preferences: BankPreferences,
) -> crate::native::SettingsBag {
    let mut bag = bag.cloned().unwrap_or_default();
    bag.insert("useMageBank".into(), Value::Bool(preferences.use_mage_bank));
    bag.insert(
        "useZanarisBank".into(),
        Value::Bool(preferences.use_zanaris_bank),
    );
    bag
}

/// Which bank rows one poll visits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::slot) enum BankPoll {
    /// Every row: a game tick or an evidence wake.
    All,
    /// Only new rows and the owners of incoming callback answers.
    Answered,
}

#[derive(Default)]
pub(in crate::slot) struct BankSeat {
    pub(super) rows: Vec<BankRow>,
    pub(super) values: Vec<(RequestId, Vec<u8>)>,
    /// The native ledger is shared by the slot. This id supplies its seat lineage.
    pub(in crate::slot) action_owner: Option<RequestId>,
    pub(super) note: Option<(u64, NoteIntent)>,
    pub(super) selection: BankSelectionState,
}

#[derive(Default)]
pub(super) struct BankSelectionState {
    pub(super) generation: u64,
    pub(super) current_request_id: Option<RequestId>,
    published: BankSelectionInput,
    published_runtime_generation: Option<u64>,
}

impl BankSelectionState {
    pub(super) fn advance(&mut self) -> Option<u64> {
        let generation = self.generation.checked_add(1)?;
        self.generation = generation;
        Some(generation)
    }

    pub(super) fn admit(&mut self, id: RequestId) -> Option<u64> {
        let generation = self.advance()?;
        self.current_request_id = Some(id);
        Some(generation)
    }

    pub(super) fn invalidate(&mut self) {
        let _ = self.advance();
        self.current_request_id = None;
        self.published = BankSelectionInput::default();
        self.published_runtime_generation = None;
    }

    pub(super) fn for_runtime(&self, runtime_generation: u64) -> BankSelectionInput {
        if self.published_runtime_generation == Some(runtime_generation) {
            self.published
        } else {
            BankSelectionInput::default()
        }
    }

    pub(super) fn publish(
        &mut self,
        id: RequestId,
        generation: u64,
        runtime_generation: u64,
        current_runtime_generation: u64,
        selected: SelectedBank,
    ) {
        if self.current_request_id != Some(id)
            || self.generation != generation
            || runtime_generation != current_runtime_generation
        {
            return;
        }
        self.published = BankSelectionInput {
            request_id: id.get(),
            generation,
            bank_index: if selected.kind == PickKind::NoCandidate {
                -1
            } else {
                i32::from(selected.bank_index)
            },
            kind: selected.kind as u8,
        };
        self.published_runtime_generation = Some(runtime_generation);
    }
}

impl BankSeat {
    pub(in crate::slot) fn has_new_rows(&self) -> bool {
        self.rows.iter().any(|row| row.unpolled)
    }

    pub(in crate::slot) fn result_values<'a>(
        &'a self,
        output: &mut [crate::native::seat_rows::SeatResultValue<'a>],
    ) -> usize {
        for (out, (id, value)) in output.iter_mut().zip(&self.values) {
            *out = crate::native::seat_rows::SeatResultValue { id: *id, value };
        }
        self.values.len()
    }

    pub(super) fn start(
        &mut self,
        id: RequestId,
        mut request: BankSeatArgs,
        runtime_generation: u64,
    ) -> Result<(), ActionError> {
        if self.rows.iter().any(|row| row.id == id) {
            return Ok(());
        }
        let selection_generation = if request.operation == BankSeatOperation::Select {
            Some(self.selection.admit(id).ok_or(ActionError::Cancelled)?)
        } else {
            None
        };
        let family = family(request.operation);
        let trip = (request.operation == BankSeatOperation::BankNearest).then(|| {
            let trip = Trip {
                return_to: request.return_to.take(),
                deposit_all: request.deposit_all,
                common_junk: request.common_junk,
                hooks_present: request.hooks_present,
            };
            request.operation = BankSeatOperation::Open;
            request.deposit_all = false;
            request.common_junk = true;
            request.hooks_present = if trip.hooks_present & BANK_NEAREST_HOOK_LOG != 0 {
                HOOK_LOG
            } else {
                0
            };
            trip
        });
        self.rows.push(BankRow {
            id,
            runtime_generation,
            selection_generation,
            selected_bank: None,
            family,
            job: Job::Start(request),
            unpolled: true,
            trip,
            task: None,
            hooks: Arc::new(Mutex::new(TransferHooks::default())),
            prompt_posted: false,
        });
        Ok(())
    }

    pub(super) fn clear_work(&mut self) {
        self.rows.clear();
        self.values.clear();
        self.action_owner = None;
        self.note = None;
        self.selection.invalidate();
    }
}

//! Trace records of the Grinch state, the scan and each Take.

use super::*;
use crate::ground_take::{GroundRefusal, TakeOutcome};

impl Grinch {
    /// The phase word a trace line reports, and the blocked reason it carries.
    fn trace_phase(&self) -> (&'static str, &'static str) {
        if self
            .failure
            .as_ref()
            .is_some_and(|failure| failure.code.as_ref() == "inventory-blocked")
        {
            let blocked = if self.bank_required {
                "\"deposit_did_not_free_space\""
            } else {
                "\"no_selected_item_to_deposit\""
            };
            return ("inventory_blocked", blocked);
        }
        let phase = match self.phase {
            Phase::AwaitReady => "preparing",
            Phase::Scan => "scanning",
            Phase::Take { .. } => "taking",
            Phase::Bank(_) => "banking",
            Phase::Return(_) => "returning",
            Phase::Idle(..) => "waiting",
            Phase::Stopped => "stopped",
        };
        (phase, "null")
    }
    pub(super) fn trace_state(&self, tick: &mut NativeTick<'_>, foreground: bool) {
        let (phase, blocked) = self.trace_phase();
        let mut message = String::with_capacity(512 + self.failures.records().len() * 160);
        write!(
            message,
            "GRINCH_STATE {{\"run\":{{\"slot\":{},\"run\":{},\"session\":{}}},\"tick\":{},\"anchor\":",
            self.run.slot,
            self.run.run,
            self.run.session,
            tick.cx.evidence().tick,
        )
        .expect("writing into a String");
        if let Some(anchor) = self.anchor {
            write!(
                message,
                "{{\"x\":{},\"z\":{},\"level\":{}}}",
                anchor.x, anchor.z, anchor.level
            )
            .expect("writing into a String");
        } else {
            message.push_str("null");
        }
        write!(
            message,
            ",\"phase\":\"{phase}\",\"blocked_reason\":{blocked},\"picked\":{},\"banked\":{},\"foreground_children\":{},\"id_exclusions\":[",
            self.picked,
            self.banked,
            u8::from(foreground),
        )
        .expect("writing into a String");
        let mut separator = "";
        for (index, id) in self.prepared.ids.iter().enumerate() {
            if self.excluded & (1_u32 << index) != 0 {
                write!(message, "{separator}{id}").expect("writing into a String");
                separator = ",";
            }
        }
        message.push_str("],\"failed_keys\":[");
        for (index, record) in self.failures.records().iter().enumerate() {
            write!(
                message,
                "{}{{\"item_id\":{},\"tile\":{{\"x\":{},\"z\":{},\"level\":{}}},\"failures\":{},\"last_failure_tick\":{},\"excluded\":{}}}",
                if index == 0 { "" } else { "," },
                record.key.id,
                record.key.tile.x,
                record.key.tile.z,
                record.key.tile.level,
                record.failures,
                record.last_failure_tick,
                record.excluded,
            )
            .expect("writing into a String");
        }
        message.push_str("]}");
        tick.output.log(api::hostlog::Level::Debug, &message);
    }

    pub(super) fn trace_take(
        &self,
        tick: &mut NativeTick<'_>,
        key: GroundKey,
        result: &Result<TakeOutcome, ActionError>,
    ) {
        if !api::hostlog::debug_enabled() {
            return;
        }
        let (outcome, units) = match result {
            Ok(TakeOutcome::Picked { units }) => ("picked", *units),
            Ok(TakeOutcome::LostRace) => ("lost_race", 0),
            Ok(TakeOutcome::FailedKey) => ("failed_key", 0),
            Ok(TakeOutcome::Cancelled) | Err(ActionError::Cancelled) => ("cancelled", 0),
            Err(ActionError::GroundTake(GroundRefusal::Capacity)) => ("capacity", 0),
            Err(ActionError::GroundTake(GroundRefusal::AlreadyOwned { .. })) => {
                ("already_owned", 0)
            }
            Err(ActionError::Stale) => ("stale", 0),
            Err(ActionError::Held) => ("held", 0),
            Err(_) => ("action_error", 0),
        };
        tick.output.log(
            api::hostlog::Level::Debug,
            &format!(
                "GRINCH_TAKE {{\"run\":{{\"slot\":{},\"run\":{},\"session\":{}}},\"tick\":{},\"item_id\":{},\"tile\":{{\"x\":{},\"z\":{},\"level\":{}}},\"outcome\":\"{outcome}\",\"units\":{units}}}",
                self.run.slot,
                self.run.run,
                self.run.session,
                tick.cx.evidence().tick,
                key.id,
                key.tile.x,
                key.tile.z,
                key.tile.level,
            ),
        );
    }
}

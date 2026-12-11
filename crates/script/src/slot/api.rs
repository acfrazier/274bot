//! API-owned Gatherer and combat seats. Registration, ticking and authority
//! remain native.
use super::*;
use crate::api_combat::{CombatEnd, CombatPage, CombatSessionRequest};
use crate::api_gather::{GatherCounts, GatherEnd, GatherFailure, GatherPage, GatherPhase};
use crate::combat_session::{CombatSessionCard, Settle, SettleCell};
use crate::native::{
    ActionError, NativeActions, OuterIdentity, Script, ScriptStatus, SettingsBag, StartError,
    StatusValue, WalkHandover, WalkReceipt,
};
use crate::quester::prereq::walk::PrereqWalk;
use api::selected::{ClientRevision, RunKey};
use std::sync::Mutex;

#[path = "progress.rs"]
mod progress;
use progress::ProgressSeat;
#[path = "cast_npc.rs"]
mod cast_npc;
use cast_npc::{complete_api_cast_npc, CastNpcSeat};

#[path = "combat.rs"]
mod combat;
use combat::{Cancel, CombatSeat};
#[path = "api/compat_walk.rs"]
mod compat_walk;
#[path = "api/gather.rs"]
mod gather;
#[path = "api/session.rs"]
mod session;

#[derive(Default)]
pub(super) struct ApiSeat {
    gather: GatherSeat,
    pub(super) page: Option<Arc<GatherPage>>,
    pub(super) terminal: Option<GatherEnd>,
    pub(super) retiring: Vec<Preparation>,
    combat: CombatSeat,
    pub(super) combat_page: Option<Arc<CombatPage>>,
    pub(super) combat_terminal: Option<CombatEnd>,
    progress: ProgressSeat,
    pub(super) progress_page: Option<crate::api_progress::ProgressPage>,
    cast_npc: CastNpcSeat,
    progress_retiring: Vec<progress::ProgressJob>,
    compat_walk: CompatWalkSeat,
    #[cfg(feature = "test-hooks")]
    journal_evidence: Option<(
        api::quest_progress::EvidenceStamp,
        api::quest_progress::EvidenceStamp,
    )>,
}

#[derive(Default)]
enum CompatWalkSeat {
    #[default]
    Idle,
    Owned(Box<CompatWalkOwner>),
}

/// Only a real handover allocates its metadata and continuation together.
struct CompatWalkOwner {
    run: RunKey,
    request_id: RequestId,
    revision: ClientRevision,
    state: CompatWalkState,
}

/// Completion replaces the runner in that same allocation.
enum CompatWalkState {
    Walking(PrereqWalk),
    Finished(Result<WalkReceipt, ActionError>),
}

impl CompatWalkSeat {
    fn request_id(&self) -> Option<RequestId> {
        match self {
            Self::Idle => None,
            Self::Owned(owner) => Some(owner.request_id),
        }
    }

    fn active(&self) -> bool {
        !matches!(self, Self::Idle)
    }
}

#[derive(Default)]
enum GatherSeat {
    #[default]
    Idle,
    AwaitingAdmission {
        token: u64,
        run: RunKey,
        settings: Arc<SettingsBag>,
        selected: Arc<api::game_data::SelectedGameData>,
        banks: Arc<api::named_banks::NamedBankFacts>,
        retained: Arc<Mutex<RetainedMemory>>,
        user_input: bool,
    },
    Preparing {
        token: u64,
        job: Preparation,
        /// Manual movement took over before install.
        user_input: bool,
    },
    Running {
        token: u64,
        run: Box<CompiledRun>,
    },
}

impl GatherSeat {
    fn token(&self) -> Option<u64> {
        match self {
            Self::Idle => None,
            Self::AwaitingAdmission { token, .. } => Some(*token),
            Self::Preparing { token, .. } => Some(*token),
            Self::Running { token, .. } => Some(*token),
        }
    }
}

pub(super) fn counts(status: Option<&ScriptStatus>) -> GatherCounts {
    GatherCounts {
        yielded: status_integer(status, "yielded").clamp(0, u32::MAX as i64) as u32,
        dropped: status_integer(status, "dropped").clamp(0, u32::MAX as i64) as u32,
        deposited: status_integer(status, "deposited").clamp(0, u32::MAX as i64) as u32,
        trips: status_integer(status, "trips").clamp(0, u32::MAX as i64) as u32,
        xp: status_integer(status, "xp").clamp(i32::MIN as i64, i32::MAX as i64) as i32,
    }
}

/// The integer field `key` from a status page, or `0` when the status, the
/// field, or an integer value is absent.
fn status_integer(status: Option<&ScriptStatus>, key: &str) -> i64 {
    let Some(status) = status else {
        return 0;
    };
    let Some(field) = status.fields.iter().find(|field| field.key == key) else {
        return 0;
    };
    match field.value {
        StatusValue::Integer(value) => value,
        _ => 0,
    }
}

fn refusal(error: StartError) -> String {
    match error {
        StartError::Busy => "busy".into(),
        StartError::WorkRefused(refusal) => format!("work-refused:{refusal}"),
        StartError::Unavailable(reason) => format!("unavailable:{reason}"),
        StartError::Facts(error) => format!("facts:{error:?}"),
        StartError::Config(error) => crate::api_gather::settings_refusal(error),
    }
}

impl ApiSeat {
    fn reap(&mut self) {
        let mut index = 0;
        while index < self.retiring.len() {
            if self.retiring[index].is_finished() {
                if let Ok(run) = self.retiring.swap_remove(index).join() {
                    let _ = compiled::destroy_run(Box::new(run), StopReason::Replaced);
                }
            } else {
                index += 1;
            }
        }
        let mut index = 0;
        while index < self.progress_retiring.len() {
            if self.progress_retiring[index].is_finished() {
                let _ = self.progress_retiring.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
    }

    pub(super) fn result_values<'a>(
        &'a self,
        results: &[crate::native::seat::SeatResult],
        output: &mut [crate::native::seat_rows::SeatResultValue<'a>],
    ) -> usize {
        self.cast_npc.result_values(results, output)
    }

    /// Any live API session: they share the slot's one foreground.
    fn busy(&self) -> bool {
        self.gather.token().is_some()
            || self.combat.token().is_some()
            || self.cast_npc.token().is_some()
            || self.progress.token().is_some()
            || self.compat_walk.active()
    }

    /// The phase of an admitted API Session, not the preparation worker's
    /// own progress. Other native/JS families own their own page details.
    pub(super) fn phase_for(&self, id: RequestId) -> Option<crate::native::NativePhase> {
        use crate::native::NativePhase;
        let token = id.get();
        self.gather_phase_for(token)
            .or_else(|| self.combat_phase_for(token))
            .or_else(|| (self.cast_npc.token() == Some(token)).then_some(NativePhase::Working))
            .or_else(|| self.progress_phase_for(token))
            .or_else(|| self.compat_walk_phase_for(token))
    }

    /// The phase the gather seat reports for `token`, if it holds that token.
    fn gather_phase_for(&self, token: u64) -> Option<crate::native::NativePhase> {
        use crate::native::NativePhase;
        match &self.gather {
            GatherSeat::AwaitingAdmission { token: live, .. }
            | GatherSeat::Preparing { token: live, .. }
                if *live == token =>
            {
                Some(NativePhase::Preparing)
            }
            GatherSeat::Running { token: live, run } if *live == token => Some(
                run.output
                    .status
                    .as_ref()
                    .map_or(NativePhase::Working, |s| s.phase),
            ),
            _ => None,
        }
    }

    /// The phase the combat seat reports for `token`, if it holds that token.
    fn combat_phase_for(&self, token: u64) -> Option<crate::native::NativePhase> {
        use crate::native::NativePhase;
        match &self.combat {
            CombatSeat::AwaitingAdmission { token: live, .. }
            | CombatSeat::Preparing { token: live, .. }
                if *live == token =>
            {
                Some(NativePhase::Preparing)
            }
            CombatSeat::Running {
                token: live, run, ..
            } if *live == token => Some(
                run.output
                    .status
                    .as_ref()
                    .map_or(NativePhase::Working, |s| s.phase),
            ),
            #[cfg(feature = "neural-combat")]
            CombatSeat::Neural { token: live, .. } if *live == token => Some(NativePhase::Working),
            _ => None,
        }
    }

    /// The phase the progress seat reports for `token`, if it holds that token.
    fn progress_phase_for(&self, token: u64) -> Option<crate::native::NativePhase> {
        use crate::native::NativePhase;
        match &self.progress {
            ProgressSeat::AwaitingAdmission { token: live, .. }
            | ProgressSeat::Preparing { token: live, .. }
                if *live == token =>
            {
                Some(NativePhase::Preparing)
            }
            ProgressSeat::Reading { token: live, .. } if *live == token => {
                Some(NativePhase::Waiting)
            }
            _ => None,
        }
    }

    /// The phase the compatibility-walk seat reports for `token`, if it holds
    /// that request.
    fn compat_walk_phase_for(&self, token: u64) -> Option<crate::native::NativePhase> {
        use crate::native::NativePhase;
        self.compat_walk
            .request_id()
            .is_some_and(|live| live.get() == token)
            .then_some(NativePhase::Working)
    }
}

impl SlotScript {
    fn api_session_epoch(&self) -> u64 {
        self.seat
            .as_ref()
            .map_or(self.work_epoch, |seat| seat.run().session)
    }

    pub fn api_owns_foreground(&self) -> bool {
        self.api.as_ref().is_some_and(|seat| seat.busy())
    }

    /// A live Gather, Combat, or pending CastNpc request: work in the world
    /// that manual input takes over. A quest progress read moves nothing and
    /// is not included.
    pub fn api_session_takes_manual_input(&self) -> bool {
        self.api.as_ref().is_some_and(|seat| {
            seat.gather.token().is_some()
                || seat.combat.token().is_some()
                || seat.cast_npc.token().is_some()
        })
    }

    pub(super) fn api_status(&self) -> Option<Arc<ScriptStatus>> {
        let seat = self.api.as_ref()?;
        seat.page
            .as_ref()
            .or(seat.combat_page.as_ref())?
            .status
            .clone()
    }

    pub(super) fn api_game_data(&self) -> Option<Arc<api::game_data::SelectedGameData>> {
        let seat = self.api.as_ref()?;
        if let GatherSeat::Running { run, .. } = &seat.gather {
            return Some(Arc::clone(&run.selected));
        }
        if let CombatSeat::Running { run, .. } = &seat.combat {
            return Some(Arc::clone(&run.selected));
        }
        seat.progress
            .selected()
            .or_else(|| seat.cast_npc.selected())
    }

    pub(super) fn tick_api(&mut self, ctx: &mut ScriptCtx<'_>) {
        let Some(mut seat) = self.api.take() else {
            return;
        };
        seat.reap();
        self.tick_api_gather_admit(&mut seat);
        let (installed, user_input) = self.tick_api_gather_join(&mut seat);
        if installed {
            self.api = Some(seat);
            if user_input {
                self.signal_api_gather(|script| script.user_input());
            }
            return;
        }
        self.tick_api_combat(&mut seat, ctx);
        self.tick_api_cast_npc(&mut seat, ctx);
        self.tick_api_compat_walk(&mut seat, ctx);
        self.tick_api_gather_running(&mut seat, ctx);
        self.tick_api_progress(&mut seat, ctx);
        self.api = Some(seat);
    }
}

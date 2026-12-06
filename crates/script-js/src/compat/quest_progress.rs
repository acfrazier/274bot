//! Compat-retained quest-progress and cast-npc machine families.
use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::observed;
use script::api_progress::ProgressPage;
use script::interact::InteractReq;
use serde::Deserialize;

/// One awaited read of a released quest Path or a quest journal.
#[derive(Deserialize)]
pub(crate) struct ProgressQueryArgs {
    #[serde(default)]
    quest: String,
    #[serde(default)]
    journal_only: bool,
}

/// Requests one fresh host-side progress read. The query is exclusive so a
/// newer read supersedes it; the host owns any open journal lifecycle.
pub(crate) struct ProgressQuery {
    token: u64,
    quest: String,
    journal_only: bool,
    emitted_epoch: u64,
    acknowledged: bool,
}

impl Family for ProgressQuery {
    const NAME: &'static str = "quest-progress";
    const EXCLUSIVE: bool = true;
    type Args = ProgressQueryArgs;
    type Output = ProgressPage;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        if args.quest.trim().is_empty() {
            return Begin::Refuse("invalid-args".into());
        }
        let Some(token) = cx.seat_token() else {
            return Begin::Refuse("token-exhausted".into());
        };
        let emitted_epoch = observed::with(observed::Scene::epoch);
        cx.emit(InteractReq::ProgressRead {
            request_id: token,
            name: args.quest.clone(),
            journal_only: args.journal_only,
        });
        Begin::Run(Self {
            token,
            quest: args.quest,
            journal_only: args.journal_only,
            emitted_epoch,
            acknowledged: false,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Self::Output> {
        let (epoch, page) = observed::with(|scene| self.read_scene(scene));

        match page {
            Some(ProgressPage::Reading { .. }) => self.acknowledged = true,
            Some(
                page @ (ProgressPage::Done { .. }
                | ProgressPage::Refused { .. }
                | ProgressPage::JournalDone { .. }),
            ) => {
                return Step::Done(page);
            }
            None => {}
        }

        if !self.acknowledged && epoch != self.emitted_epoch {
            cx.emit(InteractReq::ProgressRead {
                request_id: self.token,
                name: self.quest.clone(),
                journal_only: self.journal_only,
            });
            self.emitted_epoch = epoch;
        }
        Step::Wait
    }
}

impl ProgressQuery {
    /// The posted epoch and this query's own progress page, if one is posted.
    fn read_scene(&self, scene: &observed::Scene) -> (u64, Option<ProgressPage>) {
        let page = scene
            .since_login()
            .api_progress()
            .filter(|page| page.token() == self.token)
            .cloned();
        (scene.epoch(), page)
    }
}

/// One awaited typed spell-on-NPC action; the host native machine owns all
/// target validation, dispatch and receipt evidence. The spell's magic-tab
/// component is looked up here, in the posted rows; a spell that is not posted
/// or a negative target index finishes `false` without a request.
#[derive(Deserialize)]
pub(crate) struct CastNpcArgs {
    spell: String,
    index: i32,
}

pub(crate) struct CastNpc;

impl Family for CastNpc {
    const NAME: &'static str = "cast-npc";
    type Args = CastNpcArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        let component_id = crate::runtime::bindings::posted_spell_button_com(
            &args.spell,
            crate::scene::selected_data::selected_data().as_deref(),
        );
        if component_id < 0 || args.index < 0 {
            return Begin::Done(false);
        }
        let Some(request_id) = cx.seat_token() else {
            return Begin::Refuse("token-exhausted".into());
        };
        cx.emit(InteractReq::CastNpc {
            request_id,
            request: script::combat::CastNpcRequest {
                component_id,
                index: args.index,
            },
        });
        Begin::Run(Self)
    }

    fn step(&mut self, _cx: &mut Cx<'_>) -> Step<Self::Output> {
        Step::Wait
    }
}

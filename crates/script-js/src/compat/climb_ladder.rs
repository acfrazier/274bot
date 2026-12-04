use crate::compat::reach_entity::{find_loc, CLIMB_MS};
use crate::machine::{Begin, Cx, Family, Step};
use crate::scene::observed;
use script::interact::InteractReq;
use serde::Deserialize;
use serde_json::json;

const LOG: usize = 0;

#[derive(Deserialize)]
pub(crate) struct ClimbLadderArgs {
    name: String,
    op: String,
}

enum Phase {
    Missing(String),
    Watch,
}

pub(crate) struct ClimbLadder {
    phase: Phase,
    before_level: Option<i32>,
}

impl Family for ClimbLadder {
    const NAME: &'static str = "climb-ladder";
    const CALLBACKS: &'static [&'static str] = &["log"];
    const KICK_ON_START: bool = true;
    const SYNC_HOOKS: &'static [usize] = &[LOG];

    type Args = ClimbLadderArgs;
    type Output = bool;

    fn begin(args: Self::Args, cx: &mut Cx<'_>) -> Begin<Self> {
        let Some(ladder) = find_loc(&args.name, &args.op, f64::MAX, None) else {
            if !cx.has(LOG) {
                return Begin::Refuse(
                    "climbLadder requires a log callback when no ladder is nearby".to_owned(),
                );
            }
            return Begin::Run(Self {
                phase: Phase::Missing(format!("no '{}' offering '{}' nearby", args.name, args.op)),
                before_level: None,
            });
        };
        let before_level = observed::with(|scene| scene.latest().here().map(|tile| tile.level));
        cx.emit(InteractReq::Loc {
            x: ladder.x,
            z: ladder.z,
            level: ladder.level,
            action: args.op,
            id: Some(ladder.id),
        });
        cx.clock().arm(CLIMB_MS);
        Begin::Run(Self {
            phase: Phase::Watch,
            before_level,
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<bool> {
        match &self.phase {
            Phase::Missing(message) => {
                if cx.ask(LOG, &[json!(message)]).is_err() {
                    return Step::Wait;
                }
                Step::Done(false)
            }
            Phase::Watch => {
                let changed = observed::with(|scene| {
                    scene
                        .latest()
                        .here()
                        .is_some_and(|tile| Some(tile.level) != self.before_level)
                });
                if changed {
                    Step::Done(true)
                } else if cx.clock().bound_reached() {
                    Step::Done(false)
                } else {
                    Step::Wait
                }
            }
        }
    }
}

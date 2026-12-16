//! Frozen `leaveClueDuel`: forfeit at the nearest Forfeit loc, answer
//! 'Yes', then wait to stand outside every pen.

use super::pen_at;
use crate::economy::scene::Pages;
use crate::economy::{with_scene, Host};
use crate::hunt::scene::Tile;
use script::interact::InteractReq;
use std::collections::VecDeque;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

/// Frozen `leaveClueDuel`: the 'Yes' option within 6 s, out of the pen
/// within 10 s of answering it (`ClueDuel.ts:19-21`).
const LEAVE_YES: Duration = Duration::from_secs(6);
const LEAVE_EXIT: Duration = Duration::from_secs(10);

fn offers_forfeit(actions: &[std::rc::Rc<str>]) -> bool {
    actions
        .iter()
        .any(|action| action.eq_ignore_ascii_case("Forfeit"))
}

/// The nearest posted Forfeit loc's op.
fn forfeit_op(pages: &dyn Pages, here: Tile) -> Option<InteractReq> {
    let mut best: Option<(i32, InteractReq)> = None;
    pages.for_each_loc(&mut |loc| {
        let distance = (loc.x - here.x).abs().max((loc.z - here.z).abs());
        let nearer = match &best {
            Some((have, _)) => distance < *have,
            None => true,
        };
        if nearer && offers_forfeit(loc.actions) {
            let op = InteractReq::Loc {
                x: loc.x,
                z: loc.z,
                level: loc.level,
                action: "Forfeit".into(),
                id: Some(loc.id),
            };
            best = Some((distance, op));
        }
        ControlFlow::Continue(())
    });
    best.map(|(_, op)| op)
}

/// The 1-based position of the posted `Yes` option.
fn yes_option(pages: &dyn Pages) -> Option<i32> {
    let mut index = 0;
    let mut found = None;
    pages.for_each_chat_option(&mut |option| {
        index += 1;
        if option.trim() != "Yes" {
            return ControlFlow::Continue(());
        }
        found = Some(index);
        ControlFlow::Break(())
    });
    found
}

/// One leave read: whether the player stands outside every pen, the
/// Forfeit op and the `Yes` option.
struct LeaveRead {
    outside: bool,
    forfeit: Option<InteractReq>,
    yes: Option<i32>,
}

impl LeaveRead {
    fn of(pages: &dyn Pages) -> Self {
        let here = pages.here();
        Self {
            outside: here.is_none_or(|here| pen_at(here).is_none()),
            forfeit: here.and_then(|here| forfeit_op(pages, here)),
            yes: yes_option(pages),
        }
    }
}

/// One leave: forfeit, answer 'Yes', then stand outside every pen.
#[derive(Clone, Copy, Default)]
pub(super) enum Leave {
    #[default]
    Start,
    WaitYes {
        since: Instant,
    },
    WaitOutside {
        since: Instant,
    },
}

impl Leave {
    /// `Some(true)` outside a pen, `Some(false)` when there is no Forfeit
    /// loc or a stage timed out, `None` while leaving.
    pub(super) fn advance(
        &mut self,
        host: &mut dyn Host,
        logs: &mut VecDeque<String>,
    ) -> Option<bool> {
        let read = with_scene(host, |scene| LeaveRead::of(scene.latest()));
        if read.outside {
            return Some(true);
        }
        let now = Instant::now();
        match *self {
            Self::Start => {
                logs.push_back("forfeiting the clue duel".into());
                let Some(op) = read.forfeit else {
                    return Some(false);
                };
                host.emit(op);
                *self = Self::WaitYes { since: now };
                None
            }
            Self::WaitYes { since } => match read.yes {
                Some(option) => {
                    host.emit(InteractReq::Answer { option });
                    *self = Self::WaitOutside { since: now };
                    None
                }
                None => (now.saturating_duration_since(since) >= LEAVE_YES).then_some(false),
            },
            Self::WaitOutside { since } => {
                (now.saturating_duration_since(since) >= LEAVE_EXIT).then_some(false)
            }
        }
    }
}

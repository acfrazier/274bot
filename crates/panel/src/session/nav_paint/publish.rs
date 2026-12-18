//! Committing the nav-debug paint candidate to the focused slot.

use super::*;

/// Commit a candidate only if this slot still owns focused GPU nav paint.
///
/// Candidate construction does not hold the focus lock. Recheck the owner
/// while publishing so an old frame cannot restore paint after focus moves.
pub(in crate::session) fn publish_nav_debug_paint(
    client: &mut Client,
    name: &str,
    focus: &Mutex<crate::focus::Focus>,
    nav_paint_cache: &Mutex<crate::nav_paint_cache::Cache>,
    facts: crate::nav_paint_cache::Facts,
    candidate: Option<Result<(NavDebugPaint, Option<BudgetCharge>), RenderLimit>>,
) -> bool {
    let focus = focus.lock().expect("focus lock is never poisoned");
    let active = focus.focused.as_deref() == Some(name)
        && draw_for_slot(&focus, name)
        && client.nav_debug_drawable();
    let facts = crate::nav_paint_cache::Facts { active, ..facts };
    let changed = nav_paint_cache
        .lock()
        .expect("nav_paint_cache lock is never poisoned")
        .last_frame(name)
        != Some(facts);

    if !active {
        if changed || client.nav_debug_paint().is_some() {
            client.set_nav_debug_paint(None);
        }
        nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .record(
                name,
                crate::nav_paint_cache::Facts {
                    trail: crate::nav_paint_cache::trail_fingerprint(client.try_move_path()),
                    ..facts
                },
            );
        return false;
    }
    if !changed {
        return false;
    }
    let Some(candidate) = candidate else {
        client.set_nav_debug_paint(None);
        nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .invalidate(name);
        return false;
    };
    if client.set_budgeted_nav_debug_paint(candidate).is_ok() {
        nav_paint_cache
            .lock()
            .expect("nav_paint_cache lock is never poisoned")
            .record(
                name,
                crate::nav_paint_cache::Facts {
                    trail: crate::nav_paint_cache::trail_fingerprint(client.try_move_path()),
                    ..facts
                },
            );
        true
    } else {
        false
    }
}

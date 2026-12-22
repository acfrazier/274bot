//! v1 `chooseTarget` (frozen `bot/api/thieving/targets.ts`) as one native
//! call: `__rs2b0t_choose_target(candidatesNearestFirst, reachable)`.
//!
//! ```text
//! for (const c of candidatesNearestFirst) {
//!     if (reachable(c)) return { target: c, blocked: null };
//! }
//! return { target: null, blocked: candidatesNearestFirst[0] ?? null };
//! ```
//!
//! The caller's own iterable is walked with the frozen `for...of`
//! ([`ForOf`]); `reachable` is called once per visited candidate until the
//! first truthy answer, which closes the iterator.

use super::callback_v8 as cb;
use crate::runtime::v8_runtime::Runtime;
use cb::{Callback, ForOf, JsResult, Scope, Val};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_choose_target", choose_target)
}

fn choose_target<'js>(scope: &mut Scope<'js>, args: cb::CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    run(scope, args.get(scope, 0), args.get(scope, 1))
}

fn run<'s>(
    scope: &mut Scope<'s>,
    candidates: Val<'s>,
    reachable: Val<'s>,
) -> JsResult<'s, Val<'s>> {
    let reachable = Callback::plain(scope, reachable, "reachable");
    let null = scope.null();
    let walk = ForOf::open(scope, candidates.clone(), "candidatesNearestFirst")?;
    while let Some(candidate) = walk.step(scope)? {
        let hit = reachable.truthy(scope, std::slice::from_ref(&candidate));
        if walk.body(scope, hit)? {
            walk.close(scope)?;
            return cb::object(scope, &[("target", candidate), ("blocked", null)]);
        }
    }
    let first = cb::get_index(scope, &candidates, 0)?;
    let blocked = if first.is_null_or_undefined() {
        null.clone()
    } else {
        first
    };
    cb::object(scope, &[("target", null), ("blocked", blocked)])
}

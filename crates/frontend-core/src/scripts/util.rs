use std::path::Path;

use vault::ScriptAssignment;

use api::identity::Settlement;

use crate::command::{CommandFailure, Completion};
use crate::session::OperatorSession;

use super::ScriptRunState;

/// The command terminal of a Start withdrawn before it ran, by the reason
/// it was withdrawn.
pub(super) fn withdrawn_terminal(reason: &str) -> Settlement<Completion, CommandFailure> {
    use crate::command::SkipReason;
    match reason {
        "cancelled" => Settlement::Cancelled(api::identity::Cancellation::Operator),
        "already active" | "script already active" => {
            Settlement::Completed(Completion::Skipped(SkipReason::AlreadyActive))
        }
        "logged out" | "disconnected" => {
            Settlement::Completed(Completion::Skipped(SkipReason::NotLoggedIn))
        }
        "removed" => Settlement::Completed(Completion::Skipped(SkipReason::NotLoaded)),
        _ => Settlement::Completed(Completion::Skipped(SkipReason::NotReady)),
    }
}

/// The run of card `key` on `profile`: its identity and generation.
pub(super) fn live_fence<Io>(
    core: &OperatorSession<Io>,
    profile: &str,
    key: &str,
) -> Option<(String, u64)> {
    let play = core.play()?;
    let identity = play.script_source_identity(profile)?;
    if identity != key {
        return None;
    }
    Some((identity, play.script_runtime_generation(profile)?))
}

/// Wall members plus any other slot the session holds.
pub(super) fn slot_names<Io>(core: &OperatorSession<Io>) -> Vec<String> {
    let mut names: Vec<String> = core.members().to_vec();
    for name in core.slots().keys() {
        if !names.iter().any(|n| n == name) {
            names.push(name.clone());
        }
    }
    names
}

pub(super) fn script_active<Io>(core: &OperatorSession<Io>, name: &str) -> bool {
    ScriptRunState::from_script(
        core.play()
            .map_or(script::RunState::Idle, |p| p.script_state(name)),
    )
    .is_live()
}

pub(super) fn wall_member<Io>(core: &OperatorSession<Io>, name: &str) -> bool {
    core.members().iter().any(|member| member == name)
}

pub(super) fn arm_flags<Io>(core: &OperatorSession<Io>, name: &str) -> (bool, bool) {
    match core.play().and_then(|play| play.arm(name)) {
        Some(arm) => (true, arm.login_latched() || arm.wants_logout()),
        None => (false, false),
    }
}

/// The Browse selection a saved assignment names.
pub(crate) fn sel_from_assignment(asg: &ScriptAssignment) -> Option<script::ScriptSel> {
    if asg.source_kind == "compiled" {
        return script::compiled_id(&asg.identity).map(script::ScriptSel::Compiled);
    }
    let source = script::parse_source_kind(&asg.source_kind)?;
    Some(script::ScriptSel::Loaded(source, asg.identity.clone()))
}

/// Whether [`sel_from_assignment`] would name a card for `asg`, decided
/// by borrowing only (the selection `sel_from_assignment` builds clones
/// the stored identity, which a per-frame enable check must not do).
pub(crate) fn assignment_has_sel(asg: &ScriptAssignment) -> bool {
    if asg.source_kind == "compiled" {
        return script::compiled_id(&asg.identity).is_some();
    }
    script::parse_source_kind(&asg.source_kind).is_some()
}

/// Make `dst` a copy of `src`, reusing `dst`'s buffer and elements.
pub(crate) fn refill<T: Clone>(dst: &mut Vec<T>, src: &[T]) {
    dst.truncate(src.len());
    let kept = dst.len();
    dst.clone_from_slice(&src[..kept]);
    dst.extend_from_slice(&src[kept..]);
}

#[cfg(any(feature = "js", feature = "luau"))]
/// The library lookup for a card: a File card by path, others by name.
pub(super) fn lookup_name(source: script::ScriptSource, name: &str, path: &Path) -> String {
    match source {
        script::ScriptSource::File => path.to_string_lossy().into_owned(),
        _ => name.to_string(),
    }
}

/// Whether a loaded card is a Luau script: a built-in id, or a `.luau` file.
/// Built-in cards other than Luau scripts do not exist.
pub(super) fn is_luau_identity(source: script::ScriptSource, identity: &str) -> bool {
    match source {
        script::ScriptSource::Builtin => true,
        script::ScriptSource::File => Path::new(identity)
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("luau")),
        script::ScriptSource::Catalog => false,
    }
}

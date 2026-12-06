//! `WalkExecutor.probeDest`: the destination probe and its arguments.

use super::*;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeDestArgs {
    #[serde(default)]
    pub(in crate::travel) dest: Value,
    #[serde(default)]
    pub(in crate::travel) max_expansions: Value,
}

pub(in crate::travel) fn probe_dest_integer(value: &Value) -> Option<i32> {
    let number = value.as_f64()?;
    (number.is_finite()
        && number.fract() == 0.0
        && (i32::MIN as f64..=i32::MAX as f64).contains(&number))
    .then_some(number as i32)
}

pub(in crate::travel) fn probe_dest_tile(value: &Value) -> Option<WorldTile> {
    let fields = value.as_object()?;
    let x = probe_dest_integer(fields.get("x")?)?;
    let z = probe_dest_integer(fields.get("z")?)?;
    let level = fields
        .get("level")
        .filter(|value| !value.is_null())
        .map_or(Some(0), probe_dest_integer)?;
    Some(WorldTile { x, z, level })
}

pub(in crate::travel) fn probe_dest_max_expansions(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.is_finite() && number.fract() == 0.0 && (1.0..=MAX_SAFE_JS_INTEGER).contains(&number))
        .then_some(number as u64)
}

/// Frozen `WalkExecutor.probeDest(dest, maxExpansions)`: the
/// `walk-probe-dest` family's core.
pub struct ProbeDest {
    pub(in crate::travel) token: u64,
}

impl ProbeDest {
    pub fn begin(args: ProbeDestArgs, host: &mut dyn Host) -> Start<Self, Value> {
        let (Some(dest), Some(_), Some(from)) = (
            probe_dest_tile(&args.dest),
            probe_dest_max_expansions(&args.max_expansions),
            here(),
        ) else {
            return Start::Done(json!({"ok": false, "terminal": null}));
        };
        // The count is accepted at the API boundary, but native routing uses
        // NODE_BUDGET just like the walk verifier.
        let token = host
            .inspect_wait(&json!({
                "op": "begin",
                "from": { "x": from.x, "z": from.z, "level": from.level },
                "to": { "x": dest.x, "z": dest.z, "level": dest.level },
                "allow_teleports": false,
                "allow_wilderness": true,
                "allow_bank_fetch": false,
                "timeout_ms": PROBE_TIMEOUT_MS,
            }))
            .as_u64()
            .unwrap_or(0);
        if token == 0 {
            return Start::Done(json!({"ok": false, "terminal": null}));
        }
        host.emit(InteractReq::InspectRoute {
            x: dest.x,
            z: dest.z,
            level: dest.level,
            from_x: from.x,
            from_z: from.z,
            from_level: from.level,
            allow_teleports: false,
            allow_wilderness: true,
            allow_bank_fetch: false,
            max_expansions: None,
            avoid: Vec::new(),
            cross: Vec::new(),
            request_id: token,
        });
        Start::Run(Self { token })
    }

    pub fn poll(&mut self, host: &mut dyn Host) -> Poll<Value> {
        let settled = host
            .inspect_wait(&json!({
                "op": "settled",
                "token": self.token,
            }))
            .as_bool()
            .unwrap_or(false);
        if !settled {
            return Poll::Wait;
        }
        let route = host.inspect_wait(&json!({
            "op": "value",
            "token": self.token,
        }));
        let ok = route.get("ok").and_then(Value::as_bool).unwrap_or(false);
        let terminal = if ok {
            route.get("terminal").cloned().unwrap_or(Value::Null)
        } else {
            Value::Null
        };
        Poll::Done(json!({"ok": ok, "terminal": terminal}))
    }
}

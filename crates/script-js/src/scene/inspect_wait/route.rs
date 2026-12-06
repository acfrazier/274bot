use crate::scene::json_args::{json_bool, json_i32};
use script::interact::{InspectAvoidWire, InteractReq};
use script::travel::walk::avoid_refusal;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RouteSpec {
    pub(super) from: (i32, i32, i32),
    pub(super) to: (i32, i32, i32),
    pub(super) allow_teleports: bool,
    pub(super) allow_wilderness: bool,
    pub(super) allow_bank_fetch: bool,
    pub(super) avoid: Vec<InspectAvoidWire>,
    pub(super) cross: Vec<String>,
    pub(super) max_expansions: Option<u64>,
}

impl RouteSpec {
    pub(super) fn from_begin(input: &Value) -> Self {
        let opts = input.get("opts").unwrap_or(&Value::Null);
        Self {
            from: tile_xyz(Self::input_or_opts(input, opts, "from")),
            to: tile_xyz(Self::input_or_opts(input, opts, "to")),
            allow_teleports: json_bool(Self::teleport_field(input, opts)),
            allow_wilderness: json_bool(Self::input_or_opts(input, opts, "allow_wilderness")),
            allow_bank_fetch: json_bool(Self::input_or_opts(input, opts, "allow_bank_fetch")),
            avoid: avoid_spec(Self::avoid_field(input, opts)),
            cross: cross_spec(Self::cross_field(input, opts)),
            max_expansions: Self::max_expansions_field(input, opts).and_then(Value::as_u64),
        }
    }

    /// The input's own field, else the same key under `opts`.
    fn input_or_opts<'a>(input: &'a Value, opts: &'a Value, key: &str) -> Option<&'a Value> {
        input.get(key).or_else(|| opts.get(key))
    }

    fn teleport_field<'a>(input: &'a Value, opts: &'a Value) -> Option<&'a Value> {
        input
            .get("allow_teleports")
            .or_else(|| opts.get("allow_teleports"))
            .or_else(|| opts.get("useTeleportCatalog"))
            .or_else(|| policy_teleports(opts))
    }

    fn avoid_field<'a>(input: &'a Value, opts: &'a Value) -> Option<&'a Value> {
        input
            .get("avoid")
            .or_else(|| opts.get("avoid"))
            .or_else(|| opts.get("avoidZones"))
    }

    fn cross_field<'a>(input: &'a Value, opts: &'a Value) -> Option<&'a Value> {
        input
            .get("cross")
            .or_else(|| opts.get("cross"))
            .or_else(|| opts.get("crossZones"))
            .or_else(|| opts.get("cross_zones"))
    }

    fn max_expansions_field<'a>(input: &'a Value, opts: &'a Value) -> Option<&'a Value> {
        input
            .get("max_expansions")
            .or_else(|| input.get("maxExpansions"))
            .or_else(|| opts.get("maxExpansions"))
    }
    pub(super) fn from_route(req: &InteractReq) -> Option<Self> {
        let InteractReq::InspectRoute {
            x,
            z,
            level,
            from_x,
            from_z,
            from_level,
            allow_teleports,
            allow_wilderness,
            allow_bank_fetch,
            avoid,
            cross,
            max_expansions,
            ..
        } = req
        else {
            return None;
        };
        Some(Self {
            from: (*from_x, *from_z, *from_level),
            to: (*x, *z, *level),
            allow_teleports: *allow_teleports,
            allow_wilderness: *allow_wilderness,
            allow_bank_fetch: *allow_bank_fetch,
            avoid: avoid.clone(),
            cross: cross.clone(),
            max_expansions: *max_expansions,
        })
    }
}

pub(super) fn begin_invalid(input: &Value) -> bool {
    let opts = input.get("opts").unwrap_or(&Value::Null);
    refused_options(opts) || refused_limits(input, opts) || refused_route(input, opts)
}

/// The option keys that name a feature this route cannot honour.
const REFUSED_POLICY_KEYS: [&str; 5] = [
    "distanceBeforeTeleport",
    "allowTeleportIds",
    "denyTeleportIds",
    "useShips",
    "useShortcuts",
];

fn refused_options(opts: &Value) -> bool {
    opts.get("avoidDoors").is_some()
        || opts.get("state").is_some()
        || opts.get("policy").is_some_and(refused_policy)
}

fn refused_policy(policy: &Value) -> bool {
    REFUSED_POLICY_KEYS
        .iter()
        .any(|key| policy.get(key).is_some())
}

fn refused_limits(input: &Value, opts: &Value) -> bool {
    input
        .get("max_expansions")
        .or_else(|| input.get("maxExpansions"))
        .or_else(|| opts.get("maxExpansions"))
        .is_some_and(bad_expansions)
}

fn bad_expansions(value: &Value) -> bool {
    value
        .as_u64()
        .is_none_or(|limit| limit == 0 || limit > 9_007_199_254_740_991)
}

fn refused_route(input: &Value, opts: &Value) -> bool {
    opts.get("avoidZones")
        .or_else(|| input.get("avoid"))
        .is_some_and(refused_avoid)
        || input.get("from").is_some_and(|from| !tile_ok(from))
        || input.get("to").is_some_and(|to| !tile_ok(to))
}

fn refused_avoid(value: &Value) -> bool {
    match serde_json::from_value::<Vec<InspectAvoidWire>>(value.clone()) {
        Ok(avoid) => avoid_refusal(&avoid).is_some(),
        Err(_) => true,
    }
}

fn tile_ok(tile: &Value) -> bool {
    let level = json_i32(tile.get("level"));
    (0..=3).contains(&level)
}

fn tile_xyz(tile: Option<&Value>) -> (i32, i32, i32) {
    let Some(tile) = tile else {
        return (0, 0, 0);
    };
    (
        json_i32(tile.get("x")),
        json_i32(tile.get("z")),
        json_i32(tile.get("level")),
    )
}

fn avoid_spec(value: Option<&Value>) -> Vec<InspectAvoidWire> {
    value
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

fn cross_spec(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(|value| serde_json::from_value(value.clone()).ok())
        .unwrap_or_default()
}

pub(super) fn route_args_invalid(req: &InteractReq) -> bool {
    let InteractReq::InspectRoute {
        level,
        from_level,
        avoid,
        cross,
        max_expansions,
        ..
    } = req
    else {
        return false;
    };
    !(0..=3).contains(from_level)
        || !(0..=3).contains(level)
        || avoid_refusal(avoid).is_some()
        || cross.len() > 8
        || max_expansions.is_some_and(|limit| limit == 0 || limit > 9_007_199_254_740_991)
}

fn policy_teleports(opts: &Value) -> Option<&Value> {
    opts.get("policy")?.get("useTeleports")
}

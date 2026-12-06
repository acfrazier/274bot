//! Camp rows: the per-camp row views, bait vendors and the camp facts that
//! feed each gather table row.

use super::*;

/// What one camp row is built from: the generated literal plus what `withCampCook` derived for fishing.
pub(super) struct RowView<'a> {
    pub(super) camp: &'a GatherCamp,
    pub(super) keys: &'a [CampKey],
    pub(super) range: Option<usize>,
    pub(super) obstacles: Option<&'a [&'static str]>,
    pub(super) notes: Option<&'a str>,
}

pub(super) fn bait_vendor<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    vendor: &gather_camps::BaitVendor,
) -> JsResult<'s, Value<'s>> {
    let values = [
        cb::string(scope, vendor.keeper),
        tile(scope, vendor.stand)?,
        int(scope, vendor.price),
        cb::string(scope, vendor.item),
    ];
    object(scope, &["keeper", "stand", "price", "item"], &values)
}

/// A table the build lacks (no local game data) refuses as a `TypeError` naming the table.
pub(super) fn facts<'s, T>(
    scope: &mut v8::PinScope<'s, '_>,
    result: Result<T, FactError>,
) -> JsResult<'s, T> {
    result.map_err(|error| cb::type_error(scope, &format!("gather catalog: {error:?}")))
}

/// One camp object. `banks` shares one `Tile` per distinct bank stand within a table, as the upstream `BANK`
/// constants do.
pub(super) fn camp_row<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    banks: &mut Vec<(WorldTile, Value<'s>)>,
    row: &RowView<'_>,
) -> JsResult<'s, Value<'s>> {
    let mut names = Vec::with_capacity(row.keys.len());
    let mut values = Vec::with_capacity(row.keys.len());
    for key in row.keys {
        names.push(key.as_str());
        values.push(camp_key_value(scope, banks, row, key)?);
    }
    object(scope, &names, &values)
}

fn camp_key_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    banks: &mut Vec<(WorldTile, Value<'s>)>,
    row: &RowView<'_>,
    key: &CampKey,
) -> JsResult<'s, Value<'s>> {
    let camp = row.camp;
    match key {
        CampKey::Name => Ok(cb::string(scope, camp.name)),
        CampKey::Spot => tile(scope, camp.spot),
        CampKey::BankStand => bank_stand_value(scope, banks, camp.bank_stand),
        CampKey::Verified => Ok(boolean(scope, camp.verified)),
        CampKey::BoothName | CampKey::BoothOp | CampKey::Notes => Ok(text_value(scope, row, key)),
        CampKey::CampRadius | CampKey::ChaseRadius | CampKey::RecommendedCombat => {
            Ok(number_value(scope, row, key))
        }
        CampKey::Obstacles | CampKey::Resources => Ok(string_list_value(scope, row, key)),
        CampKey::AvoidSpots | CampKey::Sweep => tiles_value(scope, row, key),
        CampKey::BaitVendor => bait_vendor_value(scope, camp),
        CampKey::RangeStand | CampKey::RangeName => range_value(scope, row, key),
    }
}

fn bait_vendor_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    camp: &GatherCamp,
) -> JsResult<'s, Value<'s>> {
    match &camp.bait_vendor {
        Some(vendor) => bait_vendor(scope, vendor),
        None => Ok(undefined(scope)),
    }
}

/// The bank stand's `Tile`, shared by identity with the table's earlier rows of the same stand.
fn bank_stand_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    banks: &mut Vec<(WorldTile, Value<'s>)>,
    at: WorldTile,
) -> JsResult<'s, Value<'s>> {
    if let Some((_, shared)) = banks.iter().find(|(stand, _)| *stand == at) {
        return Ok(*shared);
    }
    let created = tile(scope, at)?;
    banks.push((at, created));
    Ok(created)
}

fn text_value<'s>(scope: &mut v8::PinScope<'s, '_>, row: &RowView<'_>, key: &CampKey) -> Value<'s> {
    match key {
        CampKey::BoothName => optional(scope, row.camp.booth_name, |s, v| cb::string(s, v)),
        CampKey::BoothOp => optional(scope, row.camp.booth_op, |s, v| cb::string(s, v)),
        _ => optional(scope, row.notes, |s, v| cb::string(s, v)),
    }
}

fn number_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &RowView<'_>,
    key: &CampKey,
) -> Value<'s> {
    let camp = row.camp;
    match key {
        CampKey::CampRadius => optional(scope, camp.camp_radius, |s, v| int(s, v)),
        CampKey::ChaseRadius => optional(scope, camp.chase_radius, |s, v| int(s, v)),
        _ => optional(scope, camp.recommended_combat, |s, v| int(s, v)),
    }
}

fn string_list_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &RowView<'_>,
    key: &CampKey,
) -> Value<'s> {
    match key {
        CampKey::Obstacles => match row.obstacles {
            Some(obstacles) => strings(scope, obstacles.iter().copied()),
            None => undefined(scope),
        },
        _ => match row.camp.resources {
            Some(resources) => strings(scope, resources.iter().copied()),
            None => undefined(scope),
        },
    }
}

fn tiles_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &RowView<'_>,
    key: &CampKey,
) -> JsResult<'s, Value<'s>> {
    let spots = match key {
        CampKey::AvoidSpots => row.camp.avoid_spots,
        _ => row.camp.sweep,
    };
    match spots {
        Some(spots) => tiles(scope, spots),
        None => Ok(undefined(scope)),
    }
}

fn range_value<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    row: &RowView<'_>,
    key: &CampKey,
) -> JsResult<'s, Value<'s>> {
    match key {
        CampKey::RangeStand => {
            let Some(index) = row.range else {
                return Err(cb::type_error(
                    scope,
                    "gather catalog: rangeStand without a surface",
                ));
            };
            let object = surface_by_index(scope, index)?;
            cb::get(scope, object, "stand")
        }
        _ => match row.range {
            Some(index) => {
                let surfaces = facts(scope, cook::fish_camp_cook_surfaces())?;
                let Some(surface) = surfaces.get(index) else {
                    return Err(cb::type_error(
                        scope,
                        "gather catalog: rangeName without a surface",
                    ));
                };
                Ok(cb::string(scope, surface.loc_name))
            }
            None => Ok(undefined(scope)),
        },
    }
}

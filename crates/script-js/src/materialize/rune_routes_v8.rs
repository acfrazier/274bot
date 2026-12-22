//! Materialize the runecrafting compatibility catalog from the Rust route roster.
use super::callback_v8 as cb;
use crate::content::{RuneRoute, RUNE_ROUTES};
use crate::js_engine::{Arr, CallArgs, JsResult, Obj, Scope, Val};
use crate::runtime::v8_runtime::Runtime;

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    cb::install(runtime, "__rs2b0t_rune_craft_locations", catalog)
}

fn catalog<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    materialize(scope, &args.get(scope, 0))
}

fn materialize<'js>(scope: &Scope<'js>, tile_constructor: &Val<'js>) -> JsResult<'js, Val<'js>> {
    let Some(default_route) = RUNE_ROUTES.first() else {
        return Err(cb::type_error(
            scope,
            "the runecrafting route roster must contain its default",
        ));
    };
    let runes = scope.new_object()?;
    let options = scope.new_array()?;
    for (index, route) in RUNE_ROUTES.iter().enumerate() {
        add_route(scope, tile_constructor, &runes, &options, index, route)?;
    }
    cb::object(
        scope,
        &[
            ("RUNES", runes.into_val()),
            ("RUNE_OPTIONS", options.into_val()),
            ("DEFAULT_RUNE", cb::string(scope, default_route.rune)),
        ],
    )
}

/// Build one route's value, store it under its rune, and record the rune as
/// option `index`.
fn add_route<'js>(
    scope: &Scope<'js>,
    tile_constructor: &Val<'js>,
    runes: &Obj<'js>,
    options: &Arr<'js>,
    index: usize,
    route: &RuneRoute,
) -> JsResult<'js, ()> {
    let tile_args = [
        scope.int(route.ruins.x),
        scope.int(route.ruins.z),
        scope.int(route.ruins.level),
    ];
    let ruins = cb::construct(scope, tile_constructor, &tile_args, "Tile")?;
    let rune = cb::string(scope, route.rune);
    let route_value = cb::object(
        scope,
        &[
            ("rune", rune.clone()),
            ("talisman", cb::string(scope, route.talisman)),
            ("level", scope.int(route.level)),
            ("bank", cb::string(scope, route.bank)),
            ("ruins", ruins),
        ],
    )?;
    runes.create_data_property(scope, route.rune, route_value)?;
    options.set(scope, index, rune)
}

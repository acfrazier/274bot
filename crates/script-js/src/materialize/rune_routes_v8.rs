//! Materialize the runecrafting compatibility catalog from the Rust route roster.
use super::callback_v8;
use crate::runtime::v8_runtime::Runtime;
use script::content::{RuneRoute, RUNE_ROUTES};

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    callback_v8::install(runtime, "__rs2b0t_rune_craft_locations", catalog)
}

fn catalog<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    rv: v8::ReturnValue,
) {
    let result = materialize(scope, args.get(0));
    callback_v8::finish(scope, rv, result);
}

fn materialize<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    let runes = v8::Object::new(scope);
    let options = v8::Array::new(scope, RUNE_ROUTES.len() as i32);
    let mut default_rune = None;

    for (index, route) in RUNE_ROUTES.iter().enumerate() {
        let rune = add_route(scope, tile_constructor, &runes, &options, index, route)?;
        if index == 0 {
            default_rune = Some(rune);
        }
    }

    let default_rune =
        default_rune.expect("the runecrafting route roster must contain its default");
    callback_v8::object(
        scope,
        &[
            ("RUNES", runes.into()),
            ("RUNE_OPTIONS", options.into()),
            ("DEFAULT_RUNE", default_rune),
        ],
    )
}

/// Build one route's value, store it under its rune, and record the rune as
/// option `index`. Returns the rune string.
fn add_route<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    tile_constructor: v8::Local<'s, v8::Value>,
    runes: &v8::Local<'s, v8::Object>,
    options: &v8::Local<'s, v8::Array>,
    index: usize,
    route: &RuneRoute,
) -> callback_v8::JsResult<'s, v8::Local<'s, v8::Value>> {
    let tile_args: [v8::Local<'s, v8::Value>; 3] = [
        v8::Integer::new(scope, route.ruins.x).into(),
        v8::Integer::new(scope, route.ruins.z).into(),
        v8::Integer::new(scope, route.ruins.level).into(),
    ];
    let ruins = callback_v8::construct(scope, tile_constructor, &tile_args, "Tile")?;
    let rune = callback_v8::string(scope, route.rune);
    let talisman = callback_v8::string(scope, route.talisman);
    let level = v8::Integer::new(scope, route.level).into();
    let bank = callback_v8::string(scope, route.bank);
    let route_value = callback_v8::object(
        scope,
        &[
            ("rune", rune),
            ("talisman", talisman),
            ("level", level),
            ("bank", bank),
            ("ruins", ruins),
        ],
    )?;

    if !callback_v8::catching(scope, |s| {
        runes.create_data_property(s, rune.cast(), route_value)
    })? {
        return Err(callback_v8::type_error(
            scope,
            "could not materialize runecrafting route",
        ));
    }

    if !callback_v8::catching(scope, |s| options.set_index(s, index as u32, rune))? {
        return Err(callback_v8::type_error(
            scope,
            "could not materialize runecrafting options",
        ));
    }
    Ok(rune)
}

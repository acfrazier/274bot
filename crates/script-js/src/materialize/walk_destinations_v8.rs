//! The selected walk destination table, materialized once per runtime.
use super::callback_v8 as cb;
use crate::js_engine::{CallArgs, JsResult, RootVal, Scope, Val};
use crate::runtime::v8_runtime::Runtime;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{cell::RefCell, rc::Rc};

#[cfg(test)]
static CALLBACK_COUNT: AtomicUsize = AtomicUsize::new(0);

type Shared = Rc<RefCell<Catalog>>;
#[derive(Default)]
struct Catalog {
    values: Option<RootVal>,
}

pub(crate) fn install(runtime: &mut Runtime) -> Result<(), String> {
    if !runtime.set_slot(Shared::default()) {
        return Err("walk destination cache already installed".into());
    }
    cb::install(runtime, "__rs2b0t_walk_catalog", catalog_callback)
}

fn catalog_callback<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    #[cfg(test)]
    CALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
    materialize(scope, args)
}

fn shared<'js>(scope: &Scope<'js>) -> JsResult<'js, Shared> {
    crate::runtime::v8_runtime::slot::<RefCell<Catalog>>(scope)
        .ok_or_else(|| cb::not_impl(scope, "walk destinations"))
}

fn row<'js>(scope: &Scope<'js>, name: Val<'js>, tile: Val<'js>) -> JsResult<'js, Val<'js>> {
    cb::object(scope, &[("name", name), ("tile", tile)])
}

fn materialize<'js>(scope: &mut Scope<'js>, args: CallArgs<'js>) -> JsResult<'js, Val<'js>> {
    let shared = shared(scope)?;
    if let Some(values) = shared.borrow().values.as_ref() {
        return Ok(values.open(scope));
    }

    let constructor = args.get(scope, 0);
    if constructor.as_fn().is_none() {
        return Err(cb::type_error(
            scope,
            "walk destinations: Tile must be a constructor",
        ));
    }

    let destinations = script::native::walk::walk_destinations();
    let rows = scope.new_array()?;
    let options = scope.new_array()?;
    for (index, destination) in destinations.iter().enumerate() {
        let name = cb::string(scope, destination.name);
        let tile_args = [
            cb::num(scope, f64::from(destination.x)),
            cb::num(scope, f64::from(destination.z)),
            cb::num(scope, f64::from(destination.level)),
        ];
        let tile = cb::construct(scope, &constructor, &tile_args, "Tile")?;
        rows.set(scope, index, row(scope, name.clone(), tile)?)?;
        options.set(scope, index, name)?;
    }
    let values = scope.new_array()?;
    values.set(scope, 0, rows.into_val())?;
    values.set(scope, 1, options.into_val())?;
    let values = values.into_val();
    shared.borrow_mut().values = Some(RootVal::new(scope, values.clone()));
    Ok(values)
}

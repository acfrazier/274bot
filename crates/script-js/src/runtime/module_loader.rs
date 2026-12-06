//! In-memory ES module loading for one isolate.
//!
//! Every module lives at a `file:` URL in one synthetic tree
//! (`/rs2b0t/bot/...`); nothing is read from disk. A URL names a source in
//! one of two places: the sources admitted for this load (the card, its
//! siblings and the host wrapper, owned) or the embedded shim table (static,
//! handed to V8 without a copy when ASCII). Any other URL fails closed.
//!
//! - A module is compiled once, on first use, and registered under its URL
//!   before V8 links it, so cycles and re-exports resolve to the one record.
//! - V8 asks for each import with the importing module; the request is
//!   resolved against that module's own URL (found again by V8's identity
//!   hash).
//! - [`Runtime::load_modules`] evaluates the supplied modules in order and
//!   requires each to finish: a rejection, an unhandled rejection or a
//!   top-level await that cannot settle fails the load.
//! - `import()` resolves through the same registry. The load runs as its own
//!   microtask, after the importing code's current step, and the callbacks
//!   never run the microtask queue themselves.

use super::v8_runtime::{self, JsError, Runtime};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::num::NonZeroI32;
use std::path::Path;
use std::rc::Rc;
use url::Url;

/// One module the isolate may load: its path in the synthetic module tree
/// and its JavaScript source. Embedded sources are borrowed, a card's own
/// files are owned.
#[derive(Clone, Debug)]
pub struct ModuleSource {
    path: Cow<'static, str>,
    source: Cow<'static, str>,
}

impl ModuleSource {
    pub fn new(path: impl Into<Cow<'static, str>>, source: impl Into<Cow<'static, str>>) -> Self {
        Self {
            path: path.into(),
            source: source.into(),
        }
    }

    pub fn filename(&self) -> &Path {
        Path::new(self.path.as_ref())
    }

    pub fn contents(&self) -> &str {
        &self.source
    }
}

/// The canonical URL of an absolute path in the synthetic module tree. The
/// same on every platform: the tree is not the host file system.
pub(crate) fn module_url(path: &Path) -> Option<Url> {
    let path = path.to_str()?.strip_prefix('/')?;
    let mut url = Url::parse("file:///").ok()?;
    url.path_segments_mut().ok()?.extend(path.split('/'));
    Some(url)
}

/// The path in the synthetic module tree that `url` names: the inverse of
/// [`module_url`], and of nothing else. A module has one URL, so a host, a
/// query, a fragment or another spelling of the path names no module:
/// otherwise the same source would load again as a second module.
pub(crate) fn module_path(url: &Url) -> Option<Cow<'_, str>> {
    if url.scheme() != "file" {
        return None;
    }
    let path = url.path();
    let path = if path.contains('%') {
        let mut bytes = Vec::with_capacity(path.len());
        let mut rest = path.as_bytes();
        while let Some((&byte, tail)) = rest.split_first() {
            let escaped = (byte == b'%')
                .then(|| tail.get(..2))
                .flatten()
                .and_then(|hex| std::str::from_utf8(hex).ok())
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            match escaped {
                Some(decoded) => {
                    bytes.push(decoded);
                    rest = &tail[2..];
                }
                None => {
                    bytes.push(byte);
                    rest = tail;
                }
            }
        }
        Cow::Owned(String::from_utf8(bytes).ok()?)
    } else {
        Cow::Borrowed(path)
    };
    (module_url(Path::new(path.as_ref()))? == *url).then_some(path)
}

/// Resolve an import specifier against the URL of the module that names it.
/// A bare specifier is refused: there is no import map.
pub(crate) fn resolve_import(specifier: &str, referrer: &str) -> Result<Url, String> {
    match Url::parse(specifier) {
        Ok(url) => Ok(url),
        Err(url::ParseError::RelativeUrlWithoutBase)
            if !(specifier.starts_with('/')
                || specifier.starts_with("./")
                || specifier.starts_with("../")) =>
        {
            let from = if referrer.is_empty() {
                String::new()
            } else {
                format!(" from \"{referrer}\"")
            };
            Err(format!(
                "Relative import path \"{specifier}\" not prefixed with / or ./ or ../{from}"
            ))
        }
        Err(url::ParseError::RelativeUrlWithoutBase) => {
            let base = Url::parse(referrer)
                .map_err(|error| format!("invalid base URL \"{referrer}\": {error}"))?;
            base.join(specifier)
                .map_err(|error| format!("invalid URL \"{specifier}\": {error}"))
        }
        Err(error) => Err(format!("invalid URL \"{specifier}\": {error}")),
    }
}

/// The module registry of one isolate (an isolate slot).
#[derive(Default)]
pub(crate) struct Loader {
    /// Sources admitted for this load and not compiled yet, by URL.
    admitted: RefCell<HashMap<String, Cow<'static, str>>>,
    /// Compiled modules by URL.
    modules: RefCell<HashMap<Rc<str>, v8::Global<v8::Module>>>,
    /// The URLs behind each V8 identity hash (hashes may collide).
    identities: RefCell<HashMap<NonZeroI32, Vec<Rc<str>>>>,
    /// The host wrapper module: `import.meta.main`.
    main: RefCell<Option<String>>,
}

impl Loader {
    /// Release every module handle and pending source.
    pub(super) fn clear(&self) {
        self.admitted.borrow_mut().clear();
        self.modules.borrow_mut().clear();
        self.identities.borrow_mut().clear();
        self.main.borrow_mut().take();
    }

    /// Admit `module`'s source under its URL. An already compiled URL keeps
    /// its module.
    fn admit(&self, module: &ModuleSource) -> Result<Url, JsError> {
        let url = module_url(module.filename()).ok_or_else(|| {
            JsError::Host(format!(
                "module path {} is not absolute",
                module.filename().display()
            ))
        })?;
        if !self.modules.borrow().contains_key(url.as_str()) {
            self.admitted
                .borrow_mut()
                .insert(url.as_str().to_string(), module.source.clone());
        }
        Ok(url)
    }

    /// The source `url` names: admitted for this load, or embedded.
    fn take_source(&self, url: &Url) -> Option<Cow<'static, str>> {
        if let Some(source) = self.admitted.borrow_mut().remove(url.as_str()) {
            return Some(source);
        }
        crate::shim::embedded_source(&module_path(url)?).map(Cow::Borrowed)
    }

    fn compiled<'s>(
        &self,
        scope: &v8::PinScope<'s, '_>,
        url: &str,
    ) -> Option<v8::Local<'s, v8::Module>> {
        self.modules
            .borrow()
            .get(url)
            .map(|module| v8::Local::new(scope, module))
    }

    fn register(&self, scope: &v8::PinScope, url: &str, module: v8::Local<v8::Module>) {
        let url: Rc<str> = Rc::from(url);
        self.identities
            .borrow_mut()
            .entry(module.get_identity_hash())
            .or_default()
            .push(Rc::clone(&url));
        self.modules
            .borrow_mut()
            .insert(url, v8::Global::new(scope, module));
    }

    /// The URL `module` was registered under.
    fn url_of(&self, module: v8::Local<v8::Module>) -> Option<Rc<str>> {
        let identities = self.identities.borrow();
        let modules = self.modules.borrow();
        identities
            .get(&module.get_identity_hash())?
            .iter()
            .find(|url| is_registered_as(&modules, url, module))
            .cloned()
    }
}

/// Whether `url` names `module` in the compiled-module table.
fn is_registered_as(
    modules: &HashMap<Rc<str>, v8::Global<v8::Module>>,
    url: &Rc<str>,
    module: v8::Local<v8::Module>,
) -> bool {
    modules.get(&**url).is_some_and(|known| *known == module)
}

fn loader(scope: &v8::PinScope) -> Option<Rc<Loader>> {
    scope.get_slot::<Rc<Loader>>().cloned()
}

/// Throw a `TypeError` and answer `None`, the shape V8's module callbacks
/// report a failure in.
fn throw<T>(scope: &v8::PinScope, message: &str) -> Option<T> {
    let message = v8::String::new(scope, message).unwrap_or_else(|| v8::String::empty(scope));
    let error = v8::Exception::type_error(scope, message);
    scope.throw_exception(error);
    None
}

/// The module at `url`, compiled on first use. `None` with a pending
/// exception when the URL names no source or the source does not compile.
fn module_at<'s>(
    scope: &v8::PinScope<'s, '_>,
    loader: &Loader,
    url: &Url,
    referrer: Option<&str>,
) -> Option<v8::Local<'s, v8::Module>> {
    if let Some(module) = loader.compiled(scope, url.as_str()) {
        return Some(module);
    }
    let Some(source) = loader.take_source(url) else {
        return throw(
            scope,
            &match referrer {
                Some(referrer) => {
                    format!("Module not found \"{url}\" imported from \"{referrer}\"")
                }
                None => format!("Module not found \"{url}\""),
            },
        );
    };
    let code = match &source {
        // V8 reads a one-byte external string as Latin-1, which equals UTF-8
        // only for ASCII.
        Cow::Borrowed(text) if text.is_ascii() => {
            v8::String::new_external_onebyte_static(scope, text.as_bytes())
        }
        text => v8::String::new(scope, text),
    };
    let (Some(code), Some(name)) = (code, v8::String::new(scope, url.as_str())) else {
        return throw(
            scope,
            &format!("module \"{url}\" exceeds the V8 string limit"),
        );
    };
    let origin = v8_runtime::script_origin(scope, name.into(), true);
    let mut source = v8::script_compiler::Source::new(code, Some(&origin));
    let module = v8::script_compiler::compile_module(scope, &mut source)?;
    loader.register(scope, url.as_str(), module);
    Some(module)
}

/// V8's request for one import of `referrer` while it links a module graph.
fn resolve_module<'s>(
    context: v8::Local<'s, v8::Context>,
    specifier: v8::Local<'s, v8::String>,
    import_attributes: v8::Local<'s, v8::FixedArray>,
    referrer: v8::Local<'s, v8::Module>,
) -> Option<v8::Local<'s, v8::Module>> {
    // SAFETY: V8 calls this synchronously from `instantiate_module`, on the
    // isolate's thread with the isolate entered, and keeps `context` and the
    // other handles rooted for the whole call. The scope ends with the call.
    v8::callback_scope!(unsafe scope, context);
    let Some(loader) = loader(scope) else {
        return throw(scope, "module loader is not installed");
    };
    let specifier = specifier.to_rust_string_lossy(scope);
    if import_attributes.length() != 0 {
        return throw(
            scope,
            &format!("import attributes are not supported (importing \"{specifier}\")"),
        );
    }
    let Some(referrer) = loader.url_of(referrer) else {
        return throw(
            scope,
            &format!("import \"{specifier}\" from a module the loader did not load"),
        );
    };
    match resolve_import(&specifier, &referrer) {
        Ok(url) => module_at(scope, &loader, &url, Some(&referrer)),
        Err(error) => throw(scope, &error),
    }
}

/// `import()`: answer with a promise now and load in a microtask of its own.
pub(super) fn dynamic_import<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    _host_defined_options: v8::Local<'s, v8::Data>,
    resource_name: v8::Local<'s, v8::Value>,
    specifier: v8::Local<'s, v8::String>,
    import_attributes: v8::Local<'s, v8::FixedArray>,
) -> Option<v8::Local<'s, v8::Promise>> {
    let resolver = v8::PromiseResolver::new(scope)?;
    let started = resolver.get_promise(scope);
    if import_attributes.length() != 0 {
        let message = v8::String::new(scope, "import attributes are not supported")?;
        let error = v8::Exception::type_error(scope, message);
        resolver.reject(scope, error)?;
        return Some(started);
    }
    let job = v8::Array::new_with_elements(scope, &[specifier.into(), resource_name]);
    let run = v8::Function::builder(run_dynamic_import)
        .data(job.into())
        .build(scope)?;
    // The import's promise is the reaction to an already fulfilled one: the
    // load runs as that reaction, and what it throws is the rejection.
    let undefined = v8::undefined(scope).into();
    resolver.resolve(scope, undefined)?;
    started.then(scope, run)
}

/// The microtask of one `import()`: resolve, link and evaluate the module,
/// and answer with a promise of its namespace once the evaluation settles.
fn run_dynamic_import<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    let Ok(job) = v8::Local::<v8::Array>::try_from(args.data()) else {
        return;
    };
    let (Some(specifier), Some(referrer)) = (job.get_index(scope, 0), job.get_index(scope, 1))
    else {
        return;
    };
    // A failure leaves its exception pending: the import's rejection.
    let Some((module, evaluation)) = evaluate_import(scope, specifier, referrer) else {
        return;
    };
    let namespace = v8::Function::builder(import_namespace)
        .data(module.get_module_namespace())
        .build(scope);
    if let Some(imported) = namespace.and_then(|namespace| evaluation.then(scope, namespace)) {
        rv.set(imported.into());
    }
}

/// Link and start the module `specifier` names from `referrer`. `None` with
/// a pending exception on any failure.
fn evaluate_import<'s>(
    scope: &v8::PinScope<'s, '_>,
    specifier: v8::Local<'s, v8::Value>,
    referrer: v8::Local<'s, v8::Value>,
) -> Option<(v8::Local<'s, v8::Module>, v8::Local<'s, v8::Promise>)> {
    let Some(loader) = loader(scope) else {
        return throw(scope, "module loader is not installed");
    };
    let specifier = specifier.to_rust_string_lossy(scope);
    let referrer = if referrer.is_string() {
        referrer.to_rust_string_lossy(scope)
    } else {
        String::new()
    };
    let url = match resolve_import(&specifier, &referrer) {
        Ok(url) => url,
        Err(error) => return throw(scope, &error),
    };
    let module = module_at(scope, &loader, &url, Some(&referrer))?;
    if module.get_status() == v8::ModuleStatus::Uninstantiated {
        module.instantiate_module(scope, resolve_module)?;
    }
    if module.get_status() == v8::ModuleStatus::Errored {
        scope.throw_exception(module.get_exception());
        return None;
    }
    let evaluation = module.evaluate(scope)?;
    match v8::Local::<v8::Promise>::try_from(evaluation) {
        Ok(promise) => Some((module, promise)),
        Err(_) => throw(scope, "module evaluation did not answer with a promise"),
    }
}

/// The namespace of an import whose evaluation fulfilled.
fn import_namespace<'s>(
    _scope: &mut v8::PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    mut rv: v8::ReturnValue,
) {
    rv.set(args.data());
}

/// `import.meta` of a module the loader registered: its `url`, and whether
/// it is the host wrapper (`main`).
pub(super) extern "C" fn initialize_import_meta(
    context: v8::Local<v8::Context>,
    module: v8::Local<v8::Module>,
    meta: v8::Local<v8::Object>,
) {
    // SAFETY: V8 calls this synchronously on the isolate's thread, with the
    // isolate entered, the first time module code reads `import.meta`, and
    // keeps the three handles rooted for the whole call. The scope ends with
    // the call.
    v8::callback_scope!(unsafe scope, context);
    let Some(loader) = loader(scope) else {
        return;
    };
    let Some(url) = loader.url_of(module) else {
        return;
    };
    let main = loader.main.borrow().as_deref() == Some(&*url);
    let (Some(url_key), Some(main_key), Some(url)) = (
        v8::String::new(scope, "url"),
        v8::String::new(scope, "main"),
        v8::String::new(scope, &url),
    ) else {
        return;
    };
    let main = v8::Boolean::new(scope, main);
    let _ = meta.create_data_property(scope, url_key.into(), url.into());
    let _ = meta.create_data_property(scope, main_key.into(), main.into());
}

impl Runtime {
    /// Load the card's modules: evaluate each of `side` in order, then
    /// `main`. Every source is admitted before the first evaluation, so the
    /// modules may import each other in any order.
    pub(crate) fn load_modules(
        &mut self,
        side: &[ModuleSource],
        main: &ModuleSource,
    ) -> Result<(), JsError> {
        let (loader, order) = self.admit_load(side, main)?;
        let heap = self.heap_latch();
        let uncaught = self.uncaught();
        v8_runtime::scope!(scope, self);
        for url in &order {
            v8::scope!(let scope, scope);
            v8::tc_scope!(let tc, scope);
            let evaluation = module_at(tc, &loader, url, None).and_then(|module| {
                if module.get_status() == v8::ModuleStatus::Uninstantiated {
                    module.instantiate_module(tc, resolve_module)?;
                }
                module.evaluate(tc)
            });
            let Some(evaluation) = evaluation else {
                let (terminated, exception) = (tc.has_terminated(), tc.exception());
                return Err(Runtime::failure_in(&heap, tc, terminated, exception));
            };
            tc.perform_microtask_checkpoint();
            if tc.has_terminated() {
                return Err(Runtime::failure_in(&heap, tc, true, None));
            }
            if let Ok(promise) = v8::Local::<v8::Promise>::try_from(evaluation) {
                match promise.state() {
                    v8::PromiseState::Fulfilled => {}
                    v8::PromiseState::Rejected => {
                        // The load reports this rejection itself.
                        promise.mark_as_handled();
                        let reason = promise.result(tc);
                        let _ = v8_runtime::take_uncaught(&uncaught, tc);
                        return Err(JsError::Exception(v8_runtime::render_exception(
                            tc, reason, false,
                        )));
                    }
                    v8::PromiseState::Pending => {
                        return Err(JsError::Host(format!(
                            "Top-level await promise never resolved in \"{url}\""
                        )))
                    }
                }
            }
            if let Some(error) = v8_runtime::take_uncaught(&uncaught, tc) {
                return Err(error);
            }
        }
        Ok(())
    }

    /// Refuses a load on a runtime that reached its heap limit, then admits
    /// every source of the load. Returns the loader and the evaluation order.
    fn admit_load(
        &self,
        side: &[ModuleSource],
        main: &ModuleSource,
    ) -> Result<(Rc<Loader>, Vec<Url>), JsError> {
        self.admit()?;
        let loader = Rc::clone(&self.loader);
        let order = admit_modules(&loader, side, main)?;
        Ok((loader, order))
    }
}

/// Admits every source, then records `main` as the host wrapper. Returns the
/// evaluation order: `side` in list order, then `main`.
fn admit_modules(
    loader: &Loader,
    side: &[ModuleSource],
    main: &ModuleSource,
) -> Result<Vec<Url>, JsError> {
    let mut order = Vec::with_capacity(side.len() + 1);
    for module in side {
        order.push(loader.admit(module)?);
    }
    let main = loader.admit(main)?;
    *loader.main.borrow_mut() = Some(main.as_str().to_string());
    order.push(main);
    Ok(order)
}

//! In-memory ES module loading for one script.
//!
//! Every module lives at a `file:` URL in one synthetic tree
//! (`/rs2b0t/bot/...`); nothing is read from disk. Admitted card modules and
//! lazily-resolved embedded shim modules are served through [`crate::js_engine`].

use super::v8_runtime::{self, JsError, Runtime};
use crate::js_engine::PromiseState;
use std::borrow::Cow;
use std::path::Path;
use url::Url;

/// One module the isolate may load: its path in the synthetic module tree and
/// its JavaScript source.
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

/// Canonical `file:///` URL of an absolute path in the synthetic module tree.
pub(crate) fn module_url(path: &Path) -> Option<Url> {
    let path = path.to_str()?.strip_prefix('/')?;
    let mut url = Url::parse("file:///").ok()?;
    url.path_segments_mut().ok()?.extend(path.split('/'));
    Some(url)
}

/// Inverse of [`module_url`].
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

/// Resolve an import specifier against the referring module's URL.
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

impl Runtime {
    /// Load the card's modules: evaluate each of `side` in order, then `main`.
    /// Every source is admitted before the first evaluation, so modules may
    /// import each other in any order.
    pub(crate) fn load_modules(
        &mut self,
        side: &[ModuleSource],
        main: &ModuleSource,
    ) -> Result<(), JsError> {
        self.admit()?;
        let mut order: Vec<(String, Cow<'static, str>)> = Vec::with_capacity(side.len() + 1);
        for module in side {
            let url = module_url(module.filename()).ok_or_else(|| {
                JsError::Host(format!(
                    "module path {} is not absolute",
                    module.filename().display()
                ))
            })?;
            order.push((url.to_string(), module.source.clone()));
        }
        let main_url = module_url(main.filename()).ok_or_else(|| {
            JsError::Host(format!(
                "module path {} is not absolute",
                main.filename().display()
            ))
        })?;
        let main_url_str = main_url.to_string();
        order.push((main_url_str.clone(), main.source.clone()));

        let heap = self.heap_latch();
        let uncaught = self.uncaught();
        self.with_scope(|scope| {
            for (url, src) in &order {
                scope.admit_module(url.clone(), src.clone());
            }
            scope.set_main_module(main_url_str);

            for (url, src) in &order {
                let promise = match scope.eval_module(url, src.as_ref()) {
                    Ok(p) => p,
                    Err(t) => return Err(Runtime::throw_to_error(&heap, scope, t)),
                };
                scope.withdraw_rejection(&promise);
                if let Err(t) = scope.drain_microtasks() {
                    return Err(Runtime::throw_to_error(&heap, scope, t));
                }
                scope.withdraw_rejection(&promise);
                if heap.exhausted() {
                    return Err(JsError::HeapExhausted);
                }
                match promise.state() {
                    PromiseState::Fulfilled => {}
                    PromiseState::Rejected => {
                        let reason = match promise.result(scope) {
                            Some(Err(r)) => r,
                            Some(Ok(r)) => r,
                            None => scope.undefined(),
                        };
                        let _ = v8_runtime::take_uncaught(&uncaught, scope);
                        return Err(JsError::Exception(v8_runtime::render_exception(
                            scope, &reason, false,
                        )));
                    }
                    PromiseState::Pending => {
                        return Err(JsError::Host(format!(
                            "Top-level await promise never resolved in \"{url}\""
                        )));
                    }
                }
                if let Some(error) = v8_runtime::take_uncaught(&uncaught, scope) {
                    return Err(error);
                }
            }
            Ok(())
        })
    }
}

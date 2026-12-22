//! QuickJS-ng ES module Resolver & Loader with per-context isolation and
//! lazy embedded shim resolution (`crate::shim::embedded_source`).

use crate::runtime::module_loader::{module_path, resolve_import};
use parking_lot::Mutex;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::{Ctx, Exception, Module, Result};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;
use url::Url;

#[derive(Default)]
struct ContextModules {
    admitted: HashMap<String, Cow<'static, str>>,
    main_url: Option<String>,
}

/// Thread-safe per-context ES module registry shared between [`Resolver`] and [`Loader`].
#[derive(Clone, Default)]
pub(crate) struct EsModuleLoader {
    inner: Arc<Mutex<HashMap<usize, ContextModules>>>,
}

impl EsModuleLoader {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn admit(&self, ctx_key: usize, url: String, source: Cow<'static, str>) {
        self.inner
            .lock()
            .entry(ctx_key)
            .or_default()
            .admitted
            .insert(url, source);
    }

    pub(crate) fn set_main(&self, ctx_key: usize, url: String) {
        self.inner.lock().entry(ctx_key).or_default().main_url = Some(url);
    }

    pub(crate) fn is_main(&self, ctx_key: usize, url: &str) -> bool {
        self.inner
            .lock()
            .get(&ctx_key)
            .and_then(|c| c.main_url.as_deref())
            == Some(url)
    }

    pub(crate) fn source_for(&self, ctx_key: usize, url: &str) -> Option<Cow<'static, str>> {
        if let Some(src) = self
            .inner
            .lock()
            .get(&ctx_key)
            .and_then(|c| c.admitted.get(url))
            .cloned()
        {
            return Some(src);
        }
        let parsed = Url::parse(url).ok()?;
        let path = module_path(&parsed)?;
        crate::shim::embedded_source(&path).map(Cow::Borrowed)
    }

    pub(crate) fn clear_context(&self, ctx_key: usize) {
        self.inner.lock().remove(&ctx_key);
    }

    pub(super) fn resolver(&self) -> QjsResolver {
        QjsResolver {
            loader: self.clone(),
        }
    }

    pub(super) fn loader(&self) -> QjsLoader {
        QjsLoader {
            loader: self.clone(),
        }
    }
}

pub(super) struct QjsResolver {
    loader: EsModuleLoader,
}

impl Resolver for QjsResolver {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<String> {
        let resolved =
            resolve_import(name, base).map_err(|msg| Exception::throw_type(ctx, &msg))?;
        let ctx_key = ctx.as_raw().as_ptr() as usize;
        let url_str = resolved.as_str();
        if self.loader.source_for(ctx_key, url_str).is_none() {
            return Err(Exception::throw_type(
                ctx,
                &format!("Module not found \"{url_str}\" imported from \"{base}\""),
            ));
        }
        Ok(url_str.to_owned())
    }
}

pub(super) struct QjsLoader {
    loader: EsModuleLoader,
}

impl Loader for QjsLoader {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js, rquickjs::module::Declared>> {
        let ctx_key = ctx.as_raw().as_ptr() as usize;
        let Some(source) = self.loader.source_for(ctx_key, name) else {
            return Err(Exception::throw_type(
                ctx,
                &format!("Module not found \"{name}\""),
            ));
        };
        let is_main = self.loader.is_main(ctx_key, name);
        let module = Module::declare(ctx.clone(), name, source.as_ref())?;
        if let Ok(meta) = module.meta() {
            let _ = meta.set("url", name);
            let _ = meta.set("main", is_main);
        }
        Ok(module)
    }
}

//! A retained per-source load failure, viewed over the JS or Luau failure
//! the loader kept.

use super::states::LoadStage;

/// A retained per-source load failure.
#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Debug, Clone, Copy)]
pub struct LoadFailureView<'a>(LoadFailureSource<'a>);

#[cfg(any(feature = "js", feature = "luau"))]
#[derive(Debug, Clone, Copy)]
enum LoadFailureSource<'a> {
    #[cfg(feature = "js")]
    Js(&'a script_js::LoadFailure),
    #[cfg(feature = "luau")]
    Luau(&'a super::super::luau::LuauLoadFailure),
}

#[cfg(any(feature = "js", feature = "luau"))]
impl<'a> LoadFailureView<'a> {
    #[cfg(feature = "js")]
    pub(crate) fn new(failure: &'a script_js::LoadFailure) -> Self {
        Self(LoadFailureSource::Js(failure))
    }

    #[cfg(feature = "luau")]
    pub(in crate::scripts) fn new_luau(failure: &'a super::super::luau::LuauLoadFailure) -> Self {
        Self(LoadFailureSource::Luau(failure))
    }

    /// The failure's identity key.
    pub fn identity_key(&self) -> &'a str {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => &failure.identity_key,
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.identity_key(),
        }
    }

    /// The card name.
    pub fn name(&self) -> &'a str {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => &failure.name,
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.name(),
        }
    }

    /// The source file.
    pub fn path(&self) -> &'a std::path::Path {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => &failure.path,
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.path(),
        }
    }

    /// The failing stage.
    pub fn stage(&self) -> LoadStage {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => LoadStage::from_script(failure.stage),
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.stage(),
        }
    }

    /// The diagnostic text.
    pub fn diagnostic(&self) -> &'a str {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => &failure.diagnostic,
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.diagnostic(),
        }
    }

    /// Line and column, when known.
    pub fn position(&self) -> (Option<u32>, Option<u32>) {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => (failure.line, failure.column),
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.position(),
        }
    }

    /// The sibling module that failed, if any.
    pub fn sibling(&self) -> Option<&'a str> {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => failure.sibling.as_deref(),
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(_) => None,
        }
    }

    /// The failure's fingerprint (empty when none was captured).
    pub fn fingerprint(&self) -> &'a str {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => &failure.fingerprint,
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(_) => "",
        }
    }

    /// The one-line `name: stage …` text.
    pub fn named_line(&self) -> String {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => failure.named_line(),
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.named_line(),
        }
    }

    /// The copyable multi-line text.
    pub fn copyable_text(&self) -> String {
        match self.0 {
            #[cfg(feature = "js")]
            LoadFailureSource::Js(failure) => failure.copyable_text(),
            #[cfg(feature = "luau")]
            LoadFailureSource::Luau(failure) => failure.copyable_text(),
        }
    }
}

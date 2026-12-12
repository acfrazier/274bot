//! The Luau card view: a parsed Luau script's manifest as the picker, the
//! assignment vault and Start read it. A card is an imported file (identified
//! by its canonical path) or a shipped built-in (identified by its stable id).

use std::path::Path;

use script::manifest::ScriptManifest;

#[derive(Debug, Clone)]
pub(in crate::scripts) struct LuauCard {
    source: script::ScriptSource,
    /// A file card's canonical path, a built-in card's id.
    pub(super) path: String,
    /// A file card's stem, a built-in card's id.
    pub(super) name: String,
    pub(super) manifest: ScriptManifest,
}

impl LuauCard {
    pub(super) fn file(path: String, name: String, manifest: ScriptManifest) -> Self {
        Self {
            source: script::ScriptSource::File,
            path,
            name,
            manifest,
        }
    }

    pub(super) fn builtin(id: &str, manifest: ScriptManifest) -> Self {
        Self {
            source: script::ScriptSource::Builtin,
            path: id.to_owned(),
            name: id.to_owned(),
            manifest,
        }
    }

    pub(in crate::scripts) fn is_builtin(&self) -> bool {
        self.source == script::ScriptSource::Builtin
    }

    pub(in crate::scripts) fn source(&self) -> script::ScriptSource {
        self.source
    }

    /// The path settings keys are built from: the file, or the id for a
    /// built-in card (whose key ignores it).
    pub(in crate::scripts) fn path(&self) -> &Path {
        Path::new(&self.path)
    }

    /// The file an imported card was read from; a built-in card has none.
    pub(in crate::scripts) fn file_path(&self) -> Option<&Path> {
        (!self.is_builtin()).then(|| self.path())
    }

    pub(in crate::scripts) fn identity(&self) -> &str {
        &self.path
    }

    pub(in crate::scripts) fn name(&self) -> &str {
        &self.name
    }

    pub(in crate::scripts) fn display_name(&self) -> &str {
        self.manifest.name()
    }

    pub(in crate::scripts) fn description(&self) -> &str {
        self.manifest.description()
    }

    pub(in crate::scripts) fn category(&self) -> &str {
        self.manifest.category()
    }

    pub(in crate::scripts) fn tags(&self) -> &[String] {
        self.manifest.tags()
    }

    pub(in crate::scripts) fn manifest(&self) -> &ScriptManifest {
        &self.manifest
    }

    pub(in crate::scripts) fn identity_id(&self) -> String {
        self.path.clone()
    }

    pub(in crate::scripts) fn identity_matches(&self, identity: &str) -> bool {
        self.path == identity
    }

    pub(in crate::scripts) fn identity_key(&self) -> String {
        script::card_identity_key(self.source, self.path(), &self.name)
    }

    pub(in crate::scripts) fn assignment(&self) -> vault::ScriptAssignment {
        if self.is_builtin() {
            return vault::ScriptAssignment {
                source_kind: script::source_kind(self.source).into(),
                identity: self.path.clone(),
                display_name: self.display_name().to_owned(),
                unavailable: None,
            };
        }
        script::card_assignment(self.source, self.path(), self.display_name())
    }
}

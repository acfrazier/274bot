//! The Luau card view: a parsed Luau file's manifest as the picker, the
//! assignment vault and Start read it.

use std::path::Path;

use script::manifest::ScriptManifest;

#[derive(Debug, Clone)]
pub(in crate::scripts) struct LuauCard {
    pub(super) path: String,
    pub(super) name: String,
    pub(super) manifest: ScriptManifest,
}

impl LuauCard {
    pub(in crate::scripts) fn path(&self) -> &Path {
        Path::new(&self.path)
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
        script::card_identity_key(script::ScriptSource::File, self.path(), &self.name)
    }

    pub(in crate::scripts) fn assignment(&self) -> vault::ScriptAssignment {
        script::card_assignment(script::ScriptSource::File, self.path(), self.display_name())
    }
}

use super::*;

/// Catalog refresh diff. `incoming` is the parsed replacement set, read
/// only by the cache-backed apply step.
#[derive(Debug)]
pub struct CatalogDiff {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub failed: Vec<LoadFailure>,

    pub(super) current_fingerprints: HashMap<String, String>,

    pub(super) incoming: HashMap<String, CatalogIncoming>,
}

impl CatalogDiff {
    pub fn is_noop(&self) -> bool {
        self.added.is_empty()
            && self.changed.is_empty()
            && self.removed.is_empty()
            && self.failed.is_empty()
    }

    pub fn current_fingerprint(&self, name: &str) -> Option<&str> {
        self.current_fingerprints.get(name).map(String::as_str)
    }

    pub(super) fn retained_bytes(&self) -> Option<usize> {
        let mut bytes = std::mem::size_of::<Self>();
        self.name_lists_retained_bytes(&mut bytes)?;
        self.failed_retained_bytes(&mut bytes)?;
        self.fingerprint_retained_bytes(&mut bytes)?;
        self.incoming_retained_bytes(&mut bytes)?;
        Some(bytes)
    }

    fn name_lists_retained_bytes(&self, bytes: &mut usize) -> Option<()> {
        for list in [&self.added, &self.changed, &self.removed] {
            add_catalog_bytes(
                bytes,
                list.capacity().checked_mul(std::mem::size_of::<String>())?,
            )
            .ok()?;
        }
        for name in self.added.iter().chain(&self.changed).chain(&self.removed) {
            add_catalog_bytes(bytes, name.capacity()).ok()?;
        }
        Some(())
    }

    fn failed_retained_bytes(&self, bytes: &mut usize) -> Option<()> {
        add_catalog_bytes(
            bytes,
            self.failed
                .capacity()
                .checked_mul(std::mem::size_of::<LoadFailure>())?,
        )
        .ok()?;
        for failure in &self.failed {
            add_catalog_bytes(bytes, load_failure_retained_bytes(failure)?).ok()?;
        }
        Some(())
    }

    fn fingerprint_retained_bytes(&self, bytes: &mut usize) -> Option<()> {
        add_catalog_bytes(
            bytes,
            catalog_map_storage_bytes(
                self.current_fingerprints.capacity(),
                std::mem::size_of::<(String, String)>(),
            )?,
        )
        .ok()?;
        for (name, fingerprint) in &self.current_fingerprints {
            add_catalog_bytes(bytes, name.capacity()).ok()?;
            add_catalog_bytes(bytes, fingerprint.capacity()).ok()?;
        }
        Some(())
    }

    fn incoming_retained_bytes(&self, bytes: &mut usize) -> Option<()> {
        add_catalog_bytes(
            bytes,
            catalog_map_storage_bytes(
                self.incoming.capacity(),
                std::mem::size_of::<(String, CatalogIncoming)>(),
            )?,
        )
        .ok()?;
        for (name, incoming) in &self.incoming {
            add_catalog_bytes(bytes, name.capacity()).ok()?;
            let card_bytes = registry_card_bytes(&incoming.card)?
                .checked_sub(std::mem::size_of::<script::card::RegistryCard>())?;
            add_catalog_bytes(bytes, card_bytes).ok()?;
            add_catalog_bytes(bytes, incoming.path.as_os_str().len()).ok()?;
            if let Some(origin) = &incoming.origin {
                add_catalog_bytes(bytes, origin.capacity()).ok()?;
            }
            if let Some(addition) = &incoming.addition {
                add_catalog_bytes(bytes, addition.sha256.capacity()).ok()?;
                if let Some(unloadable) = &addition.unloadable {
                    add_catalog_bytes(bytes, unloadable.retained_bytes()).ok()?;
                }
            }
        }
        Some(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogApplyReport {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    pub failed: Vec<LoadFailure>,
}

impl CatalogApplyReport {
    pub fn summary(&self) -> String {
        if self.added == 0 && self.changed == 0 && self.removed == 0 && self.failed.is_empty() {
            return script::identity::NOTHING_CHANGED_CATALOG.to_string();
        }
        let mut parts = Vec::new();
        if self.added > 0 {
            parts.push(format!("added {}", self.added));
        }
        if self.changed > 0 {
            parts.push(format!("changed {}", self.changed));
        }
        if self.removed > 0 {
            parts.push(format!("removed {}", self.removed));
        }
        if !self.failed.is_empty() {
            parts.push(format!("failed {}", self.failed.len()));
        }
        parts.join(", ")
    }

    pub fn named_failure_output(&self) -> String {
        format_load_failures(&self.failed)
    }
}

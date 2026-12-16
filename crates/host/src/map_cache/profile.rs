//! Artifact kinds, immutable map inputs and profile bindings.

use crate::map_cache::error::MapCacheError;
use crate::map_cache::{MAX_CATALOGUE_KEY_BYTES, MAX_IMAGE_KEY_BYTES};
use client_adapter::unpack::PreparedRuntimeCache;
use nav_planner::map::cache::CHECKPOINT_SCHEMA;
use nav_planner::map::formats::MAX_IMAGE_BYTES;
use nav_planner::map::identity::{
    CatalogueIdentity, Digest, ImageIdentity, CATALOGUE_SCHEMA, IMAGE_SCHEMA,
};
use std::fmt;
use std::fs::{self};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Catalogue,
    Images,
}
impl ArtifactKind {
    pub(in crate::map_cache) fn directory_name(self) -> &'static str {
        match self {
            Self::Catalogue => "catalogues",
            Self::Images => "images",
        }
    }

    pub(in crate::map_cache) fn cache_format_version(self) -> u32 {
        let manifest_schema = match self {
            Self::Catalogue => CATALOGUE_SCHEMA,
            Self::Images => IMAGE_SCHEMA,
        };
        (u32::from(manifest_schema) << 16) | u32::from(CHECKPOINT_SCHEMA)
    }
}

pub(super) fn cache_root_key(revision: u16, kind: ArtifactKind) -> Digest {
    const DOMAIN: &[u8] = b"274bot.map.cache.root\0";
    let mut bytes = [0; DOMAIN.len() + 2 + 1 + 4];
    let domain_end = DOMAIN.len();
    let revision_end = domain_end + 2;
    let kind_end = revision_end + 1;
    bytes[..domain_end].copy_from_slice(DOMAIN);
    bytes[domain_end..revision_end].copy_from_slice(&revision.to_be_bytes());
    bytes[revision_end] = match kind {
        ArtifactKind::Catalogue => 0,
        ArtifactKind::Images => 1,
    };
    bytes[kind_end..].copy_from_slice(&kind.cache_format_version().to_be_bytes());
    Digest::of(&bytes)
}

/// Immutable map input binding.  A runtime binding clones the owning
/// `Arc<PreparedRuntimeCache>`; no worker stores only `jag_dir` or
/// `snapshot_dir` after a profile can be rebound.  Release packaging binds an
/// offline client snapshot instead ([`Self::offline`]); no profile exists to
/// rebind there, and its caller owns those directories for the whole bake.
#[derive(Clone)]
pub struct PreparedMapInput {
    pub(in crate::map_cache) revision: u16,
    pub(in crate::map_cache) source: MapInputSource,
}

#[derive(Clone)]
pub(in crate::map_cache) enum MapInputSource {
    Prepared(Arc<PreparedRuntimeCache>),
    Offline(Arc<OfflineSnapshot>),
}

pub(in crate::map_cache) struct OfflineSnapshot {
    pub(in crate::map_cache) jag_dir: PathBuf,
    pub(in crate::map_cache) snapshot_dir: PathBuf,
}

impl fmt::Debug for PreparedMapInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedMapInput")
            .field("revision", &self.revision)
            .field(
                "source",
                &match &self.source {
                    MapInputSource::Prepared(_) => "Arc<PreparedRuntimeCache>",
                    MapInputSource::Offline(_) => "offline snapshot",
                },
            )
            .finish()
    }
}

impl PreparedMapInput {
    pub fn from_prepared(
        revision: u16,
        prepared: Arc<PreparedRuntimeCache>,
    ) -> Result<Self, MapCacheError> {
        if prepared.identity.revision != revision {
            return Err(MapCacheError::Message(format!(
                "prepared map revision {} does not match profile revision {revision}",
                prepared.identity.revision
            )));
        }
        Ok(Self {
            revision,
            source: MapInputSource::Prepared(prepared),
        })
    }

    /// Select the decoded snapshot by the existing versionlist directory key.
    /// Map-cache roots are keyed by revision and cache format.
    pub fn offline(
        revision: u16,
        jag_dir: &Path,
        snapshot_root: &Path,
    ) -> Result<Self, MapCacheError> {
        let versionlist = fs::read(jag_dir.join("versionlist"))?;
        let snapshot_dir = snapshot_root.join(client_adapter::unpack::version_hash(&versionlist));
        Ok(Self::with_snapshot(
            revision,
            jag_dir.to_path_buf(),
            snapshot_dir,
        ))
    }

    /// An offline snapshot with its map-cache resource key, or a synthetic fixture.
    pub(crate) fn with_snapshot(revision: u16, jag_dir: PathBuf, snapshot_dir: PathBuf) -> Self {
        Self {
            revision,
            source: MapInputSource::Offline(Arc::new(OfflineSnapshot {
                jag_dir,
                snapshot_dir,
            })),
        }
    }

    pub fn revision(&self) -> u16 {
        self.revision
    }
    pub fn jag_dir(&self) -> &Path {
        match &self.source {
            MapInputSource::Prepared(prepared) => &prepared.jag_dir,
            MapInputSource::Offline(snapshot) => &snapshot.jag_dir,
        }
    }
    pub fn snapshot_dir(&self) -> &Path {
        match &self.source {
            MapInputSource::Prepared(prepared) => &prepared.snapshot_dir,
            MapInputSource::Offline(snapshot) => &snapshot.snapshot_dir,
        }
    }
}

/// Lightweight profile binding.  Constructing this value performs no cache
/// scan, POI derivation, PNG work, texture registration, or worker spawn.
#[derive(Clone)]
pub struct MapProfileDescriptor {
    pub(in crate::map_cache) revision: u16,
    pub(in crate::map_cache) image: ImageIdentity,
    pub(in crate::map_cache) catalogue: CatalogueIdentity,
    pub(in crate::map_cache) input: Option<PreparedMapInput>,
}

impl fmt::Debug for MapProfileDescriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MapProfileDescriptor")
            .field("revision", &self.revision)
            .field("image", &self.image)
            .field("catalogue", &self.catalogue)
            .field("has_input_lease", &self.input.is_some())
            .finish()
    }
}

impl MapProfileDescriptor {
    pub fn new(
        revision: u16,
        image_policy: Digest,
        catalogue_policy: Digest,
    ) -> Result<Self, MapCacheError> {
        let image = ImageIdentity {
            revision,
            policy: image_policy,
        };
        let catalogue = CatalogueIdentity {
            revision,
            policy: catalogue_policy,
        };
        image.key()?;
        catalogue.key()?;
        Ok(Self {
            revision,
            image,
            catalogue,
            input: None,
        })
    }

    pub fn with_input(mut self, input: PreparedMapInput) -> Result<Self, MapCacheError> {
        if input.revision != self.revision {
            return Err(MapCacheError::Message(
                "prepared map input does not match descriptor revision".into(),
            ));
        }
        self.input = Some(input);
        Ok(self)
    }
    pub(in crate::map_cache) fn without_input(mut self) -> Self {
        self.input = None;
        self
    }

    pub fn from_profile(
        profile: &crate::ServerProfile,
        image_policy: Digest,
        catalogue_policy: Digest,
    ) -> Result<Self, MapCacheError> {
        let revision = profile.revision().as_i32() as u16;
        let prepared = profile
            .prepared_cache()
            .ok_or(MapCacheError::NoPreparedCache)?;
        let input = PreparedMapInput::from_prepared(revision, Arc::clone(prepared))?;
        Self::new(revision, image_policy, catalogue_policy)?.with_input(input)
    }

    pub fn revision(&self) -> u16 {
        self.revision
    }
    pub fn image_identity(&self) -> ImageIdentity {
        self.image
    }
    pub fn catalogue_identity(&self) -> CatalogueIdentity {
        self.catalogue
    }
    pub fn input(&self) -> Option<&PreparedMapInput> {
        self.input.as_ref()
    }
}

pub(super) fn max_artifact_bytes(kind: ArtifactKind) -> u64 {
    match kind {
        ArtifactKind::Catalogue => MAX_CATALOGUE_KEY_BYTES,
        ArtifactKind::Images => MAX_IMAGE_KEY_BYTES.min(MAX_IMAGE_BYTES),
    }
}

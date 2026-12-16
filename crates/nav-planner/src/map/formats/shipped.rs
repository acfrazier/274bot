//! Release-package asset descriptions pinning shipped cache directories.

use super::{
    CatalogueManifest, ImageManifest, PayloadReceipt, MAX_IMAGE_BYTES, MAX_IMAGE_TILES,
    MAX_JSON_BYTES, MAX_POIS, MAX_SHIPPED_CATALOGUE_BYTES, MAX_SHIPPED_IMAGES_BYTES,
    SHIPPED_CATALOGUE_SCHEMA, SHIPPED_IMAGES_SCHEMA,
};
use crate::map::identity::{CatalogueIdentity, CatalogueKey, Digest, ImageIdentity, ImageKey};
use crate::map::{json, version, MapError};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

fn decode_shipped<T: DeserializeOwned>(
    bytes: &[u8],
    limit: usize,
    validate: impl FnOnce(&T) -> Result<(), MapError>,
) -> Result<T, MapError> {
    let shipped: T = json(bytes, limit)?;
    validate(&shipped)?;
    Ok(shipped)
}

/// `274bot.mapimages.json`: terrain a release package ships for one image
/// identity. It pins the shipped image directory's `manifest.json` (the
/// published cache format) by receipt; that manifest pins every tile's
/// length and SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShippedImages {
    pub schema: u16,
    pub identity: ImageIdentity,
    pub key: ImageKey,
    pub manifest: PayloadReceipt,
    pub tiles: u32,
    pub tile_bytes: u64,
}
impl ShippedImages {
    /// Describe `manifest`, whose exact encoded bytes are `manifest_bytes`.
    pub fn describe(manifest: &ImageManifest, manifest_bytes: &[u8]) -> Result<Self, MapError> {
        let tiles = manifest.tiles.as_slice();
        let shipped = Self {
            schema: SHIPPED_IMAGES_SCHEMA,
            identity: manifest.identity,
            key: manifest.key,
            manifest: PayloadReceipt {
                bytes: u32::try_from(manifest_bytes.len())
                    .map_err(|_| MapError::Limit("image manifest bytes"))?,
                sha256: Digest::of(manifest_bytes),
            },
            tiles: u32::try_from(tiles.len()).map_err(|_| MapError::Limit("tile count"))?,
            tile_bytes: tiles.iter().map(|tile| u64::from(tile.payload.bytes)).sum(),
        };
        shipped.read_manifest(manifest_bytes)?;
        Ok(shipped)
    }
    /// Decode the release's own asset description, not the current game input.
    pub fn decode(bytes: &[u8]) -> Result<Self, MapError> {
        decode_shipped(bytes, MAX_SHIPPED_IMAGES_BYTES, Self::validate)
    }
    pub fn validate(&self) -> Result<(), MapError> {
        version("shipped images", self.schema, SHIPPED_IMAGES_SCHEMA)?;
        if self.key != self.identity.key()? {
            return Err(MapError::Identity);
        }
        self.manifest.validate(MAX_JSON_BYTES as u32)?;
        if self.tiles == 0 || self.tiles as usize > MAX_IMAGE_TILES {
            return Err(MapError::Limit("shipped tile count"));
        }
        if self.tile_bytes == 0 || self.tile_bytes > MAX_IMAGE_BYTES {
            return Err(MapError::Limit("shipped tile bytes"));
        }
        Ok(())
    }
    /// The image manifest these receipts describe: exactly the pinned bytes,
    /// in canonical encoding, listing exactly the pinned tile totals.
    pub fn read_manifest(&self, bytes: &[u8]) -> Result<ImageManifest, MapError> {
        self.validate()?;
        self.manifest.verify(bytes, MAX_JSON_BYTES as u32)?;
        let manifest = ImageManifest::decode(bytes)?;
        if manifest.identity != self.identity || manifest.key != self.key {
            return Err(MapError::Identity);
        }
        let tiles = manifest.tiles.as_slice();
        if tiles.len() != self.tiles as usize
            || tiles
                .iter()
                .map(|tile| u64::from(tile.payload.bytes))
                .sum::<u64>()
                != self.tile_bytes
        {
            return Err(MapError::Invalid("shipped tile totals"));
        }
        if manifest.encode()? != bytes {
            return Err(MapError::Invalid("noncanonical shipped image manifest"));
        }
        Ok(manifest)
    }
    pub fn encode(&self) -> Result<Vec<u8>, MapError> {
        self.validate()?;
        super::encode_json(self)
    }
}

/// `274bot.mapcatalogue.json`: the map catalogue a release package ships for
/// one catalogue identity. It pins the shipped catalogue directory's
/// `manifest.json` (the published cache format) by receipt; that manifest
/// pins `client-pois.json` by its own payload receipt and record count.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShippedCatalogue {
    pub schema: u16,
    pub identity: CatalogueIdentity,
    pub key: CatalogueKey,
    pub manifest: PayloadReceipt,
    pub records: u32,
    pub payload_bytes: u32,
}
impl ShippedCatalogue {
    /// Describe `manifest`, whose exact encoded bytes are `manifest_bytes`.
    pub fn describe(manifest: &CatalogueManifest, manifest_bytes: &[u8]) -> Result<Self, MapError> {
        let shipped = Self {
            schema: SHIPPED_CATALOGUE_SCHEMA,
            identity: manifest.identity,
            key: manifest.key,
            manifest: PayloadReceipt {
                bytes: u32::try_from(manifest_bytes.len())
                    .map_err(|_| MapError::Limit("catalogue manifest bytes"))?,
                sha256: Digest::of(manifest_bytes),
            },
            records: manifest.record_count,
            payload_bytes: manifest.payload.bytes,
        };
        shipped.read_manifest(manifest_bytes)?;
        Ok(shipped)
    }
    /// Decode the release's own asset description, not the current game input.
    pub fn decode(bytes: &[u8]) -> Result<Self, MapError> {
        decode_shipped(bytes, MAX_SHIPPED_CATALOGUE_BYTES, Self::validate)
    }
    pub fn validate(&self) -> Result<(), MapError> {
        version("shipped catalogue", self.schema, SHIPPED_CATALOGUE_SCHEMA)?;
        if self.key != self.identity.key()? {
            return Err(MapError::Identity);
        }
        self.manifest.validate(MAX_JSON_BYTES as u32)?;
        if self.records as usize > MAX_POIS {
            return Err(MapError::Limit("shipped POI count"));
        }
        if self.payload_bytes == 0 || self.payload_bytes as usize > MAX_JSON_BYTES {
            return Err(MapError::Limit("shipped payload bytes"));
        }
        Ok(())
    }
    /// The catalogue manifest these receipts describe: exactly the pinned
    /// bytes, in canonical encoding, listing exactly the pinned record
    /// count and payload size.
    pub fn read_manifest(&self, bytes: &[u8]) -> Result<CatalogueManifest, MapError> {
        self.validate()?;
        self.manifest.verify(bytes, MAX_JSON_BYTES as u32)?;
        let manifest = CatalogueManifest::decode(bytes)?;
        if manifest.identity != self.identity || manifest.key != self.key {
            return Err(MapError::Identity);
        }
        if manifest.record_count != self.records || manifest.payload.bytes != self.payload_bytes {
            return Err(MapError::Invalid("shipped catalogue totals"));
        }
        if manifest.encode()? != bytes {
            return Err(MapError::Invalid("noncanonical shipped catalogue manifest"));
        }
        Ok(manifest)
    }
    pub fn encode(&self) -> Result<Vec<u8>, MapError> {
        self.validate()?;
        super::encode_json(self)
    }
}

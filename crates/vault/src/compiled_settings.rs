//! Versioned compiled-card settings in the existing per-account settings map.
use super::VaultError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompiledSettingsRecord {
    pub schema_version: u16,
    pub values: Map<String, Value>,
}

impl CompiledSettingsRecord {
    /// An empty pre-envelope native entry is the schema-1 legacy form.
    /// Malformed envelopes are never interpreted as an empty settings bag.
    pub fn view(entry: &Map<String, Value>) -> Result<(u16, &Map<String, Value>), VaultError> {
        if entry.is_empty() {
            return Ok((1, entry));
        }
        if entry.len() != 2 {
            return Err(VaultError::InvalidCompiledSettingsEnvelope);
        }
        let version = entry
            .get("schema_version")
            .and_then(Value::as_u64)
            .and_then(|value| u16::try_from(value).ok())
            .filter(|version| *version != 0)
            .ok_or(VaultError::InvalidCompiledSettingsSchemaVersion)?;
        let values = entry
            .get("values")
            .and_then(Value::as_object)
            .ok_or(VaultError::CompiledSettingsValuesNotObject)?;
        Ok((version, values))
    }

    pub fn into_entry(self) -> Map<String, Value> {
        Map::from_iter([
            ("schema_version".into(), Value::from(self.schema_version)),
            ("values".into(), Value::Object(self.values)),
        ])
    }
}


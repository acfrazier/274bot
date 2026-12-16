use api::local_state::{LocalStateDomain, StoreVersion};

use super::adoption::Staged;
use super::files::ContentDigest;
use super::sql;

impl sql::Staging for Staged {
    type Durable = sql::Durable;
    const DOMAIN: LocalStateDomain = LocalStateDomain::Preferences;
    const HEAD: &'static str = sql::PREFERENCES_HEAD;
    const ACTION: &'static str = "preferences-write";

    fn unchanged(&self) -> bool {
        self.unchanged
    }

    fn digest(&self) -> ContentDigest {
        self.digest
    }

    fn set_version(&mut self, version: StoreVersion) {
        self.version = version;
    }

    fn write(&self, tx: &rusqlite::Connection, version: StoreVersion) -> rusqlite::Result<()> {
        sql::write_preference_rows(tx, &self.bytes, version)
    }

    fn durable(&self, version: StoreVersion, digest: ContentDigest) -> sql::Durable {
        sql::Durable {
            version,
            projection: self.preferences.clone().unwrap_or_default(),
            digest,
            len: self.bytes.len(),
        }
    }
}

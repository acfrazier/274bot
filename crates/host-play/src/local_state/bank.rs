use super::decision::decide;
use super::files::{ContentDigest, Rewrite, StoreKey};
use super::sql::{
    be, closed, decode_u64, refused_by, wait_of, Commit, Db, Loaded, SqlFailure, Staging,
    WaitCause, BANK_ROWS_MAX, MAX_BANK_HINTS,
};
use super::{files, Cached, FileState, Rejection, Shared, Staged, State};
use api::host_log;
use api::hostlog::{Category, Level};
use api::identity::{DurableTimestamp, RequestId};
use api::local_state::{
    DomainLease, ErrorCode, FailureReason, LeaseSnapshot, LocalStateDomain, StoreVersion,
    ValidationReason,
};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::sync::Arc;
use std::time::Instant;

#[cfg(any(test, feature = "test-support"))]
mod evidence;
mod hydration;
mod write;

#[cfg(any(test, feature = "test-support"))]
pub use evidence::StoredBankHint;
pub(super) use hydration::BankWatermark;
pub(crate) use hydration::{BankHintBinding, BankHydration};

/// One bank hint's key: the account and the content scope it was observed
/// under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct BankKey {
    pub(super) profile: String,
    pub(super) account: String,
    pub(super) revision: i32,
    pub(super) content: String,
}

impl BankKey {
    /// The bank key of a store, `None` for any other domain's store.
    pub(super) fn of(key: &StoreKey) -> Option<Self> {
        match key {
            StoreKey::BankHint {
                profile,
                account,
                revision,
                content,
            } => Some(Self {
                profile: profile.clone(),
                account: account.clone(),
                revision: *revision,
                content: content.clone(),
            }),
            _ => None,
        }
    }

    /// What a log line calls the hint.
    fn label(&self) -> String {
        format!(
            "{}/{} revision {} content {}",
            self.profile, self.account, self.revision, self.content
        )
    }
}

/// One stored hint.
#[derive(Debug, Clone)]
pub(super) struct BankDurable {
    /// The version the hint was committed at. For an absent hint (`digest`
    /// is `None`) the version the service itself holds for it.
    pub(super) version: StoreVersion,
    /// When the rows were observed, in Unix seconds.
    pub(super) observed_at: u64,
    pub(super) snapshot: LeaseSnapshot,
    /// The digest of what is stored; `None` while no hint is stored.
    pub(super) digest: Option<ContentDigest>,
    /// How many fields of the imported file this build did not know: the
    /// hint is read-only while this is not zero.
    pub(super) omitted: u32,
}

/// What a bank readback found.
pub(super) enum BankRead {
    /// No hint is stored for this identity.
    Absent,
    Hint(BankDurable),
}

/// The stored form of the rows: 4-byte big-endian id, then count, for each
/// row.
pub(super) fn encode_rows(rows: &[(i32, i32)]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(rows.len() * 8);
    for (id, count) in rows {
        bytes.extend_from_slice(&id.to_be_bytes());
        bytes.extend_from_slice(&count.to_be_bytes());
    }
    bytes
}

fn decode_rows(bytes: &[u8]) -> Option<Vec<(i32, i32)>> {
    if !bytes.len().is_multiple_of(8) || bytes.len() > BANK_ROWS_MAX {
        return None;
    }
    Some(
        bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|row| {
                (
                    i32::from_be_bytes([row[0], row[1], row[2], row[3]]),
                    i32::from_be_bytes([row[4], row[5], row[6], row[7]]),
                )
            })
            .collect(),
    )
}

/// What a hint's digest is taken over: the observation time, then the
/// stored rows. It is the proof of an uncertain COMMIT and the unchanged
/// check of a save.
pub(super) fn stored_bytes(rows: &[(i32, i32)], observed_at: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(8 + rows.len() * 8);
    bytes.extend_from_slice(&observed_at.to_be_bytes());
    bytes.extend_from_slice(&encode_rows(rows));
    bytes
}

fn durable_of(
    version: StoreVersion,
    observed_at: u64,
    stored: &[u8],
    omitted: u32,
) -> Result<BankDurable, SqlFailure> {
    let rows = decode_rows(stored).ok_or_else(|| {
        SqlFailure::refused(
            FailureReason::Checksum,
            "a stored bank hint does not hold whole rows",
        )
    })?;
    let mut hashed = Vec::with_capacity(8 + stored.len());
    hashed.extend_from_slice(&observed_at.to_be_bytes());
    hashed.extend_from_slice(stored);
    let snapshot = LeaseSnapshot::bank_hints(rows).map_err(|error| {
        SqlFailure::refused(
            FailureReason::Checksum,
            format!("a stored bank hint breaks the row rules ({error})"),
        )
    })?;
    Ok(BankDurable {
        version,
        observed_at,
        snapshot,
        digest: Some(files::digest(&hashed)),
        omitted,
    })
}

fn read_error(error: rusqlite::Error) -> SqlFailure {
    wait_of(&error).map_or_else(
        || refused_by(error, "reading a bank hint"),
        SqlFailure::Wait,
    )
}

fn lease_when_exists((lease, exists): (DomainLease, bool)) -> Option<DomainLease> {
    exists.then_some(lease)
}

fn absent_durable(version: StoreVersion) -> BankDurable {
    BankDurable {
        version,
        observed_at: 0,
        snapshot: LeaseSnapshot::bank_hints(Vec::new()).expect("no rows meet the row rules"),
        digest: None,
        omitted: 0,
    }
}

/// The stored hint of `key`, if any.
fn read_bank_row(conn: &Connection, key: &BankKey) -> Result<Option<BankDurable>, SqlFailure> {
    let row = conn
        .query_row(
            "SELECT version, observed_at, rows, omitted FROM bank_hint
             WHERE profile = ?1 AND account = ?2 AND revision = ?3 AND content = ?4",
            params![key.profile, key.account, key.revision, key.content],
            |row| {
                Ok((
                    row.get::<_, Vec<u8>>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Vec<u8>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| refused_by(error, "reading a bank hint"))?;
    let Some((version, observed_at, stored, omitted)) = row else {
        return Ok(None);
    };
    let (Some(version), Ok(observed_at), Ok(omitted)) = (
        decode_u64(&version).map(StoreVersion::from_durable),
        u64::try_from(observed_at),
        u32::try_from(omitted),
    ) else {
        return Err(SqlFailure::refused(
            FailureReason::Checksum,
            "a stored bank hint carries a version or a time that is not a number",
        ));
    };
    durable_of(version, observed_at, &stored, omitted).map(Some)
}

fn bank_count(conn: &Connection) -> Result<u64, SqlFailure> {
    conn.query_row("SELECT count(*) FROM bank_hint", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|count| u64::try_from(count).unwrap_or(0))
    .map_err(|error| refused_by(error, "counting the bank hints"))
}

fn insert_bank_row(
    conn: &Connection,
    key: &BankKey,
    version: StoreVersion,
    observed_at: i64,
    rows: &[(i32, i32)],
    omitted: usize,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO bank_hint
             (profile, account, revision, content, version, observed_at, rows, omitted)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT (profile, account, revision, content) DO UPDATE SET
             version = excluded.version, observed_at = excluded.observed_at,
             rows = excluded.rows, omitted = excluded.omitted",
        params![
            key.profile,
            key.account,
            key.revision,
            key.content,
            be(version.get()),
            observed_at,
            encode_rows(rows),
            i64::try_from(omitted).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(())
}

impl Db {
    pub(super) fn bank_read(&mut self, key: &BankKey) -> Result<BankRead, SqlFailure> {
        self.open_for_domain()?;
        let mut result = self.bank_read_transaction(key);
        self.after_failure(&mut result);
        result
    }

    fn bank_read_transaction(&mut self, key: &BankKey) -> Result<BankRead, SqlFailure> {
        let conn = self.conn.as_mut().ok_or_else(closed)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Deferred)
            .map_err(read_error)?;
        let row = read_bank_row(&tx, key)?;
        tx.commit()
            .map_err(|error| refused_by(error, "ending the bank hint read"))?;
        Ok(row.map_or(BankRead::Absent, BankRead::Hint))
    }

    /// One bank save, through the one commit path the preferences take
    /// ([`Db::commit`]). `known` is what the service holds for the hint.
    pub(super) fn bank_commit<X, B>(
        &mut self,
        request: RequestId,
        clock: Option<StoreVersion>,
        key: &BankKey,
        known: &BankDurable,
        begun: B,
        decide: X,
    ) -> Result<Commit<BankStaged>, SqlFailure>
    where
        X: FnOnce(&BankDurable) -> Result<BankStaged, ErrorCode>,
        B: FnOnce() -> bool,
    {
        self.open_for_domain()?;
        self.commit(
            request,
            clock,
            Some(known),
            begun,
            |conn| load_bank(conn, key, known),
            decide,
        )
    }
}

/// What a bank save's transaction starts from: the head, and the stored
/// hint when it is not the version the caller holds.
fn load_bank(
    conn: &Connection,
    key: &BankKey,
    known: &BankDurable,
) -> Result<Loaded<BankDurable>, SqlFailure> {
    let row = read_bank_row(conn, key)?;
    let head = row
        .as_ref()
        .map_or(StoreVersion::INITIAL, |row| row.version);
    let observed = match row {
        Some(row) if known.digest.is_some() && known.version == row.version => None,
        Some(row) => Some(row),
        None if known.digest.is_none() => None,
        // A hint that was stored and is gone: the service's own version
        // stands, and the save re-creates the hint.
        None => Some(absent_durable(known.version)),
    };
    Ok(Loaded { head, observed })
}

/// One bank save, staged: what [`decide`] made of the edit, and the key it
/// is stored under.
pub(super) struct BankStaged {
    key: BankKey,
    staged: Staged,
}

impl Staging for BankStaged {
    type Durable = BankDurable;
    const DOMAIN: LocalStateDomain = LocalStateDomain::BankHints;
    const HEAD: &'static str = "bank-hints";
    const ACTION: &'static str = "bank-hint-write";

    fn unchanged(&self) -> bool {
        self.staged.unchanged
    }

    fn admit(&self, tx: &Connection) -> Result<(), (ErrorCode, &'static str)> {
        let domain = LocalStateDomain::BankHints;
        let io = (
            ErrorCode::Failed {
                domain,
                reason: FailureReason::Io,
            },
            "the bank hints could not be checked",
        );
        if i64::try_from(self.staged.at.unix_seconds()).is_err() {
            return Err((
                ErrorCode::Validation {
                    domain,
                    reason: ValidationReason::TooLong,
                },
                "the observation time cannot be stored",
            ));
        }
        let present = read_bank_row(tx, &self.key);
        match present {
            Ok(Some(_)) => Ok(()),
            Ok(None) => match bank_count(tx) {
                Ok(count) if count < MAX_BANK_HINTS => Ok(()),
                Ok(_) => Err((
                    ErrorCode::Busy { domain },
                    "the database holds the most bank hints it keeps",
                )),
                Err(_) => Err(io),
            },
            Err(_) => Err(io),
        }
    }

    fn digest(&self) -> ContentDigest {
        files::digest(&self.staged.bytes)
    }

    fn set_version(&mut self, version: StoreVersion) {
        self.staged.version = version;
    }

    fn write(&self, tx: &Connection, version: StoreVersion) -> rusqlite::Result<()> {
        let rows = self
            .staged
            .snapshot
            .as_bank_hints()
            .expect("a bank save stages bank rows");
        let observed_at = i64::try_from(self.staged.at.unix_seconds()).unwrap_or(i64::MAX);
        insert_bank_row(tx, &self.key, version, observed_at, rows, 0)
    }

    fn durable(&self, version: StoreVersion, digest: ContentDigest) -> BankDurable {
        BankDurable {
            version,
            observed_at: self.staged.at.unix_seconds(),
            snapshot: self.staged.snapshot.clone(),
            digest: Some(digest),
            omitted: 0,
        }
    }
}

impl State {
    pub(super) fn check_bank_observation(
        &self,
        key: &StoreKey,
        observation: u64,
    ) -> Result<(), ErrorCode> {
        let Some(watermark) = self
            .bank_watermarks
            .get(key)
            .filter(|mark| mark.observation == observation)
        else {
            return Err(ErrorCode::Failed {
                domain: key.domain(),
                reason: FailureReason::Dirty,
            });
        };
        if observation <= watermark.fence || watermark.expected != watermark.head {
            return Err(watermark.version_conflict());
        }
        Ok(())
    }

    pub(super) fn record_bank_attempt(&mut self, key: &StoreKey, request: RequestId) {
        let watermark = self
            .bank_watermarks
            .get_mut(key)
            .expect("bank observation admitted");
        watermark.attempt = Some((watermark.observation, request));
    }

    /// The first read establishes the baseline for a cold observation.
    /// Later outside changes fence old observations, even across eviction.
    /// Older local observations may commit in FIFO order without fencing
    /// newer observations taken while those writes were still in flight.
    fn observe_bank_head(&mut self, key: &StoreKey, head: Option<StoreVersion>, local: bool) {
        if let Some(watermark) = self.bank_watermarks.get_mut(key) {
            if !watermark.head_read || (local && watermark.observation > watermark.fence) {
                watermark.expected = head;
            } else if !local && watermark.head != head {
                watermark.fence = watermark.observation;
            }
            watermark.head = head;
            watermark.head_read = true;
        }
    }

    /// Take what a bank readback found into the store `key`: a hint at the
    /// version the database holds, or none. A version the store did not hold
    /// is an outside change (another process's commit), counted once.
    pub(super) fn adopt_bank(&mut self, key: &StoreKey, read: BankRead) {
        let Some(store) = self.stores.get(key) else {
            return;
        };
        let known = !matches!(store.file, FileState::Cold);
        match read {
            BankRead::Hint(durable) => self.adopt_hint(key, durable, known),
            BankRead::Absent => self.adopt_absent(key, known),
        }
    }

    fn adopt_hint(&mut self, key: &StoreKey, durable: BankDurable, known: bool) {
        let label = BankKey::of(key)
            .map(|bank| bank.label())
            .unwrap_or_default();
        let unchanged = self.stores.get(key).is_some_and(|store| {
            matches!(&store.file, FileState::Read(cached)
                if cached.digest.is_some() && cached.version == durable.version)
        });
        if unchanged {
            self.touch_cached(key);
            return;
        }
        self.observe_version(durable.version);
        self.observe_bank_head(key, Some(durable.version), false);
        let store = self.stores.get_mut(key).expect("checked above");
        if known {
            store.external += 1;
            host_log!(
                Category::Lifecycle,
                Level::Info,
                "local state: bank-hints changed outside this service, now {} for {label}",
                durable.version
            );
        }
        let rewrite = if durable.omitted > 0 {
            host_log!(
                Category::Lifecycle,
                Level::Warn,
                "local state: bank-hints hint {label} has {} omitted field(s); its rows \
                 were already saved in 0.3.0 with those omissions",
                durable.omitted
            );
            Rewrite::Refused {
                unreadable: 0,
                lossy: durable.omitted as usize,
            }
        } else {
            Rewrite::Lossless
        };
        store.file = FileState::Read(Cached {
            version: durable.version,
            at: DurableTimestamp::from_unix_seconds(durable.observed_at),
            snapshot: durable.snapshot,
            preferences: None,
            refreshed_at: Instant::now(),
            digest: durable.digest,
            durable: true,
            written_len: 0,
            rewrite,
        });
    }

    fn adopt_absent(&mut self, key: &StoreKey, known: bool) {
        let label = BankKey::of(key)
            .map(|bank| bank.label())
            .unwrap_or_default();
        let unchanged = self.stores.get(key).is_some_and(
            |store| matches!(&store.file, FileState::Read(cached) if cached.digest.is_none()),
        );
        if unchanged {
            self.touch_cached(key);
            return;
        }
        self.observe_bank_head(key, None, false);
        let version = self.next_version();
        let store = self.stores.get_mut(key).expect("checked above");
        let Some(version) = version else {
            store.file = FileState::Rejected(Rejection {
                reason: FailureReason::Io,
                detail: "the version space is spent".into(),
            });
            return;
        };
        if known {
            store.external += 1;
            host_log!(
                Category::Lifecycle,
                Level::Info,
                "local state: bank-hints removed outside this service, now {version} \
                 for {label}"
            );
        }
        let absent = absent_durable(version);
        store.file = FileState::Read(Cached {
            version,
            at: DurableTimestamp::now(),
            snapshot: absent.snapshot,
            preferences: None,
            refreshed_at: Instant::now(),
            digest: None,
            durable: true,
            written_len: 0,
            rewrite: Rewrite::Lossless,
        });
    }

    fn touch_cached(&mut self, key: &StoreKey) {
        if let Some(FileState::Read(cached)) = self.stores.get_mut(key).map(|store| &mut store.file)
        {
            cached.refreshed_at = Instant::now();
        }
    }

    /// The database refused the bank hint `key`: no lease and no save until
    /// a later read accepts it. Logged once per distinct cause.
    pub(super) fn reject_bank(&mut self, key: &StoreKey, reason: FailureReason, detail: Arc<str>) {
        let Some(store) = self.stores.get_mut(key) else {
            return;
        };
        if let FileState::Rejected(rejection) = &store.file {
            if rejection.detail == detail {
                return;
            }
        }
        super::emit_local_notice(
            Level::Warn,
            format_args!(
                "local state: bank-hints refused: {detail}; it is neither leased nor written \
                 until it reads cleanly"
            ),
            #[cfg(test)]
            self.hooks.read_refusal.as_ref(),
        );
        if matches!(store.file, FileState::Read(_)) {
            store.external += 1;
        }
        store.file = FileState::Rejected(Rejection { reason, detail });
    }
}

impl Shared {
    /// Refresh the cached hint from SQLite, requeuing if the database is busy.
    pub(super) fn readback_bank(&self, db: &mut Db, key: &StoreKey) -> Option<WaitCause> {
        #[cfg(any(test, feature = "test-support"))]
        {
            let read_stall = self.state.lock().read_stall.clone();
            if let Some(stall) = read_stall {
                stall();
            }
        }
        let bank = BankKey::of(key).expect("a bank readback names a bank hint");
        let read = db.bank_read(&bank);
        let mut state = self.state.lock();
        match read {
            Err(SqlFailure::Wait(cause)) => {
                drop(state);
                return Some(cause);
            }
            Ok(read) => state.adopt_bank(key, read),
            Err(SqlFailure::Refused { reason, detail }) => state.reject_bank(key, reason, detail),
        }
        state.bank_readback_retry = Default::default();
        state.readback_done(key);
        None
    }
}

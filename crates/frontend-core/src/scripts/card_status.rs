use std::borrow::Cow;
use std::collections::HashMap;
#[cfg(any(test, feature = "test-support"))]
use std::sync::Mutex;
use std::sync::{Arc, LazyLock};
#[cfg(any(test, feature = "test-support"))]
use std::thread::ThreadId;

use script_js::{JsCard, JsLibrary, LoadFailure, UnloadReason};

const UNVERIFIED: &str = "unverified on 274bot";
const VERIFIED_LINE: &str = "verified on 274bot";
static VERIFIED: LazyLock<VerifiedCatalog> =
    LazyLock::new(|| VerifiedCatalog::parse(option_env!("BOT_VERIFIED_CATALOG").unwrap_or("")));

#[cfg(any(test, feature = "test-support"))]
static OVERRIDE: LazyLock<Mutex<HashMap<ThreadId, VerifiedCatalog>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The release's verified catalog. A row is `<sha256>\t<picker name>`,
/// optionally followed by `\t<rs2b0t commit>` (7 to 40 lowercase hex
/// digits). A row with a commit keeps its `rs2b0t <first 8 digits>` label;
/// a malformed row verifies nothing. Keyed by source hash, then picker name.
struct VerifiedCatalog(HashMap<String, Vec<VerifiedName>>);

/// A listed picker name and its `rs2b0t <sha>` label, if any.
type VerifiedName = (String, Option<Arc<str>>);

impl VerifiedCatalog {
    fn parse(rows: &str) -> Self {
        let mut catalog: HashMap<String, Vec<VerifiedName>> = HashMap::new();
        for (sha, name, label) in rows.lines().filter_map(Self::row) {
            let names = catalog.entry(sha.to_owned()).or_default();
            names.retain(|(listed, _)| listed != name);
            names.push((name.to_owned(), label));
        }
        Self(catalog)
    }

    fn row(row: &str) -> Option<(&str, &str, Option<Arc<str>>)> {
        let mut fields = row.split('\t');
        let sha = fields.next()?;
        let name = fields.next()?;
        let commit = fields.next();
        if fields.next().is_some()
            || sha.len() != 64
            || !is_lower_hex(sha)
            || name.is_empty()
            || name.contains('\r')
        {
            return None;
        }
        let label = match commit {
            None => None,
            Some(commit) if (7..=40).contains(&commit.len()) && is_lower_hex(commit) => Some(
                Arc::from(format!("rs2b0t {}", &commit[..commit.len().min(8)])),
            ),
            Some(_) => return None,
        };
        Some((sha, name, label))
    }

    /// The proof for this exact picker name and source hash.
    fn proof(&self, name: &str, sha: &str) -> Proof {
        self.0
            .get(sha)
            .and_then(|names| names.iter().find(|(listed, _)| listed == name))
            .map_or(Proof::Unverified, |(_, label)| {
                Proof::Verified(label.clone())
            })
    }
}

fn is_lower_hex(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn lookup(name: &str, sha: &str) -> Proof {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(proof) = OVERRIDE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&std::thread::current().id())
        .map(|catalog| catalog.proof(name, sha))
    {
        return proof;
    }
    VERIFIED.proof(name, sha)
}

/// Test seam: this thread reads `rows` in place of the build's
/// `BOT_VERIFIED_CATALOG` until the guard drops. The guard is `!Send`, so it
/// restores the override of the thread that entered it.
#[cfg(any(test, feature = "test-support"))]
#[must_use = "the override ends when the guard drops"]
pub struct VerifiedCatalogOverride {
    previous: Option<VerifiedCatalog>,
    _not_send: std::marker::PhantomData<std::rc::Rc<()>>,
}

#[cfg(any(test, feature = "test-support"))]
impl VerifiedCatalogOverride {
    pub fn enter(rows: &str) -> Self {
        let catalog = VerifiedCatalog::parse(rows);
        let previous = OVERRIDE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(std::thread::current().id(), catalog);
        Self {
            previous,
            _not_send: std::marker::PhantomData,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for VerifiedCatalogOverride {
    fn drop(&mut self) {
        let mut map = OVERRIDE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let tid = std::thread::current().id();
        match self.previous.take() {
            Some(previous) => {
                map.insert(tid, previous);
            }
            None => {
                map.remove(&tid);
            }
        }
    }
}

/// What the verified catalog says about one card.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Proof {
    /// Not a catalog card: no verification notice.
    NotCatalog,
    Unverified,
    /// Verified, with the `rs2b0t <sha>` label when the row named a commit.
    Verified(Option<Arc<str>>),
}

impl Proof {
    fn of(card: &JsCard) -> Self {
        if card.source != script::ScriptSource::Catalog {
            return Self::NotCatalog;
        }
        lookup(&card.name, &card.sha256)
    }
}

/// The `rs2b0t <sha>` label of a verified catalog card whose row named the
/// commit it was proven at.
pub(super) fn verified_commit(card: &JsCard) -> Option<Arc<str>> {
    match Proof::of(card) {
        Proof::Verified(label) => label,
        Proof::NotCatalog | Proof::Unverified => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Unverified,
    Verified,
    Error,
}

/// The shared status line for a script card. Verification never gates Start.
#[derive(Debug, PartialEq, Eq)]
pub struct CardStatus {
    line: Cow<'static, str>,
    detail: Option<String>,
    blocks_start: bool,
    tone: Tone,
    tooltip: Option<Arc<str>>,
}

impl CardStatus {
    pub(super) fn for_loaded(
        card: &JsCard,
        library: &JsLibrary,
        include_details: bool,
    ) -> Option<Self> {
        let failure = if library.load_failure_count() != 0
            && (include_details || card.unloadable.is_none())
        {
            library.load_failure(&card.identity_key())
        } else {
            None
        };
        Self::of(
            Proof::of(card),
            card.unloadable.as_ref(),
            failure,
            include_details,
        )
    }

    /// A load error takes precedence over the verification notice; only an
    /// unverified card prefixes it.
    fn of(
        proof: Proof,
        unloadable: Option<&UnloadReason>,
        failure: Option<&LoadFailure>,
        include_details: bool,
    ) -> Option<Self> {
        let unverified = proof == Proof::Unverified;
        let detail = failure
            .filter(|_| include_details)
            .map(LoadFailure::named_line);
        if let Some(reason) = unloadable {
            let line = if unverified {
                format!("{UNVERIFIED} — {reason}")
            } else {
                reason.line()
            };
            return Some(Self {
                line: Cow::Owned(line),
                detail,
                blocks_start: true,
                tone: Tone::Error,
                tooltip: None,
            });
        }
        if let Some(failure) = failure {
            let stage = failure.stage.as_str();
            let diagnostic = failure
                .diagnostic
                .lines()
                .next()
                .unwrap_or(&failure.diagnostic);
            let line = if unverified {
                format!("{UNVERIFIED} — failed {stage}: {diagnostic}")
            } else {
                format!("failed {stage}: {diagnostic}")
            };
            return Some(Self {
                line: Cow::Owned(line),
                detail,
                blocks_start: false,
                tone: Tone::Error,
                tooltip: None,
            });
        }
        let (line, tone, tooltip) = match proof {
            Proof::NotCatalog => return None,
            Proof::Unverified => (UNVERIFIED, Tone::Unverified, None),
            Proof::Verified(label) => (VERIFIED_LINE, Tone::Verified, label),
        };
        Some(Self {
            line: Cow::Borrowed(line),
            detail: None,
            blocks_start: false,
            tone,
            tooltip,
        })
    }

    /// User-facing text for the card's status line.
    pub fn line(&self) -> &str {
        &self.line
    }

    /// The retained location and full diagnostic, if requested.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// The script has an unresolved import.
    pub fn blocks_start(&self) -> bool {
        self.blocks_start
    }

    /// The status includes a load failure, not just a verification notice.
    pub fn is_error(&self) -> bool {
        self.tone == Tone::Error
    }

    /// The release verified this exact catalog card and it loaded cleanly.
    pub fn is_verified(&self) -> bool {
        self.tone == Tone::Verified
    }

    /// Hover text for a verified status: `rs2b0t <sha>`, the rs2b0t commit
    /// the release proved the card at, when its row named one.
    pub fn tooltip(&self) -> Option<&str> {
        self.tooltip.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use script_js::{LoadFailure, LoadStage, UnloadReason};

    use super::{lookup, CardStatus, Proof, VerifiedCatalogOverride, UNVERIFIED};

    const SHA: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const OTHER_SHA: &str = "f123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const COMMIT: &str = "ae56ccc95ba5681b12f1f66ec2adea14427fe497";

    fn verified(label: Option<&str>) -> Proof {
        Proof::Verified(label.map(Into::into))
    }

    fn import_failure() -> LoadFailure {
        LoadFailure {
            identity_key: "Woodcutter".into(),
            name: "Woodcutter".into(),
            path: PathBuf::from("src/bot/scripts/Woodcutter/Woodcutter.ts"),
            stage: LoadStage::ImportResolution,
            diagnostic: "../../event/webwalk/Missing.js\nsecond line".into(),
            line: None,
            column: None,
            sibling: None,
            fingerprint: String::new(),
            api_family: None,
        }
    }

    #[test]
    fn proof_is_for_the_exact_picker_name_and_source() {
        let list = VerifiedCatalogOverride::enter(&format!(
            "{SHA}\tDuel Arena Combat Trainer\ninvalid\tWoodcutter\n"
        ));
        assert_eq!(lookup("Duel Arena Combat Trainer", SHA), verified(None));
        assert_eq!(
            lookup("Duel Arena Combat Trainer", OTHER_SHA),
            Proof::Unverified
        );
        assert_eq!(lookup("Other Card", SHA), Proof::Unverified);
        assert_eq!(lookup("Woodcutter", "invalid"), Proof::Unverified);
        drop(list);
        let _empty = VerifiedCatalogOverride::enter("");
        assert_eq!(lookup("Duel Arena Combat Trainer", SHA), Proof::Unverified);
    }

    #[test]
    fn three_column_rows_keep_the_short_rs2b0t_commit() {
        let _list = VerifiedCatalogOverride::enter(&format!(
            "{SHA}\tFull\t{COMMIT}\n{OTHER_SHA}\tShort\tae56ccc\n{SHA}\tTwo\n"
        ));
        assert_eq!(lookup("Full", SHA), verified(Some("rs2b0t ae56ccc9")));
        assert_eq!(lookup("Short", OTHER_SHA), verified(Some("rs2b0t ae56ccc")));
        assert_eq!(lookup("Two", SHA), verified(None));
        assert_eq!(lookup("Full", OTHER_SHA), Proof::Unverified);
    }

    #[test]
    fn malformed_rows_verify_nothing() {
        let rows = [
            format!("{SHA}\tEmpty\t"),
            format!("{SHA}\tTooShort\tae56cc"),
            format!("{SHA}\tTooLong\t{COMMIT}a"),
            format!("{SHA}\tUpper\tAE56CCC9"),
            format!("{SHA}\tNotHex\tae56cczz"),
            format!("{SHA}\tFour\t{COMMIT}\textra"),
            format!("{}\tUpperSha", SHA.to_uppercase()),
            format!("{SHA}\t"),
            format!("{SHA}\tCarriage\rReturn"),
        ];
        let _list = VerifiedCatalogOverride::enter(&rows.join("\n"));
        for name in [
            "Empty",
            "TooShort",
            "TooLong",
            "Upper",
            "NotHex",
            "Four",
            "UpperSha",
            "",
            "Carriage\rReturn",
        ] {
            assert_eq!(lookup(name, SHA), Proof::Unverified, "{name:?}");
        }
        assert_eq!(lookup("UpperSha", &SHA.to_uppercase()), Proof::Unverified);
    }

    #[test]
    fn verified_card_is_green_with_its_commit_label() {
        let status = CardStatus::of(verified(Some("rs2b0t ae56ccc9")), None, None, true)
            .expect("a verified card shows its status");
        assert_eq!(status.line(), "verified on 274bot");
        assert!(status.is_verified());
        assert!(!status.is_error());
        assert!(!status.blocks_start());
        assert_eq!(status.tooltip(), Some("rs2b0t ae56ccc9"));
        assert_eq!(status.detail(), None);

        let status = CardStatus::of(verified(None), None, None, false).unwrap();
        assert!(status.is_verified());
        assert_eq!(status.tooltip(), None);
        assert_eq!(CardStatus::of(Proof::NotCatalog, None, None, false), None);
    }

    #[test]
    fn a_load_error_outranks_verification_without_the_unverified_prefix() {
        let reason = UnloadReason::UnsupportedImport("../../event/webwalk/Missing.js".into());
        let status = CardStatus::of(
            verified(Some("rs2b0t ae56ccc9")),
            Some(&reason),
            None,
            false,
        )
        .unwrap();
        assert!(status.is_error() && status.blocks_start() && !status.is_verified());
        assert_eq!(status.line(), reason.line());
        assert_eq!(status.tooltip(), None);

        let failure = import_failure();
        let status = CardStatus::of(
            verified(Some("rs2b0t ae56ccc9")),
            None,
            Some(&failure),
            true,
        )
        .unwrap();
        assert!(status.is_error() && !status.blocks_start() && !status.is_verified());
        assert_eq!(
            status.line(),
            "failed import: ../../event/webwalk/Missing.js"
        );
        assert_eq!(status.detail(), Some(failure.named_line().as_str()));
        assert_eq!(status.tooltip(), None);

        let status = CardStatus::of(Proof::Unverified, None, Some(&failure), false).unwrap();
        assert_eq!(
            status.line(),
            format!("{UNVERIFIED} — failed import: ../../event/webwalk/Missing.js")
        );
        assert_eq!(status.detail(), None);
    }

    #[test]
    fn a_changed_source_hash_falls_back_to_unverified() {
        let _list = VerifiedCatalogOverride::enter(&format!("{SHA}\tWoodcutter\t{COMMIT}\n"));
        let status = CardStatus::of(lookup("Woodcutter", OTHER_SHA), None, None, false).unwrap();
        assert_eq!(status.line(), UNVERIFIED);
        assert!(!status.is_verified() && !status.is_error());
        assert_eq!(status.tooltip(), None);
    }
}

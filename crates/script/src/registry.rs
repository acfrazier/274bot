//! Single descriptor authority for compiled Browse, preparation and Start.
use crate::native::CompiledCard;
use std::borrow::Cow;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
#[path = "walkto/mod.rs"]
mod walkto;

/// A picker id: the exact string the picker shows and Start keys on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompiledId(pub &'static str);

/// Why an additional compiled-card slice was not installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CardInstallError {
    #[error("duplicate compiled card id: {}", .0.0)]
    DuplicateId(CompiledId),
}

static CARDS: &[CompiledCard] = &[
    crate::gatherer::CARD,
    crate::grinch::CARD,
    crate::quester::CARD,
];

const INTERNAL_CARDS: &[CompiledCard] = &[walkto::CARD];

struct Registry {
    installed: Vec<&'static [CompiledCard]>,
    merged: &'static [CompiledCard],
    tail: Option<&'static Publication>,
}

// The static root owns every published table through this append-only chain.
// Old slice references remain valid without leaking or using raw pointers.
struct Publication {
    cards: Cow<'static, [CompiledCard]>,
    next: OnceLock<Box<Publication>>,
}

struct CardRegistry {
    registry: Mutex<Registry>,
    merged: RwLock<&'static [CompiledCard]>,
    // Nonempty append-only installs make the card count a unique generation.
    generation: AtomicU64,
    root: Publication,
}

impl CardRegistry {
    const fn new() -> Self {
        Self {
            registry: Mutex::new(Registry {
                installed: Vec::new(),
                merged: CARDS,
                tail: None,
            }),
            merged: RwLock::new(CARDS),
            generation: AtomicU64::new(CARDS.len() as u64),
            root: Publication {
                cards: Cow::Borrowed(CARDS),
                next: OnceLock::new(),
            },
        }
    }

    fn install(&'static self, cards: &'static [CompiledCard]) -> Result<(), CardInstallError> {
        if cards.is_empty() {
            return Ok(());
        }
        let mut registry = self.registry.lock().expect("compiled card registry lock");
        if registry
            .installed
            .iter()
            .any(|installed| std::ptr::eq(*installed, cards))
        {
            return Ok(());
        }
        check_unique_ids(&registry, cards)?;
        self.publish(&mut registry, cards);
        Ok(())
    }

    fn publish(&'static self, registry: &mut Registry, cards: &'static [CompiledCard]) {
        let merged = merged_with(registry.merged, cards);
        let generation = merged.len() as u64;
        let previous = registry.tail.unwrap_or(&self.root);
        assert!(
            previous
                .next
                .set(Box::new(Publication {
                    cards: Cow::Owned(merged),
                    next: OnceLock::new(),
                }))
                .is_ok(),
            "compiled card publication tail is empty"
        );
        let publication: &'static Publication = previous
            .next
            .get()
            .expect("compiled card publication was installed");
        let merged = publication.cards.as_ref();
        registry.tail = Some(publication);
        registry.installed.push(cards);
        registry.merged = merged;
        *self.merged.write().expect("compiled card publication lock") = merged;
        self.generation.store(generation, Ordering::Release);
    }

    fn cards(&self) -> &'static [CompiledCard] {
        *self.merged.read().expect("compiled card publication lock")
    }

    fn frame_cards(&self, snapshot: &mut CardRegistrySnapshot) -> &'static [CompiledCard] {
        let generation = self.generation.load(Ordering::Acquire);
        if snapshot.cards.len() as u64 != generation {
            snapshot.cards = self.cards();
        }
        snapshot.cards
    }
}

/// Reject the slice when one of its IDs already exists in the registry, the
/// internal cards, or an earlier entry of the same slice.
fn check_unique_ids(
    registry: &Registry,
    cards: &'static [CompiledCard],
) -> Result<(), CardInstallError> {
    for (index, card) in cards.iter().enumerate() {
        if registry
            .merged
            .iter()
            .chain(INTERNAL_CARDS.iter())
            .chain(cards[..index].iter())
            .any(|existing| existing.id == card.id)
        {
            return Err(CardInstallError::DuplicateId(card.id));
        }
    }
    Ok(())
}

fn merged_with(
    current: &'static [CompiledCard],
    cards: &'static [CompiledCard],
) -> Vec<CompiledCard> {
    let mut merged = Vec::with_capacity(current.len() + cards.len());
    merged.extend_from_slice(current);
    merged.extend_from_slice(cards);
    merged
}

static REGISTRY: CardRegistry = CardRegistry::new();

/// A slot's immutable card view. Unchanged frames need one atomic load.
///
/// Each nonempty publication appends cards, so its total length is its
/// generation. The slice carries that value without a separate slot field.
pub(crate) struct CardRegistrySnapshot {
    cards: &'static [CompiledCard],
}

impl Default for CardRegistrySnapshot {
    fn default() -> Self {
        Self { cards: CARDS }
    }
}

/// Install one canonical static slice before its cards are needed.
///
/// Reinstalling the same slice does not publish or allocate. A duplicate ID
/// rejects the complete slice. Successful publications remain valid forever.
/// Empty slices have no effect.
pub fn install_cards(cards: &'static [CompiledCard]) -> Result<(), CardInstallError> {
    REGISTRY.install(cards)
}

pub(crate) fn frame_cards(snapshot: &mut CardRegistrySnapshot) -> &'static [CompiledCard] {
    REGISTRY.frame_cards(snapshot)
}

/// Static metadata exists independently of any account or active run.
pub fn compiled_cards() -> &'static [CompiledCard] {
    REGISTRY.cards()
}

pub fn compiled_card(id: CompiledId) -> Option<&'static CompiledCard> {
    card_with_id(REGISTRY.cards(), id).or_else(|| card_with_id(INTERNAL_CARDS, id))
}

/// The card in `cards` whose id is `id`.
fn card_with_id(cards: &'static [CompiledCard], id: CompiledId) -> Option<&'static CompiledCard> {
    cards.iter().find(|card| card.id == id)
}

pub fn compiled_id(name: &str) -> Option<CompiledId> {
    compiled_cards()
        .iter()
        .find(|card| card.id.0 == name)
        .map(|card| card.id)
}

/// Resolve the selected public world from `location.host` and the
/// count/first value returned by `URLSearchParams.getAll("world")`.
///
/// An explicit query parameter takes precedence over the host. Duplicates
/// and values outside 1–3 are rejected exactly as the web compatibility
/// module does. Upstream matches `new URL("https://" + host).hostname`, so a
/// port on the host is ignored.
pub fn resolve_world_number(
    host: &str,
    value_count: usize,
    value: Option<&str>,
) -> Result<i32, &'static str> {
    match value_count {
        0 => {}
        1 => {
            return match value {
                Some("1") => Ok(1),
                Some("2") => Ok(2),
                Some("3") => Ok(3),
                _ => Err("world must be 1, 2 or 3"),
            };
        }
        _ => return Err("world must be 1, 2 or 3"),
    }

    let hostname = host.split_once(':').map_or(host, |(hostname, _)| hostname);
    Ok(if hostname.eq_ignore_ascii_case("w1.rs2b2t.com") {
        1
    } else if hostname.eq_ignore_ascii_case("w2.rs2b2t.com") {
        2
    } else if hostname.eq_ignore_ascii_case("w3.rs2b2t.com") {
        3
    } else {
        1
    })
}

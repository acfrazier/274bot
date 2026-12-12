use std::collections::HashMap;

#[cfg(feature = "js")]
use super::card_status::CardStatus;
#[cfg(feature = "luau")]
use super::luau;
#[cfg(feature = "js")]
use super::vocab::LoadedCard;
use super::vocab::{CardRuntime, CardSource, CompiledCardId, SchemaRef, ScriptChoice};
use super::Scripts;

/// One shared Browse card: a compiled registry card or a loaded JS/Luau card.
/// Loaded cards remain borrowed from the library, so a Browse render does not
/// clone source bytes or the whole card.
#[derive(Clone, Copy)]
pub struct BrowseCard<'a>(pub(super) BrowseCardKind<'a>);

#[derive(Clone, Copy)]
pub(super) enum BrowseCardKind<'a> {
    Compiled(&'a script::native::CompiledCard),
    #[cfg(feature = "js")]
    Loaded(&'a script_js::JsCard, &'a script_js::JsLibrary),
    #[cfg(feature = "luau")]
    Luau(&'a luau::LuauCard),
}

impl std::fmt::Debug for BrowseCard<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowseCard")
            .field("name", &self.name())
            .field("source", &self.source())
            .finish()
    }
}

impl<'a> BrowseCard<'a> {
    pub fn name(self) -> &'a str {
        match self.0 {
            BrowseCardKind::Compiled(card) => card.name,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => card.name.as_str(),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => card.name(),
        }
    }

    pub fn description(self) -> &'a str {
        match self.0 {
            BrowseCardKind::Compiled(card) => card.description,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => card.description.as_str(),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => card.description(),
        }
    }

    pub fn category(self) -> &'a str {
        match self.0 {
            BrowseCardKind::Compiled(card) => card.category,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => card.category.as_str(),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => card.category(),
        }
    }

    pub fn tags(self) -> Option<&'a [String]> {
        match self.0 {
            BrowseCardKind::Compiled(_) => None,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => Some(&card.tags),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => Some(card.tags()),
        }
    }

    /// How the card runs.
    pub fn kind(self) -> CardRuntime {
        match self.0 {
            BrowseCardKind::Compiled(_) => CardRuntime::Compiled,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => CardRuntime::from_script(card.kind),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(_) => CardRuntime::Luau,
        }
    }

    /// Where the card came from.
    pub fn source(self) -> CardSource {
        match self.0 {
            BrowseCardKind::Compiled(_) => CardSource::Builtin,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => CardSource::from_script(card.source),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => CardSource::from_script(card.source()),
        }
    }

    #[cfg(feature = "js")]
    /// Verification and load diagnostics share the same status line.
    pub fn status(self) -> Option<CardStatus> {
        self.status_with_details(false)
    }

    #[cfg(feature = "js")]
    /// Include the full diagnostic when the card is selected.
    pub fn status_with_details(self, include_details: bool) -> Option<CardStatus> {
        match self.0 {
            BrowseCardKind::Compiled(_) => None,
            BrowseCardKind::Loaded(card, library) => {
                CardStatus::for_loaded(card, library, include_details)
            }
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(_) => None,
        }
    }

    #[cfg(feature = "js")]
    /// The loaded JS card, if this is one.
    pub fn loaded(self) -> Option<LoadedCard<'a>> {
        match self.0 {
            BrowseCardKind::Compiled(_) => None,
            BrowseCardKind::Loaded(card, _) => Some(LoadedCard::new(card)),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(_) => None,
        }
    }

    /// The card's settings schema. Manifest cards keep their declarations
    /// private to the frontend-core crate.
    pub fn schema(self) -> SchemaRef<'a> {
        match self.0 {
            BrowseCardKind::Compiled(card) => SchemaRef::new((card.schema)()),
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => SchemaRef::new(&card.settings_schema),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => SchemaRef::new(card.manifest().settings_schema()),
        }
    }

    /// Whether this card's settings came from a manifest.
    pub(super) fn has_manifest(self) -> bool {
        match self.0 {
            BrowseCardKind::Compiled(_) => false,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(..) => false,
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(_) => true,
        }
    }
    #[cfg(feature = "luau")]
    pub(super) fn luau_manifest(self) -> Option<&'a script::manifest::ScriptManifest> {
        match self.0 {
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => Some(card.manifest()),
            _ => None,
        }
    }

    /// The file a settings key is built from: a loaded card's file, or a
    /// built-in Luau card's id. Never shown; see [`Self::path`].
    #[cfg(any(feature = "js", feature = "luau"))]
    pub(crate) fn settings_path(self) -> Option<&'a std::path::Path> {
        match self.0 {
            BrowseCardKind::Compiled(_) => None,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => Some(card.path.as_path()),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => Some(card.path()),
        }
    }

    /// The compiled card's id, if this is one.
    pub fn compiled_id(self) -> Option<CompiledCardId> {
        match self.0 {
            BrowseCardKind::Compiled(card) => Some(CompiledCardId::from_script(card.id)),
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(..) => None,
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(_) => None,
        }
    }

    /// The card as a picker choice.
    pub fn selection(self) -> ScriptChoice {
        ScriptChoice::from_script(match self.0 {
            BrowseCardKind::Compiled(card) => script::ScriptSel::Compiled(card.id),
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => {
                script::ScriptSel::Loaded(card.source, card.identity_id())
            }
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => {
                script::ScriptSel::Loaded(card.source(), card.identity_id())
            }
        })
    }
}

impl Scripts {
    /// The exact Browse card selected by a picker choice.
    pub fn browse_card(&self, selection: &ScriptChoice) -> Option<BrowseCard<'_>> {
        self.browse_cards()
            .find(|card| card.selection().as_script() == selection.as_script())
    }

    /// The shared Browse card sequence: compiled registry cards first, then
    /// loaded JS/catalog cards, then shipped and imported Luau cards.
    pub fn browse_cards(&self) -> impl Iterator<Item = BrowseCard<'_>> {
        let cards = script::compiled_cards()
            .iter()
            .map(|card| BrowseCard(BrowseCardKind::Compiled(card)));
        #[cfg(feature = "js")]
        let cards = cards.chain(
            self.js
                .cards()
                .iter()
                .map(|card| BrowseCard(BrowseCardKind::Loaded(card, &self.js))),
        );
        #[cfg(feature = "luau")]
        let cards = cards.chain(
            self.luau
                .visible_cards()
                .map(|card| BrowseCard(BrowseCardKind::Luau(card))),
        );
        cards
    }

    /// [`Self::browse_cards`], each with whether its display name is shared, so the
    /// pickers show the path or provenance row that tells such cards apart. Allocates
    /// only when a loaded card exists.
    pub fn browse_cards_marked(&self) -> impl Iterator<Item = (BrowseCard<'_>, bool)> {
        #[cfg(any(feature = "js", feature = "luau"))]
        let any_loaded = {
            let mut any_loaded = false;
            #[cfg(feature = "js")]
            {
                any_loaded |= !self.js.cards().is_empty();
            }
            #[cfg(feature = "luau")]
            {
                any_loaded |= !self.luau.imported_cards().is_empty();
            }
            any_loaded
        };
        #[cfg(not(any(feature = "js", feature = "luau")))]
        let any_loaded = false;
        let counts = any_loaded.then(|| {
            let mut counts: HashMap<&str, usize> =
                HashMap::with_capacity(self.browse_cards().count());
            for card in self.browse_cards() {
                *counts.entry(card.display_name()).or_default() += 1;
            }
            counts
        });
        self.browse_cards().map(move |card| {
            let shared = display_name_shared(counts.as_ref(), card.display_name());
            (card, shared)
        })
    }

    /// The Browse cards matching `query`: every whitespace-separated term
    /// must appear in the card's name, description, category or tags. An
    /// empty query lists every card.
    pub fn browse_cards_matching<'s>(
        &'s self,
        query: &'s str,
    ) -> impl Iterator<Item = BrowseCard<'s>> + 's {
        self.browse_cards()
            .filter(move |card| card.matches_filter(query))
    }
}

fn display_name_shared(counts: Option<&HashMap<&str, usize>>, name: &str) -> bool {
    let Some(counts) = counts else {
        return false;
    };
    counts.get(name).is_some_and(|n| *n > 1)
}

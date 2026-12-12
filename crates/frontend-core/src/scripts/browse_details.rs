use std::path::Path;

use super::browse::{BrowseCard, BrowseCardKind};
use super::card_details;
use super::card_details::CardDetails;
#[cfg(feature = "js")]
use super::card_status;
use super::vocab::CardSource;
#[cfg(feature = "js")]
use super::vocab::LoadedCard;

impl<'a> BrowseCard<'a> {
    /// The card's identity token, the one [`Self::selection`] carries: a
    /// compiled card's id, a File card's canonical path, a Catalog card's
    /// name. Two cards with one display name differ here.
    pub fn identity_id(self) -> String {
        match self.0 {
            BrowseCardKind::Compiled(card) => card.id.0.to_owned(),
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => card.identity_id(),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => card.identity_id(),
        }
    }

    /// A Luau card's identity token, borrowed: its file path or built-in id.
    /// Other cards have none to lend.
    #[cfg(feature = "luau")]
    pub fn luau_identity(self) -> Option<&'a str> {
        match self.0 {
            BrowseCardKind::Luau(card) => Some(card.identity()),
            _ => None,
        }
    }

    /// The name a picker shows: a manifest card's manifest name, else the
    /// registry [`Self::name`]. Presentation only; never a lookup key.
    pub fn display_name(self) -> &'a str {
        match self.0 {
            BrowseCardKind::Compiled(card) => card.name,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => LoadedCard::new(card).display_name(),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => card.display_name(),
        }
    }

    /// The source file of a File or Catalog card; a built-in card has none.
    pub fn path(self) -> Option<&'a Path> {
        match self.0 {
            BrowseCardKind::Compiled(_) => None,
            #[cfg(feature = "js")]
            BrowseCardKind::Loaded(card, _) => Some(card.path.as_path()),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(card) => card.file_path(),
        }
    }

    /// The one-line provenance of the card: its source and, for a File or
    /// Catalog card, its path.
    pub fn provenance(self) -> String {
        let source = match self.source() {
            CardSource::Catalog => "Catalog",
            CardSource::File => "File",
            CardSource::Builtin => "Built in",
        };
        match self.path() {
            Some(path) => format!("{source}: {}", path.display()),
            None => source.to_owned(),
        }
    }

    /// The shared selected-card details (source, path, version, author, API
    /// family, declared capabilities, verified rs2b0t commit).
    pub fn details(self) -> CardDetails {
        CardDetails::of(self)
    }

    #[cfg(feature = "js")]
    /// `rs2b0t <sha>`: the rs2b0t commit a verified catalog card was proven
    /// at, when the release's verified catalog named one.
    pub(super) fn verified_commit(self) -> Option<std::sync::Arc<str>> {
        match self.0 {
            BrowseCardKind::Compiled(_) => None,
            BrowseCardKind::Loaded(card, _) => card_status::verified_commit(card),
            #[cfg(feature = "luau")]
            BrowseCardKind::Luau(_) => None,
        }
    }

    /// Whether the card matches the Browse filter `query`: every
    /// whitespace-separated term appears, case-insensitively, in the name,
    /// the displayed name, the description, the category or a tag.
    pub fn matches_filter(self, query: &str) -> bool {
        let tags = self.tags().unwrap_or_default();
        card_details::matches_all_terms(
            query,
            [
                self.name(),
                self.display_name(),
                self.description(),
                self.category(),
            ]
            .into_iter()
            .chain(tags.iter().map(String::as_str)),
        )
    }
}

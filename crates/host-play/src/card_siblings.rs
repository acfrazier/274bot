/// The same-folder sibling modules a card's isolate resolves at Start.
pub fn card_siblings(
    library: &script_js::JsLibrary,
    card: &script_js::JsCard,
) -> Result<Vec<(String, String)>, String> {
    script_js::resolve_sibling_modules(
        &card.path,
        &card.origin,
        library.cache(),
        script_js::CacheMeta {
            kind: card.kind,
            source: card.source,
            shape: None,
        },
    )
}

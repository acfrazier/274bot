//! Live client query helpers bridging `client` state onto `api` query views.

use api::snapshot::MenuEntryQuery;

use crate::client_handle::Client;

/// Whether the client's current minimenu contains an entry matching `query`.
pub fn menu_has_entry(client: &Client, query: Option<MenuEntryQuery>) -> bool {
    let Some(query) = query else {
        return false;
    };
    crate::snapshot::menu_entries(client).any(|entry| query.matches(entry))
}

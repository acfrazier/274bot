//! File-Load SETTINGS: static `export const SETTINGS = { … }` parse.
//! No V8. Identifier-valued fields that the scanner cannot inline stay
//! empty rather than aborting the walk; an unresolvable object spread inside
//! a setting definition fails closed.

use super::{
    find_matching_bracket, lookup_source, parse_string_array, quoted_after, scan_quoted,
    ItemOptionCandidate, ItemOptionSpec, SettingDef,
};

#[path = "settings/alchemy.rs"]
mod alchemy;
#[path = "settings/consts.rs"]
mod consts;
#[path = "settings/export.rs"]
mod export;
#[path = "settings/object.rs"]
mod object;
#[path = "settings/records.rs"]
mod records;
#[path = "settings/shop_db.rs"]
mod shop_db;
#[path = "settings/values.rs"]
mod values;

pub(super) use export::parse_settings_export;
pub use export::{settings_schema_from_source, try_settings_schema_from_source};

pub use shop_db::insert_shop_db_from_root;

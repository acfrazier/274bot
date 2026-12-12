//! Typed loadout food resolution shared by JS runtime wrappers.

use api::game_data::SelectedGameData;

/// First fixed-heal food named by alias or display name, or `None` when no
/// selected match exists. The result uses the selected display name.
pub fn food_of_name<'a, I>(data: Option<&SelectedGameData>, names: I) -> Option<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let data = data?;
    for name in names {
        let Some(item) = data.resolve_item_name(name) else {
            continue;
        };
        let Some(display) = item.name.as_deref() else {
            continue;
        };
        if let Some((known, _)) = data
            .fixed_food_heals()
            .find(|(known, _)| known.eq_ignore_ascii_case(display))
        {
            return Some(known.to_string());
        }
    }
    None
}

//! The panel's embedded font and its glyph coverage check.

use std::sync::LazyLock;

use dear_imgui_rs as imgui;

/// Subset of 3270 Nerd Font Regular: panel text, rail controls and Nerd
/// Fonts' Font Awesome icons. Recreate the asset with this exact command:
/// `python3 -m fontTools.subset /path/to/nf-3270NerdFont-Regular.ttf --output-file=crates/panel/assets/3270NerdFont-Regular-subset.ttf '--unicodes=U+0020-007E,U+00A0-00FF,U+2013-2014,U+2026,U+2192,U+2194,U+2212,U+2264,U+2265,U+2582-2585,U+2605,U+2715,U+2717,U+F005,U+F006,U+F015,U+F019,U+F054,U+F07B,U+F108,U+F15B,U+F15C' --no-ignore-missing-unicodes`
const PANEL_FONT_BYTES: &[u8] = include_bytes!("../../assets/3270NerdFont-Regular-subset.ttf");
static PANEL_FONT_DATA: LazyLock<imgui::fonts::StbTrueTypeFontData> = LazyLock::new(|| {
    imgui::fonts::StbTrueTypeFontData::from_slice(PANEL_FONT_BYTES)
        .expect("embedded 3270 Nerd Font subset is a valid TrueType font")
});

/// Non-ASCII codepoints the panel renders as text (status is drawn geometry).
const PANEL_REQUIRED_GLYPHS: &[char] = &[
    '\u{2013}', '\u{2014}', '\u{2026}', '\u{2192}', '\u{2194}', '\u{2212}', '\u{2264}', '\u{2265}',
    '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2605}', '\u{2715}', '\u{2717}', '\u{f005}',
    '\u{f006}', '\u{f015}', '\u{f019}', '\u{f054}', '\u{f07b}', '\u{f108}', '\u{f15b}', '\u{f15c}',
];

/// Add the 3270 subset as the atlas's only base font at
/// [`crate::theme::PANEL_FONT_SIZE`]. Dear ImGui 1.92 owns density scaling;
/// this remains a 14 logical px size at every monitor scale.
pub(crate) fn add_panel_font(ctx: &mut imgui::Context) -> bool {
    let font = ctx
        .font_atlas()
        .add_font(&[imgui::fonts::FontSource::stb_truetype_with_size(
            PANEL_FONT_DATA.clone(),
            crate::theme::PANEL_FONT_SIZE,
        )
        .with_config(imgui::fonts::FontConfig::new().name("3270 Nerd Font Regular"))]);
    PANEL_REQUIRED_GLYPHS
        .iter()
        .all(|&glyph| font.is_glyph_in_font(glyph))
}

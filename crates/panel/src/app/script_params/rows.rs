//! Typed schema parameter rows: one editor per setting type.

use super::super::*;
#[cfg(feature = "js")]
use super::script_parameter_value_issue;
use super::{
    filtered_parameter_indices, parameter_array_editor_enabled, persist_profile_setting,
    script_parameter_error, script_parameter_label, script_parameter_text_input,
    unavailable_parameter_text, ParamTextReq,
};

/// The typed editor rows for `schema`.
pub(super) fn script_parameter_rows(
    ui: &Ui,
    session: &mut Session,
    selection: &ScriptChoice,
    profile: Option<String>,
    schema: SchemaRef<'_>,
    mut bag: serde_json::Map<String, serde_json::Value>,
) {
    if !script_filter_field_visible(schema, &bag, session.script_parameter_filter_id.as_ref()) {
        session.script_parameter_filter.clear();
        session.script_parameter_filter_id = None;
    }
    if schema.is_empty() {
        ui.text_disabled("(no parameters)");
        return;
    }
    let game_data = session.selected_game_data();
    let game_data_ref = game_data.as_deref();
    let mut ctx = ParamRowCtx {
        ui,
        session,
        selection,
        profile: profile.as_deref(),
        game_data_ref,
        bag: &mut bag,
    };
    let mut last_group: Option<&str> = None;
    for def in schema.iter() {
        if !def.visible(ctx.bag) {
            continue;
        }
        let permission_global = ctx.session.walk_permissions.permission_enabled(def.id());
        let group = if permission_global.is_some() {
            Some("Walk permissions")
        } else {
            def.group()
        };
        if group != last_group {
            last_group = group;
            if let Some(group) = last_group {
                ctx.ui.separator();
                ctx.ui.text(group);
            }
        }
        script_parameter_row(&mut ctx, def, permission_global);
    }
    if ctx.session.focused_name().is_some() {
        apply_to_all_section(ctx.ui, ctx.session);
    }
}

/// The per-frame borrow set one schema row renders against: the UI, the
/// session, the selection, the focused profile, the resolved game data and
/// the merged settings bag. Built once per schema, borrowed per row.
struct ParamRowCtx<'a> {
    ui: &'a Ui,
    session: &'a mut Session,
    selection: &'a ScriptChoice,
    profile: Option<&'a str>,
    game_data_ref: Option<&'a api::game_data::SelectedGameData>,
    bag: &'a mut serde_json::Map<String, serde_json::Value>,
}

fn script_filter_field_visible(
    schema: SchemaRef<'_>,
    bag: &serde_json::Map<String, serde_json::Value>,
    filter_id: Option<&String>,
) -> bool {
    let Some(id) = filter_id else {
        return false;
    };
    schema
        .iter()
        .any(|def| def.id() == id.as_str() && def.visible(bag))
}

fn script_parameter_row(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    permission_global: Option<bool>,
) {
    let label = def.display_label();
    let resolved = match frontend_core::scripts::resolve_parameter_options(
        def,
        ctx.bag,
        ctx.session.loadouts.store(),
        ctx.game_data_ref,
    ) {
        Ok(options) => options,
        Err(error) => {
            script_param_options_error(ctx, def, label, error);
            return;
        }
    };
    let array_editable = parameter_array_editor_enabled(def, ctx.bag, &resolved);
    if def.options_from().is_some() && resolved.is_empty() && !array_editable {
        script_param_unavailable(ctx, def, label, &resolved);
        return;
    }
    match def.ty() {
        "boolean" => param_boolean_row(ctx, def, label, permission_global),
        "number" => param_text_row(ctx, def, &resolved),
        "string" if !resolved.is_empty() => param_combo_row(ctx, def, &resolved),
        "string[]" if array_editable => param_array_row(ctx, def, &resolved),
        "string" | "tile" | "list" | "string[]" => param_text_row(ctx, def, &resolved),
        _ => ctx
            .ui
            .text_wrapped(format!("{label} (unsupported type {})", def.ty())),
    }
    if let Some(help) = def.help() {
        ctx.ui.set_item_tooltip(help);
    }
    script_parameter_error(ctx.ui, ctx.session, ctx.profile, ctx.selection, def.id());
    #[cfg(feature = "js")]
    script_parameter_value_issue(ctx.ui, ctx.session, ctx.selection, ctx.bag, def.id());
}

fn script_param_options_error(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    label: &str,
    error: api::selected::FactError,
) {
    let text = match ctx
        .bag
        .get(def.id())
        .map(format_setting_value)
        .or_else(|| def.default().map(str::to_owned))
    {
        Some(saved) if !saved.is_empty() => {
            format!("{label}: {saved} · options unavailable: {error:?}")
        }
        _ => format!("{label}: options unavailable: {error:?}"),
    };
    ctx.ui.text_wrapped(text);
    script_param_row_footer(ctx, def);
}

fn script_param_unavailable(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    label: &str,
    resolved: &frontend_core::scripts::ParameterOptions,
) {
    ctx.ui
        .text_wrapped(unavailable_parameter_text(label, def, ctx.bag, resolved));
    script_param_row_footer(ctx, def);
}

fn script_param_row_footer(ctx: &mut ParamRowCtx<'_>, def: SettingView<'_>) {
    script_parameter_error(ctx.ui, ctx.session, ctx.profile, ctx.selection, def.id());
    #[cfg(feature = "js")]
    script_parameter_value_issue(ctx.ui, ctx.session, ctx.selection, ctx.bag, def.id());
    if ctx.session.script_parameter_filter_id.as_deref() == Some(def.id()) {
        ctx.session.script_parameter_filter.clear();
        ctx.session.script_parameter_filter_id = None;
    }
}

fn param_boolean_row(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    label: &str,
    permission_global: Option<bool>,
) {
    script_parameter_label(ctx.ui, def, &mut ctx.session.script_parameter_label);
    let mut value = ctx
        .bag
        .get(def.id())
        .and_then(serde_json::Value::as_bool)
        .unwrap_or_else(|| def.default() == Some("true"));
    if permission_global == Some(true) {
        ctx.ui.text_wrapped(format!(
            "{label}: On — inherited globally; this script cannot veto the permission."
        ));
        return;
    }
    if permission_global == Some(false) {
        ctx.ui
            .text_disabled("Allow for this script even when the global setting is off.");
    }
    if ctx
        .ui
        .checkbox(format!("Enabled##param-{}", def.id()), &mut value)
    {
        persist_profile_setting(
            ctx.session,
            ctx.selection,
            def.id(),
            serde_json::json!(value),
        );
        ctx.bag
            .insert(def.id().to_owned(), serde_json::json!(value));
    }
}

fn param_text_row(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    resolved: &frontend_core::scripts::ParameterOptions,
) {
    script_parameter_text_input(
        ctx.ui,
        ParamTextReq {
            session: ctx.session,
            selection: ctx.selection,
            profile: ctx.profile,
            def,
            options: resolved.selectable(),
            current: ctx.bag.get(def.id()).cloned(),
        },
    );
}

fn param_combo_row(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    resolved: &frontend_core::scripts::ParameterOptions,
) {
    script_parameter_label(ctx.ui, def, &mut ctx.session.script_parameter_label);
    let opts = resolved.selectable();
    let stored = ctx
        .bag
        .get(def.id())
        .and_then(serde_json::Value::as_str)
        .or(def.default())
        .unwrap_or("");
    let current = resolved.value_for(stored);
    ctx.ui.set_next_item_width(-1.0);
    let combo_opts = ComboBoxOptions::new().preview_mode(ComboBoxPreviewMode::Preview);
    let preview = resolved.scalar_label(def, &current);
    let Some(_popup) =
        ctx.ui
            .begin_combo_with_flags(format!("##param-{id}", id = def.id()), preview, combo_opts)
    else {
        if ctx.session.script_parameter_filter_id.as_deref() == Some(def.id()) {
            ctx.session.script_parameter_filter.clear();
            ctx.session.script_parameter_filter_id = None;
        }
        return;
    };
    param_combo_options(ctx, def, resolved, opts, &current);
}

fn param_combo_options(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    resolved: &frontend_core::scripts::ParameterOptions,
    opts: &[String],
    current: &str,
) {
    let first_open = ctx.session.script_parameter_filter_id.as_deref() != Some(def.id());
    if first_open {
        ctx.session.script_parameter_filter_id = Some(def.id().to_owned());
        ctx.session.script_parameter_filter.clear();
        ctx.ui.set_keyboard_focus_here();
    }
    let mut filter = std::mem::take(&mut ctx.session.script_parameter_filter);
    let searchable = opts.len() > 16;
    if searchable {
        ctx.ui.set_next_item_width(-1.0);
        ctx.ui
            .input_text(format!("##param-filter-{id}", id = def.id()), &mut filter)
            .hint("Filter options")
            .build();
        ctx.ui.separator();
    } else {
        filter.clear();
    }
    let matches = param_combo_match_list(ctx, def, resolved, opts, current, &filter);
    if searchable && matches == 0 {
        ctx.ui.text_disabled("no matching options");
    }
    ctx.session.script_parameter_filter = filter;
}

fn param_combo_match_list(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    resolved: &frontend_core::scripts::ParameterOptions,
    opts: &[String],
    current: &str,
    filter: &str,
) -> usize {
    let mut matches = 0;
    for index in filtered_parameter_indices(resolved, filter) {
        let Some(opt) = opts.get(index) else {
            continue;
        };
        matches += 1;
        let selected = opt == current;
        let shown = format!("{}##{opt}", resolved.label_for(opt));
        if ctx.ui.selectable_config(&shown).selected(selected).build() {
            let value = resolved.value_for(opt);
            persist_profile_setting(
                ctx.session,
                ctx.selection,
                def.id(),
                serde_json::json!(value),
            );
            ctx.bag
                .insert(def.id().to_owned(), serde_json::json!(value));
        }
    }
    matches
}

fn param_array_row(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    resolved: &frontend_core::scripts::ParameterOptions,
) {
    script_parameter_label(ctx.ui, def, &mut ctx.session.script_parameter_label);
    let mut selected = param_array_selected(ctx, def);
    let mut changed = false;
    for (index, opt) in resolved.values().iter().enumerate() {
        if param_array_option(ctx, def, resolved, opt, index, &mut selected) {
            changed = true;
        }
    }
    if changed {
        let coerced = def.coerce(&serde_json::json!(selected));
        persist_profile_setting(ctx.session, ctx.selection, def.id(), coerced.clone());
        ctx.bag.insert(def.id().to_owned(), coerced);
    }
}

fn param_array_selected(ctx: &ParamRowCtx<'_>, def: SettingView<'_>) -> Vec<String> {
    ctx.bag
        .get(def.id())
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn param_array_option(
    ctx: &mut ParamRowCtx<'_>,
    def: SettingView<'_>,
    resolved: &frontend_core::scripts::ParameterOptions,
    opt: &str,
    index: usize,
    selected: &mut Vec<String>,
) -> bool {
    let mut on = selected
        .iter()
        .any(|value| resolved.matches_option(value, opt));
    // Preserved rows (an unavailable quest with its reason)
    // can only be cleared, never checked.
    let _off = (!on && !resolved.is_selectable_index(index)).then(|| ctx.ui.begin_disabled());
    let shown = resolved.label_for(opt);
    let toggled = ctx
        .ui
        .checkbox(format!("##param-{id}-{opt}", id = def.id()), &mut on);
    ctx.ui.same_line();
    ctx.ui.text_wrapped(shown);
    if toggled || ctx.ui.is_item_clicked() {
        return resolved.toggle_array_choice(selected, index);
    }
    false
}

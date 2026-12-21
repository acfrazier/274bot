use super::super::*;
use super::inventory::read_inv_component;
use super::{
    advance_gate, children_of, component_slot_count, find_inv_component, inv_move, non_empty, track,
};

impl Snap<'_> {
    /// Widgets rebuild: walk every open root's tree into `WidgetView`s.
    /// Gated on the iface gen (tree/component state) and the inv gen
    /// (TYPE_INV slot contents).
    pub(in crate::snapshot) fn rebuild_widgets(&mut self, client: &Client) -> bool {
        if !self.widgets_wanted {
            return self.release_widgets();
        }
        let current = self.inv_session_current;
        let move_ = inv_move(&self.widgets_gate, client, current);
        if !move_.iface_changed {
            if move_.moved {
                let dirty = move_.dirty;
                let _ = refresh_widget_items(client, &mut self.widgets, &dirty);
                advance_gate(&mut self.widgets_gate, client);
            }
            return false;
        }
        advance_gate(&mut self.widgets_gate, client);
        self.widgets.clear();
        let roots = widget_roots(client);
        let mut visited = vec![false; client.ifaces_len()];
        for (root_id, root) in roots {
            walk_widget_tree(client, root_id, root, &mut visited, &mut self.widgets);
        }
        true
    }

    /// Side-tabs rebuild: all 14 slots with the tab state and each
    /// available tab's widget tree.
    pub(in crate::snapshot) fn rebuild_side_tabs(&mut self, client: &Client) -> bool {
        if !self.widgets_wanted {
            return self.release_side_tabs();
        }
        let current = self.inv_session_current;
        let move_ = inv_move(&self.side_tabs_gate, client, current);
        if !move_.iface_changed {
            if move_.moved {
                let dirty = move_.dirty;
                for tab in &mut self.side_tabs {
                    let _ = refresh_widget_items(client, &mut tab.widgets, &dirty);
                }
                advance_gate(&mut self.side_tabs_gate, client);
            }
            return false;
        }
        advance_gate(&mut self.side_tabs_gate, client);
        self.side_tabs.clear();
        let mut visited = vec![false; client.ifaces_len()];
        for index in 0..client.side_icon.len() {
            let root_component_id = client.side_icon[index];
            let available = root_component_id != -1;
            let active = client.active_icon == index as i32;
            let mut widgets = Vec::new();
            if available {
                walk_widget_tree(
                    client,
                    root_component_id,
                    WidgetRoot::Side,
                    &mut visited,
                    &mut widgets,
                );
            }
            self.side_tabs.push(SideTabView {
                index: index as i32,
                root_component_id,
                available,
                active,
                visible: active && client.side_modal_id == -1 && available,
                widgets,
            });
        }
        self.side_tabs_available = true;
        true
    }

    fn session_widget_gate(&self) -> InvIfaceGate {
        self.session_start
            .map(|start| InvIfaceGate {
                inv: start.inv,
                iface: start.iface,
            })
            .unwrap_or_default()
    }

    fn release_widgets(&mut self) -> bool {
        self.widgets_gate = self.session_widget_gate();
        if self.widgets.capacity() == 0 {
            return false;
        }
        let held = !self.widgets.is_empty();
        self.widgets = Vec::new();
        held
    }

    fn release_side_tabs(&mut self) -> bool {
        self.side_tabs_gate = self.session_widget_gate();
        if self.side_tabs.capacity() == 0 && !self.side_tabs_available {
            return false;
        }
        let held = !self.side_tabs.is_empty() || self.side_tabs_available;
        self.side_tabs = Vec::new();
        self.side_tabs_available = false;
        held
    }

    /// Make-products rebuild: the chat (or main) modal's obj-model
    /// components as products with their make/smelt buttons grouped four
    /// per product (m8aq `makeProducts`).
    pub(in crate::snapshot) fn rebuild_make_products(&mut self, client: &Client) -> bool {
        if !track(client.gens.iface, &mut self.make_products_gate) {
            return false;
        }
        self.make_products.clear();
        let root = if client.chat_modal_id != -1 {
            client.chat_modal_id
        } else {
            client.main_modal_id
        };
        if root == -1 {
            return true;
        }
        let (objs, buttons) = scan_make_tree(client, root);
        if buttons.is_empty() {
            return true;
        }
        for (i, obj) in objs.iter().enumerate() {
            let name = client
                .cache
                .objs
                .get(*obj as usize)
                .map(|o| o.name.clone())
                .unwrap_or_default();
            let start = i * 4;
            let chunk = if start >= buttons.len() {
                Vec::new()
            } else {
                let end = (start + 4).min(buttons.len());
                buttons[start..end].to_vec()
            };
            self.make_products.push(MakeProductView {
                object_id: *obj,
                name,
                buttons: chunk,
            });
        }
        true
    }

    /// Main-make rebuild: TYPE_INV children of the open main modal whose
    /// component ops start with Make (the anvil skill-multi panel). Chat
    /// make-products stay on `rebuild_make_products`; a shop/trade main
    /// modal has Buy/Sell/Remove ops and yields no rows.
    pub(in crate::snapshot) fn rebuild_main_make(&mut self, client: &Client) -> bool {
        let current = self.inv_session_current;
        let move_ = inv_move(&self.main_make_gate, client, current);
        if !move_.iface_changed {
            if move_.moved {
                let dirty = move_.dirty;
                let _ = refresh_main_make_items(client, &mut self.main_make, &dirty);
                advance_gate(&mut self.main_make_gate, client);
            }
            return false;
        }
        advance_gate(&mut self.main_make_gate, client);
        self.main_make.clear();
        let root = client.main_modal_id;
        if root == -1 {
            return true;
        }
        let mut queue = vec![root];
        let mut head = 0;
        while head < queue.len() {
            let id = queue[head];
            head += 1;
            let Some(com) = client.if_(id as usize) else {
                continue;
            };
            if com.r#type == ComponentType::TYPE_INV && has_make_op(&com) {
                self.main_make.extend(read_inv_component(
                    &client.cache,
                    &com,
                    ItemContainer::MainMake,
                ));
            }
            queue.extend(children_of(&com));
        }
        true
    }

    /// Quest-statuses rebuild: the quest tab's (side tab 2) TYPE_TEXT
    /// rows with their colours (m8aq `questStatuses`).
    pub(in crate::snapshot) fn rebuild_quest_statuses(&mut self, client: &Client) -> bool {
        if !track(client.gens.iface, &mut self.quest_statuses_gate) {
            return false;
        }
        self.quest_statuses.clear();
        self.quest_statuses_available = false;
        self.quest_statuses_root = -1;
        let Some(root) = client.side_icon.get(2).copied() else {
            return true;
        };
        if root == -1 {
            return true;
        }
        if client.if_(root as usize).is_none() {
            return true;
        }
        self.quest_statuses_available = true;
        self.quest_statuses_root = root;
        let mut queue = vec![root];
        let mut head = 0;
        while head < queue.len() {
            let id = queue[head];
            head += 1;
            let Some(com) = client.if_(id as usize) else {
                continue;
            };
            if com.r#type == ComponentType::TYPE_TEXT && !com.text.is_empty() {
                self.quest_statuses.push(QuestStatusView {
                    component_id: id,
                    name: com.text.to_string(),
                    colour: com.colour,
                });
            }
            queue.extend(children_of(&com));
        }
        true
    }

    fn refresh_puzzle_board(&mut self, client: &Client) {
        let open = client.main_modal_id != -1;
        let component_id = if open {
            find_inv_component(client, client.main_modal_id, |com| com.obj_ops).unwrap_or(-1)
        } else {
            -1
        };
        if open != self.puzzle_board_open {
            self.puzzle_board_open = open;
            self.puzzle_session_generation = self.puzzle_session_generation.wrapping_add(1);
        } else if component_id != self.puzzle_board_component_id {
            self.puzzle_session_generation = self.puzzle_session_generation.wrapping_add(1);
        }
        self.puzzle_board_component_id = component_id;
        self.puzzle_board_size = component_slot_count(client, component_id);
    }

    /// Controls rebuild: the run/retaliate toggle pairs from the
    /// player-controls overlay (a table scan — the overlay is a side tab,
    /// so its root is not among the widget roots).
    pub(in crate::snapshot) fn rebuild_controls(&mut self, client: &Client) -> bool {
        if !track(client.gens.iface, &mut self.controls_gate) {
            return false;
        }
        self.run_controls = controls_pair(client, 5, 5, 4);
        self.retaliate_controls = controls_pair(client, 3, 2, 3);
        true
    }

    /// Modals rebuild: the four open roots plus the modal scalars. When
    /// no text-bearing modal (`main` or `chat`) is open and both
    /// `gens.iface` and every live modal scalar match the cached view,
    /// skip the tree walks. When a main or chat modal is open, local
    /// `client_component` writers (e.g. report-abuse input) can mutate
    /// `com.text` without bumping `gens.iface`, so rebuild unconditionally.
    pub(in crate::snapshot) fn rebuild_modals(&mut self, client: &Client) -> bool {
        if client.main_modal_id == -1
            && client.chat_modal_id == -1
            && self.modals_gate == client.gens.iface
            && self.modals.main == -1
            && self.modals.side == client.side_modal_id
            && self.modals.chat == -1
            && self.modals.tutorial == client.tut_com_id
            && self.tutorial_pending == client.tut_com_message.is_some()
            && self.count_dialog_open == client.dialog_input_open
            && self.active_side_tab == client.active_icon
        {
            return false;
        }
        self.modals_gate = client.gens.iface;
        self.modals = ModalView {
            main: client.main_modal_id,
            side: client.side_modal_id,
            chat: client.chat_modal_id,
            tutorial: client.tut_com_id,
        };
        self.tutorial_pending = client.tut_com_message.is_some();
        self.count_dialog_open = client.dialog_input_open;
        self.active_side_tab = client.active_icon;
        self.main_modal_texts = modal_texts(client, client.main_modal_id);
        self.chat_modal_texts = modal_texts(client, client.chat_modal_id);
        self.refresh_puzzle_board(client);
        true
    }
}

fn refresh_widget_items(client: &Client, widgets: &mut [WidgetView], dirty: &[i32]) -> bool {
    if dirty.is_empty() {
        return false;
    }
    let mut changed = false;
    for widget in widgets.iter_mut() {
        if widget.component_id < 0 || !dirty.contains(&widget.component_id) {
            continue;
        }
        let Some(com) = client.if_(widget.component_id as usize) else {
            continue;
        };
        if com.r#type != ComponentType::TYPE_INV {
            continue;
        }
        widget.items = read_inv_component(&client.cache, &com, ItemContainer::Widget);
        widget.inventory_ready = client
            .inventory_packet_state(widget.component_id)
            .is_some_and(|state| state.transmitting && state.full_generation > 0);
        changed = true;
    }
    changed
}

fn refresh_main_make_items(client: &Client, rows: &mut Vec<ItemView>, dirty: &[i32]) -> bool {
    if dirty.is_empty() || client.main_modal_id == -1 {
        return false;
    }
    let root = client.main_modal_id;
    let mut queue = vec![root];
    let mut head = 0;
    let mut changed = false;
    let mut items = Vec::new();
    while head < queue.len() {
        let id = queue[head];
        head += 1;
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        if com.r#type == ComponentType::TYPE_INV && has_make_op(&com) {
            if dirty.contains(&id) {
                changed = true;
            }
            items.extend(read_inv_component(
                &client.cache,
                &com,
                ItemContainer::MainMake,
            ));
        }
        queue.extend(children_of(&com));
    }
    if changed {
        rows.clear();
        rows.extend(items);
    }
    changed
}

fn widget_roots(client: &Client) -> Vec<(i32, WidgetRoot)> {
    let mut roots = Vec::new();
    if client.main_modal_id != -1 {
        roots.push((client.main_modal_id, WidgetRoot::Main));
    }
    if client.main_overlay_id != -1 {
        roots.push((client.main_overlay_id, WidgetRoot::Main));
    }
    let side_root = if client.side_modal_id != -1 {
        client.side_modal_id
    } else {
        client
            .side_icon
            .get(client.active_icon.max(0) as usize)
            .copied()
            .unwrap_or(-1)
    };
    if side_root != -1 {
        roots.push((side_root, WidgetRoot::Side));
    }
    if client.chat_modal_id != -1 {
        roots.push((client.chat_modal_id, WidgetRoot::Chat));
    }
    if client.tut_com_id != -1 {
        roots.push((client.tut_com_id, WidgetRoot::Tutorial));
    }
    roots
}

fn walk_widget_tree(
    client: &Client,
    root_id: i32,
    root: WidgetRoot,
    visited: &mut [bool],
    out: &mut Vec<WidgetView>,
) {
    let mut queue: Vec<(i32, i32, i32, i32)> = vec![(root_id, -1, 0, 0)];
    let mut head = 0;
    while head < queue.len() {
        let (id, parent_id, x, y) = queue[head];
        head += 1;
        if id < 0 || (id as usize) >= visited.len() || visited[id as usize] {
            continue;
        }
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        visited[id as usize] = true;
        out.push(widget_view(WidgetViewRequest {
            client,
            com: &com,
            ids: WidgetIds {
                component_id: id,
                parent_id,
                root_component_id: root_id,
            },
            root,
            x,
            y,
        }));
        if let Some(children) = &com.children {
            for (i, child) in children.iter().enumerate() {
                let cx = com
                    .child_x
                    .as_ref()
                    .and_then(|xs| xs.get(i))
                    .copied()
                    .unwrap_or(0);
                let cy = com
                    .child_y
                    .as_ref()
                    .and_then(|ys| ys.get(i))
                    .copied()
                    .unwrap_or(0);
                queue.push((*child, id, x + cx, y + cy));
            }
        }
    }
}

#[derive(Clone, Copy)]
struct WidgetIds {
    component_id: i32,
    parent_id: i32,
    root_component_id: i32,
}

struct WidgetViewRequest<'a> {
    client: &'a Client,
    com: &'a IfTypeView<'a>,
    ids: WidgetIds,
    root: WidgetRoot,
    x: i32,
    y: i32,
}

fn widget_view(request: WidgetViewRequest<'_>) -> WidgetView {
    let WidgetViewRequest {
        client,
        com,
        ids,
        root,
        x,
        y,
    } = request;
    let WidgetIds {
        component_id,
        parent_id,
        root_component_id,
    } = ids;
    WidgetView {
        kind: WidgetKind::Widget,
        component_id,
        layer_id: com.layer_id,
        parent_id,
        root_component_id,
        root,
        type_: com.r#type,
        button_type: com.button_type,
        client_code: com.client_code,
        x,
        y,
        width: com.width,
        height: com.height,
        scroll_height: com.scroll_height,
        inventory_ready: client
            .inventory_packet_state(component_id)
            .is_some_and(|state| state.transmitting && state.full_generation > 0),
        scroll_position: com.scroll_pos,
        hidden: com.hide,
        text: non_empty(com.text),
        alternate_text: non_empty(&com.text2),
        button_text: non_empty(&com.button_text),
        target_verb: non_empty(&com.target_verb),
        target_base: non_empty(&com.target_base),
        target_mask: com.target_mask,
        model_type: com.model1_type,
        model_id: com.model1_id,
        alternate_model_type: com.model2_type,
        alternate_model_id: com.model2_id,
        scripts: com
            .scripts
            .clone()
            .map(|scripts| scripts.into_iter().map(Some).collect()),
        script_comparators: com.script_comparator.clone(),
        script_operands: com.script_operand.clone(),
        varp_bindings: varp_bindings(com),
        colour: com.colour,
        actions: com.iop.to_vec(),
        items: if com.r#type == ComponentType::TYPE_INV {
            read_inv_component(&client.cache, com, ItemContainer::Widget)
        } else {
            Vec::new()
        },
    }
}

fn varp_bindings(com: &IfType) -> Vec<WidgetVarpBindingView> {
    let mut out = Vec::new();
    let Some(scripts) = &com.scripts else {
        return out;
    };
    for (i, script) in scripts.iter().enumerate() {
        if script.len() >= 2 && script[0] == 5 {
            out.push(WidgetVarpBindingView {
                script_index: i as i32,
                varp: script[1],
                value: com.script_operand.as_ref().and_then(|o| o.get(i)).copied(),
                comparator: com
                    .script_comparator
                    .as_ref()
                    .and_then(|c| c.get(i))
                    .copied(),
            });
        }
    }
    out
}

fn modal_texts(client: &Client, root: i32) -> Vec<String> {
    let mut out = Vec::new();
    if root == -1 {
        return out;
    }
    let mut queue = vec![root];
    let mut head = 0;
    while head < queue.len() {
        let id = queue[head];
        head += 1;
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        if com.r#type == ComponentType::TYPE_TEXT && !com.text.is_empty() {
            out.push(com.text.to_string());
        }
        queue.extend(children_of(&com));
    }
    out
}

/// The Note/Item toggle pair on the open bank main modal.
///
/// Two packed shapes:
/// - pressable TYPE_TEXT labeled "Note" / "Item" (unit fixtures)
/// - 274 `bank_main.if`: unpressable labels sitting on TYPE_GRAPHIC
///   SELECT boxes (`bankcert`); the snapshot maps those boxes.
pub(in crate::snapshot) fn bank_note_controls(
    client: &Client,
    main_root: i32,
) -> Option<ToggleControlsView> {
    if main_root == -1 {
        return None;
    }
    let scan = bank_note_scan(client, main_root);
    if scan.note_id >= 0 && scan.item_id >= 0 {
        return Some(ToggleControlsView {
            on_component_id: scan.note_id,
            off_component_id: scan.item_id,
        });
    }
    bank_note_select_toggle(scan)
}

struct BankNoteScan {
    note_id: i32,
    item_id: i32,
    note_label: Option<(i32, i32)>,
    item_label: Option<(i32, i32)>,
    selects: Vec<(i32, i32, i32, i32, i32)>,
}

fn bank_note_scan(client: &Client, main_root: i32) -> BankNoteScan {
    let mut scan = BankNoteScan {
        note_id: -1,
        item_id: -1,
        note_label: None,
        item_label: None,
        selects: Vec::new(),
    };
    let mut queue: Vec<(i32, i32, i32)> = vec![(main_root, 0, 0)];
    let mut head = 0;
    while head < queue.len() {
        let (id, x, y) = queue[head];
        head += 1;
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        let label = if !com.text.trim().is_empty() {
            com.text.trim()
        } else {
            com.button_text.trim()
        };
        if label.eq_ignore_ascii_case("note") {
            if com.button_type != 0 {
                scan.note_id = id;
            }
            scan.note_label = Some((x + com.width / 2, y + com.height / 2));
        } else if label.eq_ignore_ascii_case("item") {
            if com.button_type != 0 {
                scan.item_id = id;
            }
            scan.item_label = Some((x + com.width / 2, y + com.height / 2));
        }
        if com.button_type == ButtonType::BUTTON_SELECT
            || com.button_type == ButtonType::BUTTON_TOGGLE
        {
            scan.selects.push((id, x, y, com.width, com.height));
        }
        queue_bank_note_children(&com, x, y, &mut queue);
    }
    scan
}

fn queue_bank_note_children(
    com: &IfTypeView<'_>,
    x: i32,
    y: i32,
    queue: &mut Vec<(i32, i32, i32)>,
) {
    let Some(children) = &com.children else {
        return;
    };
    for (i, child) in children.iter().enumerate() {
        let cx = com
            .child_x
            .as_ref()
            .and_then(|xs| xs.get(i))
            .copied()
            .unwrap_or(0);
        let cy = com
            .child_y
            .as_ref()
            .and_then(|ys| ys.get(i))
            .copied()
            .unwrap_or(0);
        queue.push((*child, x + cx, y + cy));
    }
}

fn bank_note_select_toggle(scan: BankNoteScan) -> Option<ToggleControlsView> {
    let BankNoteScan {
        note_label,
        item_label,
        selects,
        ..
    } = scan;
    match (note_label, item_label) {
        (Some(note), Some(item)) => {
            let on = select_at_center(&selects, note.0, note.1)?;
            let off = select_at_center(&selects, item.0, item.1)?;
            if on == off {
                return None;
            }
            Some(ToggleControlsView {
                on_component_id: on,
                off_component_id: off,
            })
        }
        _ => None,
    }
}

fn select_at_center(selects: &[(i32, i32, i32, i32, i32)], cx: i32, cy: i32) -> Option<i32> {
    for (id, x, y, w, h) in selects {
        if cx >= *x && cy >= *y && cx < *x + *w && cy < *y + *h {
            return Some(*id);
        }
    }
    None
}

fn controls_pair(
    client: &Client,
    min_children: usize,
    on_index: usize,
    off_index: usize,
) -> Option<ToggleControlsView> {
    for com in client.ifaces_merged() {
        let Some(children) = &com.children else {
            continue;
        };
        if !has_retaliate_child(client, children) || children.len() <= min_children {
            continue;
        }
        let on = children.get(on_index).copied().unwrap_or(-1);
        let off = children.get(off_index).copied().unwrap_or(-1);
        if on < 0
            || off < 0
            || client.if_(on as usize).is_none()
            || client.if_(off as usize).is_none()
        {
            return None;
        }
        return Some(ToggleControlsView {
            on_component_id: on,
            off_component_id: off,
        });
    }
    None
}

fn has_retaliate_child(client: &Client, children: &[i32]) -> bool {
    for &id in children {
        if let Some(com) = client.if_(id as usize) {
            if com.text == "Auto retaliate" {
                return true;
            }
        }
    }
    false
}

fn has_make_op(com: &IfTypeView) -> bool {
    com.iop
        .iter()
        .flatten()
        .any(|op| op.to_ascii_lowercase().starts_with("make"))
}

fn make_quantity(button_text: &str) -> Option<i32> {
    let lower = button_text.to_ascii_lowercase();
    let start = lower.find("make ").or_else(|| lower.find("smelt "))?;
    let rest = lower[start..].trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let rest = rest.trim_start();
    if rest.is_empty() {
        return None;
    }
    let token: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    if token == "x" {
        Some(-1)
    } else {
        token.parse::<i32>().ok()
    }
}

fn scan_make_tree(client: &Client, root: i32) -> (Vec<i32>, Vec<MakeButtonView>) {
    let mut objs: Vec<i32> = Vec::new();
    let mut buttons: Vec<MakeButtonView> = Vec::new();
    let mut queue = vec![root];
    let mut head = 0;
    while head < queue.len() {
        let id = queue[head];
        head += 1;
        let Some(com) = client.if_(id as usize) else {
            continue;
        };
        if com.model1_type == 4 && com.model1_id > 0 {
            objs.push(com.model1_id);
        }
        if com.button_type == ButtonType::BUTTON_OK {
            if let Some(quantity) = make_quantity(&com.button_text) {
                buttons.push(MakeButtonView {
                    quantity,
                    component_id: id,
                });
            }
        }
        queue.extend(children_of(&com));
    }
    (objs, buttons)
}

use super::{Driver, SendReason};
use crate::snapshot::{npc_menu_form, GameSnapshot, NpcView, WidgetRoot, WidgetView};
use client::client::{Client, ClientNpc, MiniMenuAction};
use client::config::if_type::{ComponentType, IfTypeView};

/// A received identity whose operation requires a current client-built row.
#[derive(Clone, Copy)]
pub enum NativeMenuTarget<'a> {
    /// Operation one on an NPC whose current operation is Talk-to.
    NpcTalk(&'a NpcView),
    /// One exact visible component and its requested minimenu action.
    Component {
        /// The received component identity and open-root path.
        widget: &'a WidgetView,
        /// The client's minimenu action, not a network opcode.
        action: i32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    action: i32,
    a: i32,
    b: i32,
    c: i32,
}

fn select_row(client: &Client, wanted: Row) -> Result<i32, SendReason> {
    let count = usize::try_from(client.menu_num_entries)
        .ok()
        .filter(|&count| {
            count <= client.menu_action.len()
                && count <= client.menu_param_a.len()
                && count <= client.menu_param_b.len()
                && count <= client.menu_param_c.len()
                && count <= client.menu_option.len()
        })
        .ok_or(SendReason::MenuUnavailable)?;
    let mut selected = None;
    for index in 0..count {
        let action = client.menu_action[index];
        let row = Row {
            action: if action >= MiniMenuAction::_PRIORITY {
                action - MiniMenuAction::_PRIORITY
            } else {
                action
            },
            a: client.menu_param_a[index],
            b: client.menu_param_b[index],
            c: client.menu_param_c[index],
        };
        if row == wanted && selected.replace(index as i32).is_some() {
            return Err(SendReason::MenuAmbiguous);
        }
    }
    selected.ok_or(SendReason::MenuUnavailable)
}

fn check_scene(client: &Client, snapshot: &GameSnapshot) -> Result<(), SendReason> {
    if !client.ingame || !snapshot.ingame() {
        return Err(SendReason::NotIngame);
    }
    if snapshot.native_menu_scope() != Some((client.gens.session, client.gens.invalidations)) {
        return Err(SendReason::StaleSession);
    }
    check_scene_ready(client, snapshot)
}

fn check_scene_ready(client: &Client, snapshot: &GameSnapshot) -> Result<(), SendReason> {
    let gens = snapshot.gens();
    let scene = snapshot.scene();
    if client.scene_state != super::SCENE_READY
        || snapshot.scene_state() != super::SCENE_READY
        || !scene.available
    {
        return Err(SendReason::SceneUnavailable);
    }
    if gens.scene != client.gens.scene
        || scene.base_x != client.map_build_base_x
        || scene.base_z != client.map_build_base_z
        || scene.level != client.minusedlevel
    {
        return Err(SendReason::StaleScene);
    }
    if client.obj_drag_area != 0 || client.is_menu_open || client.dialog_input_open {
        return Err(SendReason::MenuIneligible);
    }
    Ok(())
}

fn npc_row(
    client: &Client,
    snapshot: &GameSnapshot,
    npc: &NpcView,
) -> Result<(usize, Row), SendReason> {
    if snapshot.gens().varp != client.gens.varp || snapshot.gens().npc_info != client.gens.npc_info
    {
        return Err(SendReason::StaleTarget);
    }
    let live = resolved_npc(client, npc)?;
    let placed = live
        .r#type
        .filter(|id| Some(*id) == npc.r#type)
        .ok_or(SendReason::StaleTarget)?;
    let form = npc_menu_form(client, placed).ok_or(SendReason::MenuIneligible)?;
    if !talk_to_matches(form, npc) {
        return Err(SendReason::MenuIneligible);
    }
    let (x, z) = (live.route_x[0], live.route_z[0]);
    check_npc_placement(client, snapshot, npc, x, z)?;
    Ok((
        form.id as usize,
        Row {
            action: MiniMenuAction::OP_NPC1,
            a: i32::try_from(npc.index).map_err(|_| SendReason::StaleTarget)?,
            b: x,
            c: z,
        },
    ))
}

/// Whether the received npc_ids table still carries `index` within the live
/// npc count.
fn npc_index_present(client: &Client, index: usize) -> bool {
    let Ok(count) = usize::try_from(client.npc_count) else {
        return false;
    };
    let Some(ids) = client.npc_ids.get(..count) else {
        return false;
    };
    ids.iter()
        .any(|&id| usize::try_from(id).ok() == Some(index))
}

/// The live client NPC for `npc.index`, when the received table still lists
/// the index.
fn resolved_npc<'a>(client: &'a Client, npc: &NpcView) -> Result<&'a ClientNpc, SendReason> {
    if !npc_index_present(client, npc.index) {
        return Err(SendReason::StaleTarget);
    }
    client
        .npc
        .get(npc.index)
        .and_then(Option::as_deref)
        .ok_or(SendReason::StaleTarget)
}

/// Whether the resolved form and the received row both offer `Talk-to` first
/// and carry the same name.
fn talk_to_matches(form: &client::config::npc_type::NpcType, npc: &NpcView) -> bool {
    first_is_talk_to(&form.op)
        && first_is_talk_to(&npc.actions)
        && npc.name.as_deref() == Some(form.name.as_str())
}

fn first_is_talk_to(actions: &[Option<String>]) -> bool {
    actions
        .first()
        .and_then(Option::as_deref)
        .is_some_and(|op| op.eq_ignore_ascii_case("Talk-to"))
}

fn check_npc_placement(
    client: &Client,
    snapshot: &GameSnapshot,
    npc: &NpcView,
    x: i32,
    z: i32,
) -> Result<(), SendReason> {
    let scene = snapshot.scene();
    if x < 0 || z < 0 || x >= scene.width || z >= scene.height {
        return Err(SendReason::OffScene);
    }
    if npc.network.x != x + scene.base_x
        || npc.network.z != z + scene.base_z
        || npc.network.level != scene.level
    {
        return Err(SendReason::StaleTarget);
    }
    if client.local_player.is_none()
        || client.main_modal_id != -1
        || client.use_mode != 0
        || client.target_mode != 0
    {
        return Err(SendReason::MenuIneligible);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Bounds {
    x: i32,
    y: i32,
    right: i32,
    bottom: i32,
}

impl Bounds {
    fn intersect(self, other: Self) -> Result<Self, SendReason> {
        let bounds = Self {
            x: self.x.max(other.x),
            y: self.y.max(other.y),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if bounds.x >= bounds.right || bounds.y >= bounds.bottom {
            Err(SendReason::MenuIneligible)
        } else {
            Ok(bounds)
        }
    }
}

/// The origins and strict viewport clips are Client::build_minimenu's own
/// regions; see vendor/fr-client-rust/crates/client/src/client/client.rs
/// lines 8084-8157.
fn root_bounds(client: &Client, widget: &WidgetView) -> Result<Bounds, SendReason> {
    let (root, bounds) = match widget.root {
        WidgetRoot::Main => (
            client.main_modal_id,
            Bounds {
                x: 5,
                y: 5,
                right: 516,
                bottom: 338,
            },
        ),
        WidgetRoot::Side => {
            let root = if client.side_modal_id != -1 {
                client.side_modal_id
            } else {
                usize::try_from(client.active_icon)
                    .ok()
                    .and_then(|i| client.side_icon.get(i))
                    .copied()
                    .unwrap_or(-1)
            };
            (
                root,
                Bounds {
                    x: 554,
                    y: 206,
                    right: 743,
                    bottom: 466,
                },
            )
        }
        WidgetRoot::Chat => (
            client.chat_modal_id,
            Bounds {
                x: 18,
                y: 358,
                right: 496,
                bottom: 453,
            },
        ),
        WidgetRoot::Tutorial => return Err(SendReason::MenuIneligible),
    };
    if root < 0 || root != widget.root_component_id {
        return Err(SendReason::StaleTarget);
    }
    Ok(bounds)
}

fn component_bounds(
    client: &Client,
    snapshot: &GameSnapshot,
    widget: &WidgetView,
    depth: usize,
) -> Result<(i32, i32, Bounds), SendReason> {
    if depth == 0 {
        return Err(SendReason::StaleTarget);
    }
    let live = live_component(client, widget)?;
    let (x, y, clip) = if widget.parent_id == -1 {
        root_origin(client, widget, &live)?
    } else {
        parent_origin(client, snapshot, widget, &live, depth)?
    };
    let clip = clip.intersect(Bounds {
        x,
        y,
        right: x + live.width,
        bottom: y + live.height,
    })?;
    Ok((x, y, clip))
}

/// The client's live component for `widget`, matching its received identity
/// and visible.
fn live_component<'a>(
    client: &'a Client,
    widget: &WidgetView,
) -> Result<IfTypeView<'a>, SendReason> {
    let live = usize::try_from(widget.component_id)
        .ok()
        .and_then(|id| client.if_(id))
        .ok_or(SendReason::StaleTarget)?;
    if live.id != widget.component_id
        || live.button_type != widget.button_type
        || live.r#type != widget.type_
    {
        return Err(SendReason::StaleTarget);
    }
    if live.hide {
        return Err(SendReason::MenuIneligible);
    }
    Ok(live)
}

fn root_origin(
    client: &Client,
    widget: &WidgetView,
    live: &IfTypeView<'_>,
) -> Result<(i32, i32, Bounds), SendReason> {
    if widget.component_id != widget.root_component_id || live.r#type != ComponentType::TYPE_LAYER {
        return Err(SendReason::MenuIneligible);
    }
    let clip = root_bounds(client, widget)?;
    let (x, y) = match widget.root {
        WidgetRoot::Main => (4, 4),
        WidgetRoot::Side => (553, 205),
        WidgetRoot::Chat => (17, 357),
        WidgetRoot::Tutorial => return Err(SendReason::MenuIneligible),
    };
    Ok((x, y, clip))
}

fn parent_origin(
    client: &Client,
    snapshot: &GameSnapshot,
    widget: &WidgetView,
    live: &IfTypeView<'_>,
    depth: usize,
) -> Result<(i32, i32, Bounds), SendReason> {
    let parent = unique_parent(snapshot, widget)?;
    let (px, py, clip) = component_bounds(client, snapshot, parent, depth - 1)?;
    let parent_live = client
        .if_(parent.component_id as usize)
        .ok_or(SendReason::StaleTarget)?;
    if parent_live.r#type != ComponentType::TYPE_LAYER {
        return Err(SendReason::MenuIneligible);
    }
    let index = unique_child_index(&parent_live, widget)?;
    let dx = child_offset(parent_live.child_x.as_deref(), index)?;
    let dy = child_offset(parent_live.child_y.as_deref(), index)?;
    let scroll = if parent.parent_id == -1 {
        0
    } else {
        parent_live.scroll_pos
    };
    Ok((px + dx + live.x, py + dy - scroll + live.y, clip))
}

/// The one received widget matching `widget`'s parent identity.
fn unique_parent<'a>(
    snapshot: &'a GameSnapshot,
    widget: &WidgetView,
) -> Result<&'a WidgetView, SendReason> {
    let mut parents = snapshot.widgets().iter().filter(|parent| {
        parent.component_id == widget.parent_id
            && parent.root == widget.root
            && parent.root_component_id == widget.root_component_id
    });
    let parent = parents.next().ok_or(SendReason::StaleTarget)?;
    if parents.next().is_some() {
        return Err(SendReason::MenuAmbiguous);
    }
    Ok(parent)
}

/// The position of `widget.component_id` inside the parent's live child list.
fn unique_child_index(
    parent_live: &IfTypeView<'_>,
    widget: &WidgetView,
) -> Result<usize, SendReason> {
    let mut positions = parent_live
        .children
        .as_deref()
        .unwrap_or_default()
        .iter()
        .enumerate()
        .filter(|(_, id)| **id == widget.component_id);
    let index = positions
        .next()
        .map(|(index, _)| index)
        .ok_or(SendReason::StaleTarget)?;
    if positions.next().is_some() {
        return Err(SendReason::MenuAmbiguous);
    }
    Ok(index)
}

fn child_offset(values: Option<&[i32]>, index: usize) -> Result<i32, SendReason> {
    values
        .and_then(|v| v.get(index))
        .copied()
        .ok_or(SendReason::StaleTarget)
}

fn component_point(
    client: &Client,
    snapshot: &GameSnapshot,
    widget: &WidgetView,
    action: i32,
) -> Result<(i32, i32), SendReason> {
    if snapshot.gens().iface != client.gens.iface {
        return Err(SendReason::StaleTarget);
    }
    if super::button_opcode(widget.button_type) != Some(action) {
        return Err(SendReason::MenuIneligible);
    }
    let live = usize::try_from(widget.component_id)
        .ok()
        .and_then(|id| client.if_(id))
        .ok_or(SendReason::StaleTarget)?;
    if live.client_code != 0
        || (action == MiniMenuAction::PAUSE_BUTTON && client.resumed_pause_button)
    {
        return Err(SendReason::MenuIneligible);
    }
    let (_, _, bounds) = component_bounds(client, snapshot, widget, snapshot.widgets().len())?;
    Ok((
        bounds.x + (bounds.right - bounds.x) / 2,
        bounds.y + (bounds.bottom - bounds.y) / 2,
    ))
}

// Client's fixed menu capacity. Move strings instead of cloning menu allocations.
// vendor/fr-client-rust/crates/client/src/client/client.rs:79.
const MENU_CAPACITY: usize = 500;

struct SavedMenu {
    labels: [String; MENU_CAPACITY],
    actions: [i32; MENU_CAPACITY],
    a: [i32; MENU_CAPACITY],
    b: [i32; MENU_CAPACITY],
    c: [i32; MENU_CAPACITY],
    count: i32,
}

impl SavedMenu {
    fn take(client: &mut Client) -> Result<Self, SendReason> {
        if [
            client.menu_option.len(),
            client.menu_action.len(),
            client.menu_param_a.len(),
            client.menu_param_b.len(),
            client.menu_param_c.len(),
        ]
        .into_iter()
        .any(|len| len != MENU_CAPACITY)
        {
            return Err(SendReason::MenuUnavailable);
        }
        Ok(Self {
            labels: std::array::from_fn(|i| std::mem::take(&mut client.menu_option[i])),
            actions: std::array::from_fn(|i| client.menu_action[i]),
            a: std::array::from_fn(|i| client.menu_param_a[i]),
            b: std::array::from_fn(|i| client.menu_param_b[i]),
            c: std::array::from_fn(|i| client.menu_param_c[i]),
            count: client.menu_num_entries,
        })
    }

    fn restore(&mut self, client: &mut Client) {
        for (current, saved) in client.menu_option.iter_mut().zip(&mut self.labels) {
            *current = std::mem::take(saved);
        }
        client.menu_action.copy_from_slice(&self.actions);
        client.menu_param_a.copy_from_slice(&self.a);
        client.menu_param_b.copy_from_slice(&self.b);
        client.menu_param_c.copy_from_slice(&self.c);
        client.menu_num_entries = self.count;
    }
}

struct BuilderState {
    mouse: (i32, i32),
    hover: [i32; 6],
    redraw: (bool, bool),
    scroll: (i32, bool, i32),
}

impl BuilderState {
    fn capture(client: &Client) -> Self {
        Self {
            mouse: (client.shell.mouse_x, client.shell.mouse_y),
            hover: [
                client.last_over_com_id,
                client.over_main_com_id,
                client.over_side_com_id,
                client.over_chat_com_id,
                client.hovered_slot,
                client.hovered_slot_com_id,
            ],
            redraw: (client.redraw_side, client.redraw_chat),
            scroll: (
                client.scroll_cycle,
                client.scroll_grabbed,
                client.scroll_input_padding,
            ),
        }
    }

    fn restore(self, client: &mut Client) {
        (client.shell.mouse_x, client.shell.mouse_y) = self.mouse;
        [
            client.last_over_com_id,
            client.over_main_com_id,
            client.over_side_com_id,
            client.over_chat_com_id,
            client.hovered_slot,
            client.hovered_slot_com_id,
        ] = self.hover;
        (client.redraw_side, client.redraw_chat) = self.redraw;
        (
            client.scroll_cycle,
            client.scroll_grabbed,
            client.scroll_input_padding,
        ) = self.scroll;
    }
}

struct MenuScope<'a> {
    client: &'a mut Client,
    saved: SavedMenu,
    builder: Option<BuilderState>,
}

impl MenuScope<'_> {
    fn restore_builder(&mut self) {
        if let Some(builder) = self.builder.take() {
            builder.restore(self.client);
        }
    }
}

impl Drop for MenuScope<'_> {
    fn drop(&mut self) {
        self.restore_builder();
        self.saved.restore(self.client);
    }
}

pub(super) fn dispatch(
    client: &mut Client,
    snapshot: &GameSnapshot,
    target: NativeMenuTarget<'_>,
) -> Result<(), SendReason> {
    check_scene(client, snapshot)?;
    let (npc_type, point, wanted) = match target {
        NativeMenuTarget::NpcTalk(npc) => {
            let (npc_type, row) = npc_row(client, snapshot, npc)?;
            (Some(npc_type), (0, 0), row)
        }
        NativeMenuTarget::Component { widget, action } => {
            let point = component_point(client, snapshot, widget, action)?;
            (
                None,
                point,
                Row {
                    action,
                    a: 0,
                    b: 0,
                    c: widget.component_id,
                },
            )
        }
    };
    let builder = BuilderState::capture(client);
    let saved = SavedMenu::take(client)?;
    let mut scope = MenuScope {
        client,
        saved,
        builder: Some(builder),
    };
    (scope.client.shell.mouse_x, scope.client.shell.mouse_y) = point;
    // Menu construction is a query, not a held scrollbar gesture or a click.
    // do_scrollbar mutates positions only when scroll_cycle is nonzero (client.rs:11120-11142).
    scope.client.scroll_cycle = 0;
    scope.client.build_minimenu();
    if let Some(npc_type) = npc_type {
        scope
            .client
            .add_npc_options(npc_type as i32, wanted.a, wanted.b, wanted.c);
    }
    let index = select_row(scope.client, wanted)?;
    scope.restore_builder();
    let before = scope.client.out.pos;
    if !Driver::do_action(scope.client, index) || scope.client.out.pos <= before {
        return Err(SendReason::DriverRejected);
    }
    Ok(())
}

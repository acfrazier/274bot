//! The scene's per-post merge: each posted snapshot's tables applied.

use super::build::*;
use super::read::*;
use super::*;

impl Scene {
    pub(super) fn fresh() -> Self {
        Self {
            epoch: EPOCH.fetch_add(1, Ordering::Relaxed),
            ..Self::default()
        }
    }
    /// The session epoch changes whenever this scene is reset.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Every page as last posted (the delta merge; absent stays absent).
    pub fn latest(&self) -> Lens<'_> {
        Lens {
            scene: self,
            after: 0,
        }
    }

    /// Pages posted after the last `ingame == false` post. The logout post
    /// itself is excluded: a machine that forgets its session on logout
    /// ignores the rest of that post too.
    pub fn since_login(&self) -> Lens<'_> {
        Lens {
            scene: self,
            after: self.logout_seq,
        }
    }

    /// Pages posted in or after the last `ingame == false` post.
    pub fn since_logout(&self) -> Lens<'_> {
        Lens {
            scene: self,
            after: self.logout_seq.saturating_sub(1),
        }
    }

    /// The post that last logged out (0 = none): a family that captured a
    /// different mark has seen its login session end.
    pub fn login_mark(&self) -> u64 {
        self.logout_seq
    }

    /// The last posted tick. `None` before the first post of a session.
    pub fn tick(&self) -> Option<u64> {
        self.tick
    }

    pub(crate) fn entered_scene(&self) -> bool {
        self.scene_fence.entered_scene()
    }

    fn observe_scene(&mut self) {
        let view = self.latest();
        // Partial synthetic posts need not invent scene identity. Production
        // keyframes carry both fields; subsequent posts retain them.
        let Some(ingame) = view.ingame() else {
            return;
        };
        let scene = if ingame {
            let Some(state) = view.scene_state() else {
                return;
            };
            if state == 2 {
                let Some(here) = view.here() else {
                    return;
                };
                Some(script::native::ledger::SceneKey::from_parts(
                    here.level,
                    view.collision()
                        .map(|collision| (collision.base_x, collision.base_z)),
                ))
            } else {
                None
            }
        } else {
            None
        };
        self.scene_fence.observe(scene);
    }

    /// The last posted tick, unless the last post was the logout post.
    pub fn session_tick(&self) -> Option<u64> {
        if self.seq != 0 && self.seq == self.logout_seq {
            None
        } else {
            self.tick
        }
    }

    /// Whether this session has seen a post yet.
    pub fn applied(&self) -> bool {
        self.seq != 0
    }

    fn begin_post(&mut self, tick: u64) -> Post<'_> {
        if self.tick != Some(tick) {
            self.scene_fence.next_tick();
        }
        self.seq += 1;
        self.tick = Some(tick);
        let seq = self.seq;
        Post { scene: self, seq }
    }

    pub(super) fn apply(&mut self, snap: &Snapshot<'_>) {
        let mut strings = std::mem::take(&mut self.strings);
        self.apply_rows(snap, &mut strings);
        self.strings = strings;
        self.observe_scene();
    }

    fn apply_rows(&mut self, snap: &Snapshot<'_>, strings: &mut Interner) {
        let mut post = self.begin_post(snap.tick());
        apply_identity(&mut post, snap);
        apply_combat_state(&mut post, snap);
        apply_modal_state(&mut post, snap);
        apply_bank_state(&mut post, snap);
        apply_trade_state(&mut post, snap);
        apply_inventories(&mut post, snap, strings);
        apply_trade_and_shop_items(&mut post, snap, strings);
        apply_world_tables(&mut post, snap, strings);
        apply_skill_tables(&mut post, snap, strings);
        apply_chat(&mut post, snap, strings);
        apply_booths(&mut post, snap, strings);
        apply_selection(&mut post, snap, strings);
        apply_quests(&mut post, snap, strings);
        apply_collision(&mut post, snap);
        apply_reach(&mut post, snap);
        apply_puzzle(&mut post, snap);
        apply_walk(&mut post, snap, strings);
    }
}

/// The identity and position pages of one post.
fn apply_identity(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if snap.has_ingame() {
        p.session(snap.ingame());
    }
    if let Some(t) = snap.here() {
        p.here(Tile {
            x: t.x(),
            z: t.z(),
            level: t.level(),
        });
    }
    if snap.has_hold() {
        p.hold(snap.hold());
    }
    if snap.has_ours() {
        p.ours(snap.ours());
    }
    if snap.has_scene_state() {
        p.scene_state(snap.scene_state());
    }
    if snap.has_animating() {
        p.animating(snap.animating());
    }
    if snap.has_self_anim() {
        p.self_anim(snap.self_anim());
    }
    if snap.has_local_player_motion() {
        p.local_player_motion(snap.local_player_motion());
    }
}

/// The local player's combat and target pages.
fn apply_combat_state(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if snap.has_in_combat() {
        p.in_combat(snap.in_combat());
    }
    if snap.has_self_slot() {
        p.self_slot(snap.self_slot());
    }
    if snap.has_self_target_kind() {
        p.self_target_kind(snap.self_target_kind());
    }
    if snap.has_user_move_intent_seq() {
        p.user_move_intent_seq(snap.user_move_intent_seq());
    }
    if snap.has_chat_page_fingerprint() {
        p.chat_page_fingerprint(snap.chat_page_fingerprint());
    }
    if let Some(marks) = snap.local_attack_marks() {
        p.local_attack_marks(marks);
    }
    if snap.has_self_target_index() {
        p.self_target_index(snap.self_target_index());
    }
}

/// The side tabs, modal ids and chat flags of one post.
fn apply_modal_state(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if snap.has_side_tab() {
        p.side_tab(snap.side_tab());
    }
    if snap.has_main_modal_id() {
        p.main_modal_id(snap.main_modal_id());
    }
    if snap.has_chat_modal_id() {
        p.chat_modal_id(snap.chat_modal_id());
    }
    if snap.has_side_modal_id() {
        p.side_modal_id(snap.side_modal_id().unwrap_or(-1));
    }
    if snap.has_chat_open() {
        p.chat_open(snap.chat_open());
    }
    if snap.has_chat_continue() {
        p.chat_continue(snap.chat_continue());
    }
    if snap.has_count_dialog_open() {
        p.count_dialog_open(snap.count_dialog_open());
    }
    if snap.has_inv_size() {
        p.inv_size(snap.inv_size());
    }
}

/// The bank session pages and their generations.
fn apply_bank_state(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if snap.has_bank_open() {
        p.bank_open(snap.bank_open());
    }
    if snap.has_bank_loaded() {
        p.bank_loaded(snap.bank_loaded());
    }
    if snap.has_inv_ready() {
        p.inv_ready(snap.inv_ready());
    }
    if snap.has_bank_side_ready() {
        p.bank_side_ready(snap.bank_side_ready());
    }
    if snap.has_bank_generation() {
        p.bank_generation(snap.bank_generation());
    }
    if snap.has_bank_snapshot_generation() {
        p.bank_snapshot_generation(snap.bank_snapshot_generation());
    }
    if snap.has_bank_op_result_seq() {
        p.bank_op_result_seq(snap.bank_op_result_seq());
    }
    if snap.has_bank_op_result() {
        p.bank_op_result(snap.bank_op_result());
    }
}

/// The withdraw-X result and trade and shop flags of one post.
fn apply_trade_state(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if snap.has_withdraw_x_result_seq() {
        p.withdraw_x_result_seq(snap.withdraw_x_result_seq());
    }
    if snap.has_withdraw_x_result() {
        p.withdraw_x_result(snap.withdraw_x_result());
    }
    if snap.has_trade_offer_open() {
        p.trade_offer_open(snap.trade_offer_open());
    }
    if snap.has_trade_confirm_open() {
        p.trade_confirm_open(snap.trade_confirm_open());
    }
    if let Some(partner) = snap.trade_partner() {
        p.trade_partner(partner.to_string());
    }
    if let Some(name) = snap.my_name() {
        p.my_name(name.to_string());
    }
    if snap.has_trade_accept_id() {
        p.trade_accept_id(snap.trade_accept_id());
    }
    if snap.has_trade_decline_id() {
        p.trade_decline_id(snap.trade_decline_id());
    }
    if snap.has_shop_open() {
        p.shop_open(snap.shop_open());
    }
}

/// The backpack, worn equipment and bank item tables.
fn apply_inventories(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_inv() {
        p.inv(read_items(snap.inv(), strings));
    }
    if snap.has_equipment() {
        p.equipment(read_items(snap.equipment(), strings));
    }
    if snap.has_bank() {
        p.bank(read_items(snap.bank(), strings));
    }
    if snap.has_bank_side() {
        p.bank_side(read_items(snap.bank_side(), strings));
    }
}

/// The trade windows' item tables and the shop tables.
fn apply_trade_and_shop_items(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_trade_mine() {
        p.trade_mine(read_items(snap.trade_mine(), strings));
    }
    if snap.has_trade_theirs() {
        p.trade_theirs(read_items(snap.trade_theirs(), strings));
    }
    if snap.has_trade_side() {
        p.trade_side(read_items(snap.trade_side(), strings));
    }
    if snap.has_shop_stock() {
        p.shop_stock(read_items(snap.shop_stock(), strings));
    }
    if snap.has_shop_player_available() {
        p.shop_player(
            snap.shop_player_available()
                .then(|| read_items(snap.shop_player(), strings)),
        );
    }
    if snap.has_main_make_available() {
        p.main_make(
            snap.main_make_available()
                .then(|| read_items(snap.main_make(), strings)),
        );
    }
}

/// The NPC, scene location, ground item, player and projectile tables.
fn apply_world_tables(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_npcs() {
        p.npcs(npc_rows(snap, strings));
    }
    if snap.has_locs() {
        p.locs(read_places(snap.locs(), strings));
    }
    if snap.has_ground() {
        p.ground(read_places(snap.ground(), strings));
    }
    if snap.has_players() {
        p.players(player_rows(snap, strings));
    }
    if snap.projectiles().is_some() {
        p.projectiles(projectile_rows(snap));
    }
}

/// The skill, spell-button, varp and combat side-tab tables.
fn apply_skill_tables(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_stats() {
        p.stats(Skills::read(snap.stats()));
    }
    if snap.has_combat_styles() {
        p.combat_styles(read_buttons(snap.combat_styles(), strings));
    }
    if snap.has_spell_buttons() {
        p.spell_buttons(read_buttons(snap.spell_buttons(), strings));
    }
    if snap.has_varps() {
        p.varps(varp_rows(snap));
    }
    if snap.has_side_tab_ifaces() {
        p.combat_tab_root(combat_tab_root(snap));
    }
}

/// The chat text, option and line pages.
fn apply_chat(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_chat_text() {
        p.chat_text(strings.text(snap.chat_text().unwrap_or_default()));
    }
    if snap.has_chat_options() {
        // Empty texts stay: the 1-based answer index is the posted slot.
        p.chat_options(chat_option_texts(snap));
        p.chat_option_ids(chat_option_ids(snap));
    }
    if snap.has_chat_lines() {
        p.chat_lines(chat_line_rows(snap));
    }
}

/// Make products, bank booths and bank approaches.
fn apply_booths(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_make_products() {
        p.make_products(make_product_rows(snap));
    }
    if snap.has_banks() {
        p.has_booth_stands(booth_stands(snap));
    }
    if let Some(booth) = snap.nearest_booth() {
        p.nearest_booth(NearestBooth {
            tile: Tile {
                x: booth.x(),
                z: booth.z(),
                level: booth.level(),
            },
            id: booth.id(),
            name: booth
                .name()
                .filter(|name| !name.is_empty())
                .map(|name| strings.text(name)),
            op: booth
                .op()
                .filter(|op| !op.is_empty())
                .map(|op| strings.text(op)),
        });
    }
    if snap.has_bank_approaches() {
        p.bank_approaches(bank_approach_rows(snap));
    }
}

/// The bank selection, the modal texts and the widget table.
fn apply_selection(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if let Some(result) = snap.bank_selection() {
        p.bank_selection(result);
    }
    if let Some(pair) = snap.main_modal_texts() {
        p.main_modal_texts(ModalTexts {
            root: pair.root(),
            texts: pair
                .texts()
                .into_iter()
                .flat_map(|texts| texts.iter())
                .map(str::to_string)
                .collect(),
        });
    }
    if snap.has_widgets() {
        p.widgets(widget_rows(snap, strings));
    }
}

/// The quest tab of one post.
fn apply_quests(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if let Some(tab) = quest_tab(snap, strings) {
        p.quest_statuses(tab);
    }
}

/// The collision table of one post.
fn apply_collision(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if let Some(c) = snap.collision() {
        p.collision(CollisionQuery {
            available: c.available(),
            base_x: c.base_x(),
            base_z: c.base_z(),
            level: c.level(),
            width: c.width(),
            height: c.height(),
            flags: c
                .flags()
                .into_iter()
                .flat_map(|flags| flags.iter())
                .collect(),
        });
    }
}

/// The reach table of one post.
fn apply_reach(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if let Some(r) = snap.reach() {
        p.reach(Reach {
            available: r.available(),
            base_x: r.base_x(),
            base_z: r.base_z(),
            level: r.level(),
            width: r.width(),
            height: r.height(),
            walkable: r
                .walkable()
                .into_iter()
                .flat_map(|values| values.iter())
                .collect(),
            step: r
                .step()
                .into_iter()
                .flat_map(|values| values.iter())
                .collect(),
            canlight: r
                .canlight()
                .into_iter()
                .flat_map(|values| values.iter())
                .collect(),
        });
    }
}

/// The puzzle board page of one post.
fn apply_puzzle(p: &mut Post<'_>, snap: &Snapshot<'_>) {
    if snap.has_puzzle_board() {
        let board = snap.puzzle_board();
        p.puzzle_board(PuzzlePage {
            component_id: board.as_ref().map(|b| b.component_id()).unwrap_or(-1),
            size: board.as_ref().map(|b| b.size()).unwrap_or(0),
            items: board
                .and_then(|board| board.items())
                .into_iter()
                .flat_map(|rows| rows.iter())
                .map(|row| PuzzlePiece {
                    slot: row.slot(),
                    id: row.id(),
                })
                .collect(),
            generation: snap.puzzle_board_generation(),
        });
    }
}

/// The walk-missing carry table, the door crossing, the API progress page and
/// the walk outcome of one post.
fn apply_walk(p: &mut Post<'_>, snap: &Snapshot<'_>, strings: &mut Interner) {
    if snap.has_walk_missing_carry() {
        p.walk_missing_carry(carry_rows(snap, strings));
    }
    if let Some(crossing) = snap.door_crossing() {
        p.door_crossing(DoorCrossingRow::read(&crossing, strings));
    }
    if let Some(page) = snap.api_progress().and_then(read_api_progress) {
        p.api_progress(page);
    }
    if snap.has_walk_outcome_seq() {
        p.walk_outcome(walk_outcome_row(snap));
        p.walk_outcome_cancel_reason(snap.walk_outcome_cancel_reason());
    }
}

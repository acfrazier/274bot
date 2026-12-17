use super::*;

#[path = "pair_flax/episode.rs"]
mod episode;
#[path = "pair_flax/observe.rs"]
mod observe;
#[path = "pair_flax/witness.rs"]
mod witness;

pub use witness::FlaxPairWitness;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlaxRole {
    Runner,
    Spinner,
}
pub fn flax_operation_gates() -> &'static [OperationGate] {
    &[
        OperationGate {
            source: "FlaxRunner.ts Runner/Spinner handoff",
            call: "Trade.request(playerName)",
            host_shape: "{ op: 'player', name, action: 'Trade' }",
            kind: GateKind::Mapped,
            owner: "this fixture observes; runtime already maps player Trade",
        },
        OperationGate {
            source: "FlaxRunner.ts driveActivePartnerTrade",
            call: "driveActivePartnerTrade({role, productNamesToOffer:['Flax']})",
            host_shape:
                "host-owned driver over Trade.active/offer/accept/decline; JS projects callbacks",
            kind: GateKind::Mapped,
            owner: "native 156; harness must not click Trade",
        },
        OperationGate {
            source: "FlaxRunner.ts Spinner conversion",
            call: "ChatDialog.makeX('Flax', flaxCount())",
            host_shape: "posted Make-X qty -1; do not guess comId",
            kind: GateKind::Mapped,
            owner: "Make-X t_4b04cb5f; full cycle LIVE is root-owned",
        },
        OperationGate {
            source: "FlaxRunner.ts Spinner bank",
            call: "Bank.depositInventory at Seers stand (2725,3493,0)",
            host_shape: "existing Bank.depositInventory",
            kind: GateKind::Mapped,
            owner: "this fixture; first flax pack is pick, not restock",
        },
        OperationGate {
            source: "FlaxRunner.ts Runner pick",
            call: "pick flax 1779 at (2741,3444,0)",
            host_shape: "existing loc pick; empty pack at Start",
            kind: GateKind::Mapped,
            owner: "this fixture; seeded 1779/1777 cannot qualify",
        },
        OperationGate {
            source: "FlaxRunner.ts towardDest / isOpenableObstacle / FlaxAIO",
            call: "unused stubs / one-actor pick+spin",
            host_shape: "n/a",
            kind: GateKind::UnusedByCase,
            owner: "ancillary stubs stay stubs; FlaxAIO is a different card",
        },
    ]
}
pub fn flax_prepared_current(
    role: FlaxRole,
    expected_player: &str,
    observation: &FlaxObservation,
) -> Result<(), String> {
    baseline_attached_to_account(
        expected_player,
        BaselineAttachment {
            ingame: observation.ingame,
            scene_state: observation.scene_state,
            inventory_tab_available: observation.inventory_tab_available,
            player: observation.player.as_deref(),
        },
        observation,
    )?;
    baseline_stock_clear(observation)?;
    baseline_position(role, observation)
}

/// The fields of a Start baseline that prove it is attached to the fresh account.
pub(super) struct BaselineAttachment<'a> {
    pub(super) ingame: bool,
    pub(super) scene_state: i32,
    pub(super) inventory_tab_available: bool,
    pub(super) player: Option<&'a str>,
}

/// The baseline is attached to scene 2 and belongs to the fresh account; the
/// refusal names the whole `observation`.
pub(super) fn baseline_attached_to_account(
    expected_player: &str,
    attachment: BaselineAttachment<'_>,
    observation: &dyn std::fmt::Debug,
) -> Result<(), String> {
    if !attachment.ingame || attachment.scene_state != 2 {
        return Err(format!(
            "Start baseline is not attached ingame scene2: {observation:?}"
        ));
    }
    if !attachment.inventory_tab_available {
        return Err("Start baseline inventory tab is not bound after relog".into());
    }
    let player = attachment
        .player
        .ok_or_else(|| "Start baseline has no local player".to_string())?;
    if !account_identity_eq(player, expected_player) {
        return Err(format!(
            "Start baseline player {player:?} is not fresh account {expected_player:?}"
        ));
    }
    Ok(())
}

/// The baseline holds no flax, bow string, trade window or open bank.
fn baseline_stock_clear(observation: &FlaxObservation) -> Result<(), String> {
    if observation.bow_string > 0 {
        return Err("Start baseline already has bow string 1777".into());
    }
    if observation.flax > 0 {
        return Err(
            "Start baseline already holds flax 1779; first pack must be picked after Start".into(),
        );
    }
    if observation.trade_active() {
        return Err("Start baseline already has a trade window".into());
    }
    if observation.bank_open {
        return Err("Start baseline still has an open bank".into());
    }
    Ok(())
}

/// The baseline stands where the role's first action starts.
fn baseline_position(role: FlaxRole, observation: &FlaxObservation) -> Result<(), String> {
    match role {
        FlaxRole::Runner => {
            if !near(observation.tile, FLAX_FIELD, 8) {
                return Err(format!(
                    "runner baseline is not at the flax field: {:?}",
                    observation.tile
                ));
            }
        }
        FlaxRole::Spinner => {
            if observation.crafting < 10 {
                return Err("spinner baseline Crafting must be at least 10".into());
            }
            if !near(observation.tile, FLAX_MEET, 8) && !near(observation.tile, FLAX_WHEEL, 8) {
                return Err(format!(
                    "spinner baseline is not at the meet/wheel house: {:?}",
                    observation.tile
                ));
            }
        }
    }
    Ok(())
}
pub fn flax_settings(
    schema: &[script::SettingDef],
    role: FlaxRole,
    partner: &str,
) -> Map<String, Value> {
    let mut bag = Map::new();
    bag.insert(
        "mode".into(),
        json!(match role {
            FlaxRole::Runner => "Runner",
            FlaxRole::Spinner => "Spinner",
        }),
    );
    bag.insert("partner".into(), json!(partner));
    bag.insert("minFlaxCapacity".into(), json!(FLAX_MIN_CAPACITY));
    script::merge_bag(schema, &bag, None)
}
#[derive(Debug, Clone, Default, Serialize)]
pub struct FlaxObservation {
    pub ingame: bool,
    pub scene_state: i32,
    pub inventory_tab_available: bool,
    pub player: Option<String>,
    pub tile: Option<(i32, i32, i32)>,
    pub tick: u32,
    pub crafting: i32,
    pub crafting_xp: i32,
    pub flax: i32,
    pub bow_string: i32,
    pub bank_open: bool,
    pub bank_loaded: bool,
    pub bank_session_generation: u64,
    pub bank_string: i32,
    pub trade_offer_open: bool,
    pub trade_confirm_open: bool,
    pub trade_partner: Option<String>,
    pub trade_accept_id: i32,
    pub trade_mine_flax: i32,
    pub trade_theirs_flax: i32,
    pub trade_interface_generation: u64,
    pub trade_modal_generation: u64,
    pub trade_inventory_generation: u64,
    pub trade_session_generation: u64,
    pub trade_my_offer_packet_generation: Option<u64>,
    pub trade_their_offer_packet_generation: Option<u64>,
    pub trade_my_offer_available: bool,
    pub trade_their_offer_available: bool,
    pub trade_my_offer_stopped: bool,
    pub trade_their_offer_stopped: bool,
}

impl FlaxObservation {
    pub fn from_snapshot(snapshot: &GameSnapshot) -> Self {
        let tile = snapshot.tile();
        let trade = snapshot.trade();
        Self {
            ingame: snapshot.ingame() && snapshot.attached(),
            scene_state: snapshot.scene_state(),
            inventory_tab_available: snapshot
                .side_tabs()
                .iter()
                .any(|tab| tab.index == 3 && tab.available),
            player: snapshot
                .local_player()
                .and_then(|local| local.player.actor.name.clone()),
            tile,
            tick: snapshot.tick(),
            crafting: stat(snapshot, "crafting").map(|row| row.base).unwrap_or(0),
            crafting_xp: stat(snapshot, "crafting").map(|row| row.xp).unwrap_or(0),
            flax: count_id(snapshot.inventory(), FLAX_ID),
            bow_string: count_id(snapshot.inventory(), BOW_STRING_ID),
            bank_open: snapshot.bank_component_id() >= 0,
            bank_loaded: snapshot.bank_loaded(),
            bank_session_generation: snapshot.bank_session_generation(),
            bank_string: count_id(snapshot.bank(), BOW_STRING_ID),
            trade_offer_open: trade.offer_open,
            trade_confirm_open: trade.confirm_open,
            trade_partner: trade.partner.clone(),
            trade_accept_id: trade.accept_component_id,
            trade_mine_flax: count_id(&trade.my_offer, FLAX_ID),
            trade_theirs_flax: count_id(&trade.their_offer, FLAX_ID),
            trade_interface_generation: trade.interface_generation,
            trade_modal_generation: trade.modal_generation,
            trade_inventory_generation: trade.inventory_generation,
            trade_session_generation: trade.session_generation,
            trade_my_offer_packet_generation: trade.my_offer_packet_generation,
            trade_their_offer_packet_generation: trade.their_offer_packet_generation,
            trade_my_offer_available: trade.my_offer_available,
            trade_their_offer_available: trade.their_offer_available,
            trade_my_offer_stopped: trade.my_offer_stopped,
            trade_their_offer_stopped: trade.their_offer_stopped,
        }
    }

    pub fn trade_active(&self) -> bool {
        self.trade_offer_open || self.trade_confirm_open
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlaxClaim {
    FirstFlaxTransfer,
    SpinBankSecondDelivery,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FlaxExchangeStage {
    Offer,
    Confirm,
    Transfer,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlaxSlotRecord {
    pub role: FlaxRole,
    pub account: String,
    pub expected_player: String,
    pub partner: String,
    pub settings: Map<String, Value>,
    pub baseline: FlaxObservation,
    pub latest: Option<FlaxObservation>,
    pub post_start: u32,
    pub mixed_identity: bool,
    pub identity_unverified: bool,
    pub session_mismatch: bool,
    pub saw_offer_with_partner: bool,
    pub saw_confirm_with_partner: bool,
    pub saw_wrong_partner: bool,
    pub transferred_out: i32,
    pub transferred_in: i32,
    pub partner_transfer_events: u32,
    pub exchange_outcomes: Vec<i32>,
    pub exchange_incomes: Vec<i32>,
    pub exchange_stage: FlaxExchangeStage,
    pub local_offer_sequence: u64,
    pub active_episode_id: Option<u64>,
    pub episode_qty: i32,
    pub episode_offer_qty: i32,
    pub episode_offer_my_inventory_floor: Option<u64>,
    pub episode_offer_their_inventory_floor: Option<u64>,
    pub episode_offer_my_inventory_generation: Option<u64>,
    pub episode_offer_their_inventory_generation: Option<u64>,
    pub episode_offer_modal_generation: Option<u64>,
    pub episode_offer_tick: Option<u32>,
    pub episode_offer_accept_id: Option<i32>,
    pub episode_flax_after_offer: Option<i32>,
    pub confirm_gap_tick: Option<u32>,
    pub transfer_close_tick: Option<u32>,
    pub second_delivery_before_bank_return: bool,
    pub second_delivery_after_bank_return: bool,
    pub saw_bank_open_loaded: bool,
    pub saw_bank_at_seers: bool,
    pub physical_string_deposit_observed: bool,
    pub bank_deposit_unlinked_to_first_transfer: bool,
    pub deposited_strings: bool,
    pub returned_to_meet: bool,
    pub string_from_script: i32,
    pub xp_from_script: i32,
    pub spin_events: u32,
}

impl FlaxSlotRecord {
    pub fn new(
        role: FlaxRole,
        account: String,
        expected_player: String,
        partner: String,
        settings: Map<String, Value>,
        baseline: FlaxObservation,
    ) -> Self {
        Self {
            role,
            account,
            expected_player,
            partner,
            settings,
            baseline,
            latest: None,
            post_start: 0,
            mixed_identity: false,
            identity_unverified: false,
            session_mismatch: false,
            saw_offer_with_partner: false,
            saw_confirm_with_partner: false,
            saw_wrong_partner: false,
            transferred_out: 0,
            transferred_in: 0,
            partner_transfer_events: 0,
            exchange_outcomes: Vec::new(),
            exchange_incomes: Vec::new(),
            exchange_stage: FlaxExchangeStage::Offer,
            local_offer_sequence: 0,
            active_episode_id: None,
            episode_qty: 0,
            episode_offer_qty: 0,
            episode_offer_my_inventory_floor: None,
            episode_offer_their_inventory_floor: None,
            episode_offer_my_inventory_generation: None,
            episode_offer_their_inventory_generation: None,
            episode_offer_modal_generation: None,
            episode_offer_tick: None,
            episode_offer_accept_id: None,
            episode_flax_after_offer: None,
            confirm_gap_tick: None,
            transfer_close_tick: None,
            second_delivery_before_bank_return: false,
            second_delivery_after_bank_return: false,
            saw_bank_open_loaded: false,
            saw_bank_at_seers: false,
            physical_string_deposit_observed: false,
            bank_deposit_unlinked_to_first_transfer: false,
            deposited_strings: false,
            returned_to_meet: false,
            string_from_script: 0,
            xp_from_script: 0,
            spin_events: 0,
        }
    }
}

fn debug_trade_edge_flax(
    actor: &str,
    previous: &Option<FlaxObservation>,
    observation: &FlaxObservation,
    stage_before: FlaxExchangeStage,
    stage_after: FlaxExchangeStage,
) {
    if std::env::var_os("BOT_DEBUG").is_none() {
        return;
    }
    let changed = previous.as_ref().is_none_or(|prev| {
        prev.trade_offer_open != observation.trade_offer_open
            || prev.trade_confirm_open != observation.trade_confirm_open
            || prev.trade_partner != observation.trade_partner
            || prev.trade_accept_id != observation.trade_accept_id
            || prev.trade_modal_generation != observation.trade_modal_generation
            || prev.trade_my_offer_packet_generation != observation.trade_my_offer_packet_generation
            || prev.trade_their_offer_packet_generation
                != observation.trade_their_offer_packet_generation
            || prev.trade_my_offer_available != observation.trade_my_offer_available
            || prev.trade_their_offer_available != observation.trade_their_offer_available
            || prev.trade_my_offer_stopped != observation.trade_my_offer_stopped
            || prev.trade_their_offer_stopped != observation.trade_their_offer_stopped
            || prev.trade_mine_flax != observation.trade_mine_flax
            || prev.trade_theirs_flax != observation.trade_theirs_flax
            || stage_before != stage_after
    });
    if changed {
        api::host_log!(
            stderr;
            api::hostlog::Category::InteractTrace,
            api::hostlog::Level::Info,
            "PAIR_TRADE_EDGE actor={actor} tick={} offer={} confirm={} partner={} accept_id={} modal_gen={} inv_gen={} my_gen={:?} their_gen={:?} my_available={} their_available={} my_stopped={} their_stopped={} offer_mine={} offer_theirs={} held_flax={} held_string={} stage={stage_before:?}->{stage_after:?}",
            observation.tick,
            observation.trade_offer_open,
            observation.trade_confirm_open,
            observation.trade_partner.as_deref().unwrap_or("<none>"),
            observation.trade_accept_id,
            observation.trade_modal_generation,
            observation.trade_inventory_generation,
            observation.trade_my_offer_packet_generation,
            observation.trade_their_offer_packet_generation,
            observation.trade_my_offer_available,
            observation.trade_their_offer_available,
            observation.trade_my_offer_stopped,
            observation.trade_their_offer_stopped,
            observation.trade_mine_flax,
            observation.trade_theirs_flax,
            observation.flax,
            observation.bow_string,
        );
    }
}

/// Whether a named trade partner other than the expected counterpart is in an
/// active trade, which marks the slot as a wrong-partner trade.
pub(super) fn names_wrong_partner(
    trade_active: bool,
    partner: Option<&str>,
    expected: &str,
) -> bool {
    trade_active
        && partner
            .is_some_and(|partner| !partner.is_empty() && !account_identity_eq(partner, expected))
}

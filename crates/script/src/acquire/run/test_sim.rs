//! Deterministic simulation harness for multi-step `AcquireRun` + `DagExecutor` tests.

use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use api::bank_memory::{BankMemory, Origin};
use api::named_banks::NamedBank;
use api::obj_names::ItemDefView;
use api::quest_progress::EvidenceStamp;
use api::selected::{ClientRevision, RunKey};
use api::service_pick::RouteCost;
use api::snapshot::{
    ActorView, CollisionFlags, GameSnapshot, GroundItemView, ItemActionFamily, ItemContainer,
    ItemView, LocLayer, LocView, LocalPlayerView, MakeButtonView, MakeProductView, NpcView,
    PlayerView, SceneView, ShopView, WorldStateView, WorldTile,
};

use crate::acquire::run::AcquireRun;
use crate::acquire::test_fixture::{
    fixture_world, FixtureWorld, ANTIPOISON4, ANVIL_LOC, BANK_BOOTH_LOC, BREAD, BRONZE_PICKAXE,
    COAL, COAL_ROCK_LOC, COINS, FURNACE_LOC, HAMMER, IRON_BAR, IRON_ORE, IRON_ROCK_LOC, NAILS,
    RAW_LOBSTER, SHOPKEEPER_NPC, STEEL_BAR,
};
use crate::acquire::{
    AcquireOutcome, AcquirePlan, AcquireReceipt, AcquireRequest, BankChoice, BankStage, CloseBank,
    CoinPolicy, FetchOptions, Need, NeedKind, OpenGate, Presence, SourceSet, VendorChoice,
};
use crate::interact::InteractReq;
use crate::native::ledger::Ledger;
use crate::native::{
    with_test_tick, ActionError, AllowWalkDanger, HostEffect, HostFrame, InteractionReceipt,
    NativeOutput, ScriptStatus, WalkEnd, WalkOptions, WalkReceipt,
};
use crate::native_bank::{
    AccessKind, BankPickOutcome, BankPickReceipt, BankStandAccess, PickKind, SelectedBank,
    ServicePickOutcome, ServicePickReceipt,
};
use crate::CompiledTick;

struct NullOutput;

impl NativeOutput for NullOutput {
    fn status(&mut self, _status: ScriptStatus) {}
    fn paint(&mut self, _paint: Arc<crate::paint::ScriptPaint>) {}
    fn log(&mut self, _level: api::hostlog::Level, _message: &str) {}
    fn settings_applied(&mut self, _revision: u64) {}
}

#[derive(Default)]
pub(super) struct DriveState {
    chat_make: Option<i32>,
    count_open: bool,
    pending_smelt: Option<i32>,
    anvil_open: bool,
    depleted_rock: Option<i32>,
}

pub(super) struct SimWorld {
    pub fw: FixtureWorld,
    snap: GameSnapshot,
    run_key: RunKey,
    tick: u64,
    here: WorldTile,
    pack: Vec<(i32, i32)>,
    bank: Vec<(i32, i32)>,
    bank_open: bool,
    bank_generation: u64,
    shop_open: bool,
    shop_closes: u64,
    pub smelt_evaporate_passes_left: u8,
    pub smelt_evaporate_reload_once: u8,
    pub smelt_partial_first_pass: bool,
    pub hide_anvil_loc: bool,
    pub hide_iron_rock: bool,
    pub saw_transfer_in_flight: bool,
    pub iron_mined: u32,
    pub coal_mined: u32,
    pub walk_arrivals: Vec<(WorldTile, nav_planner::contract::ArrivalKind)>,
    pub blocked_walk_targets: Vec<WorldTile>,
    pub ground_items: Vec<(i32, WorldTile)>,
    last_effect: String,
    ledger: Option<Box<Ledger>>,
}

impl SimWorld {
    pub(super) fn new(bank: &[(i32, i32)], pack: &[(i32, i32)]) -> Self {
        Self {
            fw: fixture_world(),
            snap: GameSnapshot::new(),
            run_key: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 10,
            here: WorldTile::new(3185, 3436, 0),
            pack: pack.to_vec(),
            bank: bank.to_vec(),
            bank_open: false,
            bank_generation: 0,
            shop_open: false,
            shop_closes: 0,
            smelt_evaporate_passes_left: 0,
            smelt_evaporate_reload_once: 0,
            smelt_partial_first_pass: false,
            hide_anvil_loc: false,
            hide_iron_rock: false,
            saw_transfer_in_flight: false,
            iron_mined: 0,
            coal_mined: 0,
            walk_arrivals: Vec::new(),
            blocked_walk_targets: Vec::new(),
            ground_items: Vec::new(),
            last_effect: String::new(),
            ledger: None,
        }
    }

    pub(super) fn evidence(&self) -> EvidenceStamp {
        EvidenceStamp {
            run: self.run_key,
            tick: self.tick,
            sequence: self.tick,
        }
    }

    pub(super) fn held_count(&self, id: i32) -> i32 {
        self.pack
            .iter()
            .filter(|(item, _)| *item == id)
            .map(|(_, c)| *c)
            .sum()
    }

    pub(super) fn bank_memory(&self) -> BankMemory {
        BankMemory::seeded(&self.bank, Origin::Session)
    }

    fn add_pack(&mut self, id: i32, delta: i32) {
        if delta <= 0 {
            return;
        }
        let stackable = self
            .fw
            .data
            .item_by_id(id)
            .is_some_and(|item| item.stackable);
        if stackable {
            if let Some((_, count)) = self.pack.iter_mut().find(|(item, _)| *item == id) {
                *count += delta;
                return;
            }
            self.pack.push((id, delta));
        } else {
            for _ in 0..delta {
                self.pack.push((id, 1));
            }
        }
    }

    fn remove_pack(&mut self, id: i32, mut qty: i32) {
        self.pack.retain_mut(|(item, count)| {
            if *item != id || qty <= 0 {
                return true;
            }
            let take = (*count).min(qty);
            *count -= take;
            qty -= take;
            *count > 0
        });
    }

    fn add_bank(&mut self, id: i32, delta: i32) {
        if delta <= 0 {
            return;
        }
        if let Some((_, count)) = self.bank.iter_mut().find(|(item, _)| *item == id) {
            *count += delta;
        } else {
            self.bank.push((id, delta));
        }
    }

    fn remove_bank(&mut self, id: i32, qty: i32) -> i32 {
        let Some(pos) = self.bank.iter().position(|(item, _)| *item == id) else {
            return 0;
        };
        let take = self.bank[pos].1.min(qty);
        self.bank[pos].1 -= take;
        if self.bank[pos].1 <= 0 {
            self.bank.remove(pos);
        }
        take
    }

    pub(super) fn snapshot(
        &mut self,
        stats: &[api::snapshot::StatView],
        ui: &DriveState,
    ) -> &GameSnapshot {
        self.snap.seed_ingame(2);
        self.snap.seed_tick(self.tick as u32);
        self.snap.seed_tile(self.here);
        let base_x = (self.here.x - 48).max(0);
        let base_z = (self.here.z - 48).max(0);
        self.snap.seed_world(WorldStateView {
            map_base_x: base_x,
            map_base_z: base_z,
            level: 0,
            members: true,
            multi_combat: false,
            player_count: 1,
            npc_count: 1,
            cycle: (self.tick * 30) as i32,
        });
        self.snap.seed_scene(SceneView {
            available: true,
            base_x,
            base_z,
            level: 0,
            width: 104,
            height: 104,
            collision_flags: CollisionFlags::from(vec![0; 104 * 104]),
        });
        self.snap.seed_local_player(local_player(self.here));
        self.snap.seed_stats(stats.to_vec());
        let inv_rows = self.item_views(
            &self.pack,
            ItemContainer::Inventory,
            ItemActionFamily::Held,
            3214,
        );
        self.snap.seed_inventory(inv_rows, 28);
        self.snap.seed_equipment(Vec::new());
        self.snap.seed_varps(vec![api::snapshot::VarpView {
            index: 115,
            value: 0,
        }]);
        self.snap
            .seed_transmission_ready(api::snapshot::TransmissionReadiness {
                inventory: true,
                bank_side: self.bank_open,
            });
        self.snap.seed_inventory_packet_generations(
            Some(self.tick),
            self.bank_open.then_some(self.tick),
        );
        if self.bank_open {
            let bank_rows = self.item_views(
                &self.bank,
                ItemContainer::Bank,
                ItemActionFamily::Component,
                5382,
            );
            let side_rows = self.item_views(
                &self.pack,
                ItemContainer::BankSide,
                ItemActionFamily::Component,
                5064,
            );
            self.snap
                .seed_bank_observation(5382, self.bank_generation, Some(bank_rows), side_rows);
        } else {
            self.snap
                .seed_bank_observation(-1, self.bank_generation, None, Vec::new());
        }
        let shop_view = self.shop_view();
        self.snap.seed_shop(shop_view);
        if let Some(product_id) = ui.chat_make {
            self.snap
                .seed_chat_modal(4429, vec!["What would you like to smelt?".into()]);
            let name = self.item_name(product_id);
            self.snap.seed_make_products(vec![MakeProductView {
                object_id: product_id,
                name,
                buttons: vec![
                    MakeButtonView {
                        quantity: 1,
                        component_id: 2401,
                    },
                    MakeButtonView {
                        quantity: 5,
                        component_id: 2402,
                    },
                    MakeButtonView {
                        quantity: 10,
                        component_id: 2403,
                    },
                    MakeButtonView {
                        quantity: -1,
                        component_id: 2404,
                    },
                ],
            }]);
        } else {
            self.snap.seed_chat_modal(-1, Vec::new());
            self.snap.seed_make_products(Vec::new());
        }
        if ui.anvil_open {
            let row = self.anvil_row(NAILS);
            self.snap.seed_main_make(vec![row]);
        } else {
            self.snap.seed_main_make(Vec::new());
        }
        self.snap.seed_count_dialog(ui.count_open);
        let locs = self.nearby_locs(ui.depleted_rock);
        let npcs = self.nearby_npcs();
        self.snap.seed_locs(locs);
        self.snap.seed_npcs(npcs);
        let ground_views: Vec<GroundItemView> = self
            .ground_items
            .iter()
            .map(|(id, tile)| {
                let def_row = self.fw.data.item_by_id(*id);
                let name = def_row
                    .and_then(|item| item.name.clone())
                    .unwrap_or_else(|| format!("item_{id}"));
                let dist = (tile.x - self.here.x)
                    .abs()
                    .max((tile.z - self.here.z).abs());
                GroundItemView {
                    def: ItemDefView {
                        id: *id,
                        name: Some(name),
                        stackable: def_row.is_some_and(|i| i.stackable),
                        members: def_row.is_some_and(|i| i.members),
                        base_value: def_row.map_or(1, |i| i.cost),
                        noted: false,
                        certificate_link: -1,
                        certificate_template: -1,
                    },
                    count: 1,
                    actions: vec![Some("Take".into())],
                    tile: *tile,
                    distance: dist,
                }
            })
            .collect();
        self.snap.seed_ground_items(ground_views);
        &self.snap
    }

    fn item_name(&self, id: i32) -> String {
        self.fw
            .data
            .item_by_id(id)
            .and_then(|i| i.name.clone())
            .unwrap_or_else(|| format!("item_{id}"))
    }

    fn item_views(
        &self,
        entries: &[(i32, i32)],
        container: ItemContainer,
        family: ItemActionFamily,
        component_id: i32,
    ) -> Vec<ItemView> {
        entries
            .iter()
            .enumerate()
            .map(|(slot, (id, count))| {
                let def_row = self.fw.data.item_by_id(*id);
                let actions = match container {
                    ItemContainer::Bank => vec![
                        Some("Withdraw 1".into()),
                        Some("Withdraw 5".into()),
                        Some("Withdraw 10".into()),
                        Some("Withdraw All".into()),
                        Some("Withdraw X".into()),
                    ],
                    ItemContainer::BankSide => vec![
                        Some("Deposit 1".into()),
                        Some("Deposit 5".into()),
                        Some("Deposit 10".into()),
                        Some("Deposit All".into()),
                        Some("Deposit X".into()),
                    ],
                    _ => vec![None, None, None, None, Some("Drop".into())],
                };
                ItemView {
                    def: ItemDefView {
                        id: *id,
                        name: Some(self.item_name(*id)),
                        stackable: def_row.is_some_and(|i| i.stackable),
                        members: def_row.is_some_and(|i| i.members),
                        base_value: def_row.map_or(1, |i| i.cost),
                        noted: false,
                        certificate_link: -1,
                        certificate_template: -1,
                    },
                    container,
                    action_family: family,
                    slot: slot as i32,
                    count: *count,
                    actions,
                    component_id,
                }
            })
            .collect()
    }

    fn shop_view(&self) -> ShopView {
        if !self.shop_open {
            return ShopView {
                open: false,
                server_closes: self.shop_closes,
                stock: Vec::new(),
                player: Vec::new(),
                player_available: false,
            };
        }
        let stock = [HAMMER, BRONZE_PICKAXE, BREAD, RAW_LOBSTER, ANTIPOISON4]
            .into_iter()
            .enumerate()
            .map(|(slot, id)| ItemView {
                def: ItemDefView {
                    id,
                    name: Some(self.item_name(id)),
                    stackable: false,
                    members: false,
                    base_value: 1,
                    noted: false,
                    certificate_link: -1,
                    certificate_template: -1,
                },
                container: ItemContainer::ShopStock,
                action_family: ItemActionFamily::Component,
                slot: slot as i32,
                count: 5,
                actions: vec![
                    Some("Value".into()),
                    Some("Buy 1".into()),
                    Some("Buy 5".into()),
                    Some("Buy 10".into()),
                    None,
                ],
                component_id: 3900,
            })
            .collect();
        ShopView {
            open: true,
            server_closes: self.shop_closes,
            stock,
            player: Vec::new(),
            player_available: true,
        }
    }

    fn anvil_row(&self, id: i32) -> ItemView {
        ItemView {
            def: ItemDefView {
                id,
                name: Some(self.item_name(id)),
                stackable: true,
                members: false,
                base_value: 2,
                noted: false,
                certificate_link: -1,
                certificate_template: -1,
            },
            container: ItemContainer::MainMake,
            action_family: ItemActionFamily::Component,
            slot: 0,
            count: 2,
            actions: vec![
                Some("Make".into()),
                Some("Make 5".into()),
                Some("Make 10".into()),
                None,
                None,
            ],
            component_id: 1123,
        }
    }

    fn nearby_locs(&self, depleted_rock: Option<i32>) -> Vec<LocView> {
        let mut out = vec![
            loc_view(
                BANK_BOOTH_LOC,
                "Bank booth",
                WorldTile::new(3186, 3436, 0),
                &["Use", "Use-quickly"],
            ),
            loc_view(
                FURNACE_LOC,
                "Furnace",
                WorldTile::new(self.here.x + 1, self.here.z, 0),
                &["Use", "Smelt"],
            ),
        ];
        if !self.hide_anvil_loc {
            out.push(loc_view(
                ANVIL_LOC,
                "Anvil",
                WorldTile::new(self.here.x + 1, self.here.z, 0),
                &["Smith"],
            ));
        }
        if !self.hide_iron_rock && depleted_rock != Some(IRON_ROCK_LOC) {
            out.push(loc_view(
                IRON_ROCK_LOC,
                "Rocks",
                WorldTile::new(3284, 3368, 0),
                &["Mine", "Prospect"],
            ));
        }
        if depleted_rock != Some(COAL_ROCK_LOC) {
            out.push(loc_view(
                COAL_ROCK_LOC,
                "Rocks",
                WorldTile::new(3286, 3368, 0),
                &["Mine", "Prospect"],
            ));
        }
        out
    }

    fn nearby_npcs(&self) -> Vec<NpcView> {
        let tile = WorldTile::new(self.here.x + 1, self.here.z, 0);
        vec![NpcView {
            index: 1,
            r#type: Some(SHOPKEEPER_NPC as usize),
            name: Some("Shop keeper".into()),
            actions: vec![
                Some("Talk-to".into()),
                Some("Trade".into()),
                None,
                None,
                None,
            ],
            tile,
            distance: 1,
            animation: -1,
            animation_frame: 0,
            pose_animation: -1,
            orientation: 0,
            target_orientation: 0,
            overhead_text: None,
            spot_animation: -1,
            spot_animation_stamp: 0,
            health: 0,
            total_health: 0,
            face_entity: -1,
            target: None,
            moving: false,
            running: false,
            in_combat: false,
            level: 0,
            size: 1,
            network: tile,
            x: 64,
            z: 64,
            yaw: 0,
        }]
    }

    pub(super) fn drive_to_completion(
        &mut self,
        request: AcquireRequest,
        initial_plan: AcquirePlan,
        stats: &[api::snapshot::StatView],
        max_ticks: usize,
    ) -> Result<AcquireReceipt, ActionError> {
        let mut output = NullOutput;
        let now = Instant::now();
        let mut ui = DriveState::default();
        let here0 = (self.here.x, self.here.z, self.here.level);
        let ev0 = self.evidence();
        let mem0 = self.bank_memory();
        let data = Arc::clone(&self.fw.data);
        let banks = Arc::clone(&self.fw.banks);
        self.snapshot(stats, &ui);
        let reach0 = {
            let scene_reach = api::query::SceneQuery::new(self.snap.scene(), Some(self.here));
            let flood = scene_reach.flood_reach();
            api::query::pack_reach_query(self.snap.scene(), flood.as_ref())
        };
        let mut run = with_test_tick(
            HostFrame::for_test(
                Some(here0),
                Some(&self.snap),
                None,
                CompiledTick {
                    selected: Some(&data),
                    bank_memory: Some(&mem0),
                    walk_danger: Some(&AllowWalkDanger),
                    reach: Some(&reach0),
                    ..CompiledTick::default()
                },
            ),
            (ev0, ClientRevision::R289),
            (Duration::ZERO, now),
            &mut self.ledger,
            &mut output,
            |tick| {
                tick.walk_danger = Some(&AllowWalkDanger);
                AcquireRun::new(request, initial_plan, &banks, &tick.cx)
            },
        );

        for step in 0..max_ticks {
            self.tick += 1;
            self.snapshot(stats, &ui);
            ui.depleted_rock = None;
            let here = (self.here.x, self.here.z, self.here.level);
            let ev = self.evidence();
            let mem = self.bank_memory();
            let reach_view = {
                let scene_reach = api::query::SceneQuery::new(self.snap.scene(), Some(self.here));
                let flood = scene_reach.flood_reach();
                api::query::pack_reach_query(self.snap.scene(), flood.as_ref())
            };
            let polled = with_test_tick(
                HostFrame::for_test(
                    Some(here),
                    Some(&self.snap),
                    None,
                    CompiledTick {
                        selected: Some(&data),
                        bank_memory: Some(&mem),
                        walk_danger: Some(&AllowWalkDanger),
                        reach: Some(&reach_view),
                        ..CompiledTick::default()
                    },
                ),
                (ev, ClientRevision::R289),
                (Duration::from_millis((step as u64) * 600), now),
                &mut self.ledger,
                &mut output,
                |tick| {
                    tick.walk_danger = Some(&AllowWalkDanger);
                    run.poll(tick, OpenGate::Open)
                },
            );
            match polled {
                Poll::Ready(Ok(AcquireOutcome::Done(receipt))) => return Ok(receipt),
                Poll::Ready(Ok(AcquireOutcome::ChildDue { .. })) => {
                    panic!("unexpected child due in self-sufficient DAG run")
                }
                Poll::Ready(Err(err)) => return Err(err),
                Poll::Pending => {
                    self.saw_transfer_in_flight |= run.transfer_in_flight();
                    self.settle_outbox(&mut ui);
                }
            }
        }
        panic!(
            "AcquireRun did not settle within {max_ticks} ticks; here={:?} pack={:?} bank={:?} bank_open={} shop_open={} last={}",
            self.here, self.pack, self.bank, self.bank_open, self.shop_open, self.last_effect
        );
    }

    fn settle_outbox(&mut self, ui: &mut DriveState) {
        let Some(mut ledger_box) = self.ledger.take() else {
            return;
        };
        let mut actions = std::mem::take(ledger_box.test_outbox_mut());
        for action in &mut actions {
            action.release_custody();
            let authority = action.authority();
            let request_id = action.request_id.get();
            let evidence = self.evidence();
            match &action.effect {
                HostEffect::BankPick(_) => {
                    self.last_effect = "BankPick".into();
                    let bank = NamedBank::new("Varrock West", WorldTile::new(3186, 3436, 0));
                    ledger_box.complete_bank_pick(
                        &authority,
                        BankPickReceipt {
                            request_id,
                            evidence,
                            outcome: BankPickOutcome::Selected(SelectedBank {
                                bank_index: 0,
                                access_tile: WorldTile::new(3185, 3436, 0),
                                kind: PickKind::Reachable,
                                access: Some(Arc::new(BankStandAccess {
                                    bank,
                                    stand_tile: WorldTile::new(3186, 3436, 0),
                                    kind: AccessKind::Booth,
                                    stand_op: 2,
                                    name: Some(Arc::from("Bank booth")),
                                    choose: None,
                                })),
                                assessment: None,
                            }),
                        },
                    );
                }
                HostEffect::ServicePick(_) => {
                    ledger_box.complete_service_pick(
                        &authority,
                        ServicePickReceipt {
                            request_id,
                            evidence,
                            outcome: ServicePickOutcome::Routed {
                                index: 0,
                                access_tile: WorldTile::new(3212, 3415, 0),
                                cost: RouteCost::from_ticks(2),
                                coins_spent: 0,
                                unjudged: 0,
                            },
                        },
                    );
                }
                HostEffect::Walk(walk_req) => {
                    self.last_effect = format!("Walk({:?})", walk_req.target);
                    self.walk_arrivals.push((walk_req.target, walk_req.arrival));
                    self.close_modals(ui);
                    let blocked = self.blocked_walk_targets.contains(&walk_req.target);
                    if !blocked {
                        self.here = walk_req.target;
                    }
                    ledger_box.walk = Some(WalkReceipt {
                        request_id,
                        evidence,
                        goal: None,
                        end: if blocked {
                            WalkEnd::NoPath
                        } else {
                            WalkEnd::Arrived
                        },
                        blocked: None,
                        detail: blocked.then(|| Arc::from("blocked by solid wall")),
                        refusal: None,
                        assessment: None,
                        prereq_allow: None,
                    });
                }
                HostEffect::Interaction(req) => {
                    self.last_effect = format!("Interaction({req:?})");
                    self.apply_interact(req, ui);
                    ledger_box.complete_interaction(
                        &authority,
                        InteractionReceipt {
                            request_id,
                            evidence,
                            accepted: true,
                            chat_since: 0,
                        },
                    );
                }
                _ => {}
            }
        }
        self.ledger = Some(ledger_box);
    }

    fn close_modals(&mut self, ui: &mut DriveState) {
        if self.shop_open {
            self.shop_open = false;
            self.shop_closes += 1;
        }
        self.bank_open = false;
        ui.chat_make = None;
        ui.anvil_open = false;
    }

    fn apply_interact(&mut self, req: &InteractReq, ui: &mut DriveState) {
        match req {
            InteractReq::Loc {
                id: Some(id),
                action,
                ..
            } => match *id {
                BANK_BOOTH_LOC => {
                    if !self.bank_open {
                        self.bank_generation += 1;
                    }
                    self.bank_open = true;
                }
                IRON_ROCK_LOC if action == "Mine" => {
                    self.iron_mined += 1;
                    self.add_pack(IRON_ORE, 1);
                    ui.depleted_rock = Some(IRON_ROCK_LOC);
                }
                COAL_ROCK_LOC if action == "Mine" => {
                    self.coal_mined += 1;
                    self.add_pack(COAL, 1);
                    ui.depleted_rock = Some(COAL_ROCK_LOC);
                }
                FURNACE_LOC => {
                    let product = if self.held_count(COAL) >= 2 && self.held_count(IRON_ORE) >= 1 {
                        STEEL_BAR
                    } else {
                        IRON_BAR
                    };
                    ui.chat_make = Some(product);
                }
                _ => {}
            },
            InteractReq::OpenStand { .. } => {
                if !self.bank_open {
                    self.bank_generation += 1;
                }
                self.bank_open = true;
            }
            InteractReq::Npc { action, .. } if action == "Trade" => {
                self.shop_open = true;
            }
            InteractReq::ShopButton { id, chunk, .. } => {
                let qty = (*chunk).max(1);
                self.remove_pack(COINS, qty);
                self.add_pack(*id, qty);
            }
            InteractReq::Close | InteractReq::CloseModal => self.close_modals(ui),
            InteractReq::InvButton {
                id,
                component,
                operation,
                ..
            } => {
                self.apply_inv_button(*id, *component, *operation);
            }
            InteractReq::Withdraw { name, action } => {
                let item_id = self
                    .fw
                    .data
                    .items()
                    .iter()
                    .find(|i| i.name.as_deref() == Some(name.as_str()))
                    .map(|i| i.id);
                if let Some(id) = item_id {
                    let qty = parse_transfer_qty(action);
                    let taken = self.remove_bank(id, qty);
                    self.add_pack(id, taken);
                }
            }
            InteractReq::WithdrawX {
                bank_item_id,
                count,
                ..
            } => {
                let taken = self.remove_bank(*bank_item_id, *count);
                self.add_pack(*bank_item_id, taken);
            }
            InteractReq::Deposit { id: Some(id), .. } => {
                let held = self.held_count(*id);
                self.remove_pack(*id, held);
                self.add_bank(*id, held);
                if *id == IRON_BAR && held > 0 && self.smelt_evaporate_reload_once > 0 {
                    self.smelt_evaporate_passes_left =
                        std::mem::take(&mut self.smelt_evaporate_reload_once);
                }
            }
            InteractReq::AnswerCount { value } => {
                ui.count_open = false;
                if let Some(product) = ui.pending_smelt.take() {
                    ui.chat_make = None;
                    self.run_smelt(product, *value);
                }
            }
            InteractReq::IfButton { component_id } => {
                if let Some(product) = ui.chat_make {
                    match *component_id {
                        2401 => {
                            ui.chat_make = None;
                            self.run_smelt(product, 1);
                        }
                        2402 => {
                            ui.chat_make = None;
                            self.run_smelt(product, 5);
                        }
                        2403 => {
                            ui.chat_make = None;
                            self.run_smelt(product, 10);
                        }
                        2404 => {
                            ui.count_open = true;
                            ui.pending_smelt = Some(product);
                        }
                        _ => {}
                    }
                }
            }
            InteractReq::UseOn {
                source_item_id: Some(STEEL_BAR),
                target_item_id: Some(ANVIL_LOC),
                ..
            } => {
                ui.anvil_open = true;
            }
            InteractReq::MakePanel {
                id: NAILS,
                operation,
                ..
            } => {
                let processes = op_qty(*operation);
                let avail = self.held_count(STEEL_BAR).min(processes);
                self.remove_pack(STEEL_BAR, avail);
                self.add_pack(NAILS, avail * 2);
                ui.anvil_open = false;
            }
            InteractReq::Obj {
                id: Some(id),
                x,
                z,
                level,
                ..
            } => {
                let tile = WorldTile::new(*x, *z, *level);
                if let Some(pos) = self
                    .ground_items
                    .iter()
                    .position(|(item_id, t)| item_id == id && *t == tile)
                {
                    self.ground_items.remove(pos);
                    self.add_pack(*id, 1);
                }
            }
            _ => {}
        }
    }

    fn apply_inv_button(&mut self, id: i32, component: i32, operation: i32) {
        let amount = match operation {
            1 => 1,
            2 => 5,
            3 => 10,
            4 => i32::MAX / 2,
            _ => 1,
        };
        if component == 5382 {
            let taken = self.remove_bank(id, amount);
            self.add_pack(id, taken);
        } else {
            let held = self.held_count(id).min(amount);
            self.remove_pack(id, held);
            self.add_bank(id, held);
            if id == IRON_BAR && held > 0 && self.smelt_evaporate_reload_once > 0 {
                self.smelt_evaporate_passes_left =
                    std::mem::take(&mut self.smelt_evaporate_reload_once);
            }
        }
    }

    fn run_smelt(&mut self, product: i32, requested: i32) {
        if product == STEEL_BAR {
            let runs = requested
                .min(self.held_count(IRON_ORE))
                .min(self.held_count(COAL) / 2);
            self.remove_pack(IRON_ORE, runs);
            self.remove_pack(COAL, runs * 2);
            self.add_pack(STEEL_BAR, runs);
            return;
        }
        let runs = requested.min(self.held_count(IRON_ORE));
        self.remove_pack(IRON_ORE, runs);
        if self.smelt_evaporate_passes_left > 0 {
            self.smelt_evaporate_passes_left -= 1;
            return;
        }
        if self.smelt_partial_first_pass {
            self.smelt_partial_first_pass = false;
            if runs > 0 {
                self.add_pack(IRON_BAR, 1);
            }
            return;
        }
        self.add_pack(IRON_BAR, runs);
    }
}

pub(super) fn self_sufficient_request(item: i32, name: &str, target: i32) -> AcquireRequest {
    let need = Need {
        item,
        name: Arc::from(name),
        target,
        minimum: target,
        presence: Presence::Carried,
        kind: NeedKind::Required,
        sources: SourceSet::SELF_SUFFICIENT,
        alternatives: Arc::from([]),
        fetch: FetchOptions::default(),
    };
    AcquireRequest {
        needs: Arc::from([need]),
        deposit: None,
        bank: BankChoice {
            bank: None,
            explicit: None,
            required: false,
        },
        stage: BankStage::Planned,
        partial_ok: false,
        close: CloseBank::Close,
        vendor: VendorChoice::Nearest,
        coins: CoinPolicy::ForPurchase {
            sources: SourceSet::PACK | SourceSet::BANK,
        },
        walk: WalkOptions::default(),
        required_after: EvidenceStamp {
            run: RunKey {
                slot: 1,
                run: 1,
                session: 1,
            },
            tick: 1,
            sequence: 1,
        },
    }
}

fn loc_view(id: i32, name: &str, tile: WorldTile, ops: &[&str]) -> LocView {
    let mut actions = vec![None; 5];
    for (i, op) in ops.iter().take(5).enumerate() {
        actions[i] = Some((*op).to_owned());
    }
    LocView {
        typecode: id,
        info: 0,
        id,
        name: Some(name.to_owned()),
        description: None,
        actions,
        tile,
        distance: 1,
        layer: LocLayer::Ground,
        shape: 10,
        angle: 0,
        width: 1,
        length: 1,
        footprint_width: 1,
        footprint_length: 1,
        block_walk: true,
        block_range: false,
        active: true,
        animation: -1,
        map_function: -1,
        map_scene: -1,
        force_approach: 0,
    }
}

fn local_player(tile: WorldTile) -> LocalPlayerView {
    LocalPlayerView {
        player: PlayerView {
            index: 0,
            actor: ActorView {
                name: Some("tester".into()),
                actions: Vec::new(),
                tile,
                distance: 0,
                animation: -1,
                animation_frame: 0,
                pose_animation: -1,
                orientation: 0,
                target_orientation: 0,
                overhead_text: None,
                spot_animation: -1,
                spot_animation_stamp: 0,
                health: 10,
                total_health: 10,
                face_entity: -1,
                target: None,
                moving: false,
                running: false,
                in_combat: false,
            },
            network: tile,
            combat_level: 3,
            skill_level: 0,
            headicons: 0,
            weapon: None,
        },
        energy: 100,
        weight: 0,
        animation_update: None,
    }
}

fn op_qty(operation: i32) -> i32 {
    match operation {
        1 => 1,
        2 => 5,
        3 => 10,
        _ => 1,
    }
}

fn parse_transfer_qty(option: &str) -> i32 {
    if option.contains("All") {
        i32::MAX / 2
    } else {
        option
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(1)
    }
}

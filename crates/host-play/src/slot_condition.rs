//! One slot-thread owner for the account's observed condition.
//!
//! Poison evidence is consumed only at PLAYER_INFO edges. NPC_INFO can
//! complete a proven line's source later in the same observation window.

use std::sync::Arc;

use api::condition::{
    BotCondition, ConditionError, Exposure, PoisonEvent, PoisonMemory, PoisonState, SessionMark,
};
use api::host_log;
use api::hostlog::{Category, Level};
use api::quest_progress::EvidenceStamp;
use api::snapshot::{GameSnapshot, SnapshotView};
use host::DrainResult;
use script::combat::frame::Frame;
use script::combat::tables::CombatTables;
use script::combat::threats::ThreatSet;

const POISON_LINE: &str = "You have been poisoned!";
const DRINK_LINE: &str = "You drink some of your antipoison potion.";
const FRUIT_LINE: &str = "You eat the fruit.";

/// Evidence retained from the edge, not from a later consumer's threat set.
struct PendingLatch {
    since: u16,
    hit_at_edge: bool,
}

#[derive(Clone, Copy)]
enum PendingFruit {
    None,
    Chat { tick: u16 },
    CountLoss { tick: u16 },
}

#[derive(Clone, Copy)]
enum PendingSuperDrink {
    None,
    Chat { observed_at: u16, origin: u16 },
    CountLoss { tick: u16 },
}

pub(crate) struct SlotCondition {
    fact: BotCondition,
    memory: PoisonMemory,
    tables: Option<Arc<CombatTables>>,
    inv_gen: Option<u64>,
    last_tick: u32,
    /// Tick of the PLAYER_INFO edge before the last one. A frame after an edge
    /// can still deliver that tick's count loss, so the fruit window keeps it.
    previous_edge_tick: u16,
    chat_seen: i32,
    chat_visible: i32,
    hit_seen: [i32; 4],
    latch: Option<PendingLatch>,
    pending_fruit: PendingFruit,
    pending_super_drink: PendingSuperDrink,
    q_unknown: u8,
    complete: bool,
    warned: u8,
    /// The combat XP total of the last complete frame (`combat_xp_total`).
    combat_xp: Option<i32>,
    /// A poison-capable item was worn in a complete frame since the last
    /// combat XP change (a hit in between may have used it).
    poison_worn: bool,
}

// Keep the slot-owned condition state within its established 200 B budget.
const _: () = assert!(std::mem::size_of::<SlotCondition>() <= 200);

impl Default for SlotCondition {
    fn default() -> Self {
        Self {
            fact: BotCondition::default(),
            memory: PoisonMemory::default(),
            tables: None,
            inv_gen: None,
            last_tick: 0,
            previous_edge_tick: 0,
            chat_seen: 0,
            chat_visible: 0,
            hit_seen: [-1; 4],
            latch: None,
            pending_fruit: PendingFruit::None,
            pending_super_drink: PendingSuperDrink::None,
            q_unknown: u8::MAX,
            complete: false,
            warned: 0,
            combat_xp: None,
            poison_worn: false,
        }
    }
}

impl SlotCondition {
    pub(crate) fn session_started(
        &mut self,
        tick: u32,
        chat_sequence: i32,
        tables: Option<(Arc<CombatTables>, u8)>,
    ) {
        *self = Self::default();
        self.last_tick = tick;
        // Ignore every pre-boundary line, including lines the old snapshot
        // had not rebuilt or consumed.
        self.chat_seen = chat_sequence;
        self.chat_visible = chat_sequence;
        self.fact.poison = self.memory.state;
        if let Some((tables, q)) = tables {
            self.tables = Some(tables);
            self.q_unknown = q;
        }
    }

    pub(crate) fn session_ended(&mut self) {
        self.fact.session = SessionMark::Boundary;
        self.complete = false;
        self.latch = None;
        self.pending_fruit = PendingFruit::None;
        self.previous_edge_tick = 0;
        self.pending_super_drink = PendingSuperDrink::None;
    }

    pub(crate) fn current(&self) -> Option<&BotCondition> {
        (self.complete && self.fact.session == SessionMark::Live).then_some(&self.fact)
    }

    pub(crate) fn published(&self) -> BotCondition {
        let mut fact = self.fact;
        if self.current().is_none() {
            fact.session = SessionMark::Boundary;
        }
        fact
    }

    pub(crate) fn unknown_pulse(&self) -> u8 {
        self.q_unknown
    }

    fn transition(&mut self, event: PoisonEvent) {
        self.memory = self.memory.transition(event);
    }

    // strange_fruit.rs2:6-12 removes the fruit and sends its line in one
    // server tick. The row has no p_delay (consume_effects.rs2:166-168,
    // consume_messages.dbrow:713-719). World.ts:1108-1116 sends PLAYER_INFO
    // before inventory. NetworkPlayer.ts:191-227 writes each packet at once.
    // A drain can hold multiple PLAYER_INFO packets, so pair signals from this
    // or the immediately previous observed edge, not by a fixed tick delta.
    // The line of tick T+1 can be read at the edge of tick T, and the count
    // loss of T+1 can arrive in a frame after PLAYER_INFO(T+1), so the window
    // follows PLAYER_INFO edges rather than the previous frame's tick.
    fn fruit_origin(
        &mut self,
        chat: bool,
        count_loss: bool,
        previous_edge_tick: u16,
        now: u16,
    ) -> Option<u16> {
        let pending = self.pending_fruit;
        let pending_tick = match pending {
            PendingFruit::None => None,
            PendingFruit::Chat { tick } | PendingFruit::CountLoss { tick } => Some(tick),
        };
        let pending = pending_tick
            .filter(|tick| *tick == previous_edge_tick || *tick == now)
            .map(|_| pending);
        if pending.is_none() {
            self.pending_fruit = PendingFruit::None;
        }

        match (pending, chat, count_loss) {
            (Some(PendingFruit::Chat { tick }), false, true)
            | (Some(PendingFruit::CountLoss { tick }), true, false) => {
                self.pending_fruit = PendingFruit::None;
                Some(tick)
            }
            (_, true, true) => {
                self.pending_fruit = PendingFruit::None;
                Some(now)
            }
            (_, true, false) => {
                self.pending_fruit = PendingFruit::Chat { tick: now };
                None
            }
            (_, false, true) => {
                self.pending_fruit = PendingFruit::CountLoss { tick: now };
                None
            }
            _ => None,
        }
    }

    fn super_drink_origin(
        &mut self,
        chat_origin: Option<u16>,
        count_loss: bool,
        previous_edge_tick: u16,
        now: u16,
    ) -> Option<u16> {
        let pending = match self.pending_super_drink {
            PendingSuperDrink::Chat {
                observed_at,
                origin,
            } if observed_at == previous_edge_tick || observed_at == now => {
                Some(PendingSuperDrink::Chat {
                    observed_at,
                    origin,
                })
            }
            PendingSuperDrink::CountLoss { tick } if tick == previous_edge_tick || tick == now => {
                Some(PendingSuperDrink::CountLoss { tick })
            }
            _ => None,
        };
        if pending.is_none() {
            self.pending_super_drink = PendingSuperDrink::None;
        }

        match (pending, chat_origin, count_loss) {
            (Some(PendingSuperDrink::Chat { origin, .. }), None, true) => {
                self.pending_super_drink = PendingSuperDrink::None;
                Some(origin)
            }
            (Some(PendingSuperDrink::CountLoss { tick }), Some(_), false) => {
                self.pending_super_drink = PendingSuperDrink::None;
                Some(tick)
            }
            (_, Some(origin), true) => {
                self.pending_super_drink = PendingSuperDrink::None;
                Some(origin)
            }
            (_, Some(origin), false) => {
                self.pending_super_drink = PendingSuperDrink::Chat {
                    observed_at: now,
                    origin,
                };
                None
            }
            (_, None, true) => {
                self.pending_super_drink = PendingSuperDrink::CountLoss { tick: now };
                None
            }
            _ => None,
        }
    }

    fn incomplete(&mut self, error: ConditionError) {
        self.complete = false;
        let bit = match error {
            ConditionError::NoLocalPlayer => 1,
            ConditionError::StatsUnavailable => 2,
            ConditionError::InventoryUnavailable => 4,
        };
        if self.warned & bit == 0 {
            self.warned |= bit;
            host_log!(
                Category::NavEvent,
                Level::Warn,
                "condition unavailable: {error}"
            );
        }
    }

    pub(crate) fn observe_frame(&mut self, snapshot: &GameSnapshot, drain: &DrainResult) {
        if !snapshot.ingame() {
            self.session_ended();
            return;
        }
        // Normal timers require canAccess(), which rejects main/chat modals
        // (Player.ts:821-831,951-959). Keep poison from expiring while blocked.
        let modal_open = snapshot.modals().main != -1 || snapshot.modals().chat != -1;
        if modal_open {
            // Preserve same-drain ordinary hits before TimerPaused advances last_mark.
            // The normal scan below still owns hit_seen and latch ordering.
            if drain.packet_delta != 0 && self.tables.is_some() && snapshot.local_player().is_some()
            {
                if let Some(marks) = snapshot.hitmarks() {
                    let tick = snapshot.tick() as u16;
                    for (slot, mark) in marks.marks.iter().enumerate() {
                        if mark.cycle <= marks.loop_cycle || mark.cycle == self.hit_seen[slot] {
                            continue;
                        }
                        if matches!(mark.kind, 0 | 1) {
                            self.transition(PoisonEvent::Hitmark {
                                kind: mark.kind.clamp(0, u16::MAX as i32) as u16,
                                value: mark.value.clamp(0, u8::MAX as i32) as u8,
                                tick,
                            });
                        }
                    }
                }
            }
            self.transition(PoisonEvent::TimerPaused {
                tick: snapshot.tick() as u16,
            });
        }
        if self.tables.is_none() {
            // Without selected content, zero food/cures would falsely mean
            // "none held". An unpublished fact keeps both summaries unknown.
            self.complete = false;
            return;
        }
        if snapshot.local_player().is_none() {
            self.incomplete(ConditionError::NoLocalPlayer);
            return;
        }
        let mut hp_rows = snapshot.stats().iter().filter(|stat| stat.index == 3);
        let Some(hp) = hp_rows.next() else {
            self.incomplete(ConditionError::StatsUnavailable);
            return;
        };
        if hp_rows.next().is_some()
            || !hp.used
            || u8::try_from(hp.effective).is_err()
            || u8::try_from(hp.base).is_err()
        {
            self.incomplete(ConditionError::StatsUnavailable);
            return;
        }
        if snapshot.inventory_size() <= 0 || snapshot.inventory_packet_generation().is_none() {
            self.incomplete(ConditionError::InventoryUnavailable);
            return;
        }
        let inv_gen = snapshot
            .inventory_packet_generation()
            .expect("validated inventory packet");
        let derived = if self.inv_gen != Some(inv_gen) {
            match script::survival::condition::derive(
                snapshot,
                self.tables.as_deref().expect("validated selected tables"),
            ) {
                Ok(derived) => Some(derived),
                Err(error) => {
                    self.incomplete(error);
                    return;
                }
            }
        } else {
            None
        };
        let tick = snapshot.tick();
        let previous_tick = self.last_tick as u16;
        let now = tick as u16;
        let k = tick.saturating_sub(self.last_tick);
        let prev_complete = self.complete;
        self.last_tick = tick;
        // The count loss of a tick can arrive in a frame after that tick's
        // PLAYER_INFO edge (World.ts:1108-1116 sends PLAYER_INFO before
        // inventory), and the fruit line of tick T+1 can be read at the edge of
        // tick T. On an edge the window pairs with the previous edge; later
        // frames at the same tick keep that edge as the window's other bound.
        let previous_edge_tick = if drain.packet_delta != 0 {
            self.previous_edge_tick = previous_tick;
            previous_tick
        } else {
            self.previous_edge_tick
        };
        let fruit_count_loss =
            derived.is_some_and(|fact| fact.cures.strange_fruit < self.fact.cures.strange_fruit);
        let super_antipoison_count_loss = derived
            .is_some_and(|fact| fact.cures.super_antipoison < self.fact.cures.super_antipoison);
        let mut drink_origin = None;
        let mut hits = [None; 4];
        let mut hit_at_edge = false;
        if let Some(origin) = self.fruit_origin(false, fruit_count_loss, previous_edge_tick, now) {
            // strange_fruit.rs2:10 sets %poison to min(%poison, -1). Its
            // negative timer proves that no future immunity fire can occur,
            // so the fruit earns zero lower-bound immunity credit.
            self.transition(PoisonEvent::ProvenFruit { origin });
            self.latch = None;
        }
        if drain.packet_delta != 0 {
            // Close only a latch opened by an earlier edge, before new evidence.
            if self.latch.take().is_some() {
                self.transition(PoisonEvent::LatchComplete { q: self.q_unknown });
            }
            if let Some(marks) = snapshot.hitmarks() {
                for (slot, mark) in marks.marks.iter().enumerate() {
                    if mark.cycle <= marks.loop_cycle || mark.cycle == self.hit_seen[slot] {
                        continue;
                    }
                    self.hit_seen[slot] = mark.cycle;
                    hit_at_edge |= matches!(mark.kind, 0 | 1);
                    hits[slot] = Some((mark.kind, mark.value));
                }
            }
            // The ring is newest first. Every new line has the same conservative
            // origin, but its oldest poison/drink ordering still matters.
            let previous_seen = self.chat_seen;
            for line in snapshot.chat_lines().iter().rev().filter(|line| {
                line.sequence > previous_seen && line.type_ == 0 && line.username.is_none()
            }) {
                if line.text == POISON_LINE {
                    if matches!(self.pending_fruit, PendingFruit::Chat { .. }) {
                        self.pending_fruit = PendingFruit::None;
                    }
                    self.transition(PoisonEvent::PoisonChat { tick: now });
                    let proven = line.sequence <= self.chat_visible || !drain.npc_rows_coherent;
                    let can_latch =
                        proven && k == 1 && prev_complete && self.tables.is_some() && hit_at_edge;
                    if can_latch && matches!(self.memory.state, PoisonState::Onset { .. }) {
                        self.latch = Some(PendingLatch {
                            since: now,
                            hit_at_edge,
                        });
                    } else {
                        self.transition(PoisonEvent::LatchComplete { q: self.q_unknown });
                    }
                } else if line.text == DRINK_LINE {
                    // anti_poison.rs2:5-19 shares one drink line across both families.
                    // Pair it with the super-dose loss when both observations arrive.
                    let origin = tick.saturating_sub(k.max(1).saturating_sub(1)) as u16;
                    drink_origin = Some(origin);
                    self.transition(PoisonEvent::ProvenDrink { origin });
                    self.latch = None;
                } else if line.text == FRUIT_LINE {
                    if let Some(origin) = self.fruit_origin(true, false, previous_edge_tick, now) {
                        // strange_fruit.rs2:10 sets %poison to min(%poison, -1).
                        // That negative timer proves no future immunity fire, so
                        // fruit grants zero lower-bound immunity credit.
                        self.transition(PoisonEvent::ProvenFruit { origin });
                        self.latch = None;
                    }
                }
            }
            self.chat_seen = snapshot
                .chat_lines()
                .first()
                .map_or(self.chat_seen, |line| line.sequence.max(self.chat_seen));
        }
        if let Some(origin) = self.super_drink_origin(
            drink_origin,
            super_antipoison_count_loss,
            previous_edge_tick,
            now,
        ) {
            self.transition(PoisonEvent::ProvenSuperDrink { origin });
        }
        if drain.packet_delta != 0 {
            // Kind 2 reveals the fire's value. A same-edge ordinary hit may
            // follow it server-side, so process it afterward and fail closed.
            for poison in [true, false] {
                for &(kind, value) in hits.iter().flatten() {
                    if (kind == 2) != poison {
                        continue;
                    }
                    self.transition(PoisonEvent::Hitmark {
                        kind: kind.clamp(0, u16::MAX as i32) as u16,
                        value: value.clamp(0, u8::MAX as i32) as u8,
                        tick: now,
                    });
                    if kind == 2 || kind >= 3 {
                        self.latch = None;
                    }
                }
            }
            self.transition(PoisonEvent::Tick { tick: now });
        }
        if drain.npc_rows_coherent {
            if let Some(latch) = self.latch.take() {
                let q = if latch.since == now && latch.hit_at_edge {
                    self.line_pulse(snapshot)
                } else {
                    self.q_unknown
                };
                self.transition(PoisonEvent::LatchComplete { q });
            }
        }
        if hp.effective <= 0 {
            self.transition(PoisonEvent::DeathObserved);
            self.fact.session = SessionMark::Dead;
        } else {
            self.transition(PoisonEvent::RespawnObserved);
            self.fact.session = SessionMark::Live;
        }
        self.fact.hp = hp.effective.clamp(0, u8::MAX as i32) as u8;
        self.fact.hp_max = hp.base.clamp(0, u8::MAX as i32) as u8;
        self.fact.hp_known = true;
        if let Some(derived) = derived {
            self.fact.food = derived.food;
            self.fact.cures = derived.cures;
            self.inv_gen = Some(inv_gen);
        }
        self.fact.poison = self.memory.state;
        self.fact.tick = tick;
        // A damaging hit always raises combat XP, so an unchanged total over
        // a window proves that none of this account's hits started in it. Two
        // clocks follow: the last XP change (queued hits), and the last one
        // at which a poison-capable weapon or ammunition was worn, or the
        // session's first frame when one is worn or carried (poison that an
        // earlier session started). A frame that cannot read the total
        // restarts both clocks, and the first complete frame of a session is
        // their floor. An XP change first seen with no equipment observed in
        // between arms the poison clock like an unreadable worn set, because
        // the hit may have used a poison-capable item. That holds after an
        // incomplete frame (`prev_complete` false) and across a gap of more
        // than one observed game tick (`k > 1`: coalesced updates, the
        // snapshot counts the player-info ticks and reads only the last
        // equipment). Between two consecutive ticks both frames bound the
        // equipment. `OwnActivity::clear` reads them.
        let combat_xp = script::combat::risk::combat_xp_total(snapshot.stats());
        let tables = self.tables.as_deref().expect("validated selected tables");
        // A worn set or poison facts that cannot be read count as worn.
        let worn = !snapshot.equipment_posted()
            || script::combat::risk::holds_poison_item(tables, snapshot.equipment())
                .unwrap_or(true);
        if self.fact.quiet_since.is_none() {
            let carried = script::combat::risk::holds_poison_item(tables, snapshot.inventory())
                .unwrap_or(true);
            if worn || carried {
                self.fact.poison_armed_at = Some(tick);
            }
            self.fact.quiet_since = Some(tick);
            self.poison_worn = worn;
        } else if combat_xp.is_none() || combat_xp != self.combat_xp {
            let equipment_unobserved = !prev_complete || k > 1;
            if combat_xp.is_none() || worn || self.poison_worn || equipment_unobserved {
                self.fact.poison_armed_at = Some(tick);
            }
            self.fact.quiet_since = Some(tick);
            self.poison_worn = worn;
        } else {
            self.poison_worn |= worn;
        }
        self.combat_xp = combat_xp;
        self.complete = true;
        self.chat_visible = snapshot
            .chat_lines()
            .first()
            .map_or(self.chat_visible, |line| line.sequence);
    }

    fn line_pulse(&self, snapshot: &GameSnapshot) -> u8 {
        let Some(tables) = self.tables.as_deref() else {
            return self.q_unknown;
        };
        let stamp = EvidenceStamp {
            run: api::selected::RunKey {
                slot: 0,
                run: 0,
                session: 0,
            },
            tick: u64::from(snapshot.tick()),
            sequence: u64::from(snapshot.tick()),
        };
        let Some(frame) = Frame::borrow(SnapshotView::new(Some(snapshot), stamp)) else {
            return self.q_unknown;
        };
        let mut threats = ThreatSet::default();
        threats.observe(&frame, tables, frame.tick);
        match script::survival::math::exposure(&threats, tables, frame.tick) {
            Exposure::Attributable { max_pulse } if max_pulse > 0 => max_pulse,
            Exposure::None | Exposure::Attributable { .. } | Exposure::Unknown => self.q_unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use api::condition::PoisonState;
    use api::selected::ClientRevision;
    use api::snapshot::{
        ActorView, ChatLineView, HitmarkView, HitmarksView, LocalPlayerView, PlayerView, StatView,
        WorldTile,
    };
    use client::client::{Client, ClientConfig, ClientPlayer};
    use std::sync::LazyLock;

    use super::*;

    static TABLES: LazyLock<Option<Arc<CombatTables>>> = LazyLock::new(|| {
        if !api::test_support::game_data_available() {
            return None;
        }
        let data = api::game_data::for_revision(ClientRevision::R289).expect("revision 289 data");
        Some(CombatTables::build(data).expect("combat tables"))
    });

    const LOGIN_TICK: u32 = 1_000;

    /// One slot's condition owner fed whole observed frames. A frame's drain
    /// comes from the host's own `Pump` over a real client's `PLAYER_INFO`
    /// generation.
    struct Rig {
        condition: SlotCondition,
        snapshot: GameSnapshot,
        client: Client,
        pump: host::Pump,
        tick: u32,
        cycle: i32,
    }

    impl Rig {
        /// A session that logged in at `LOGIN_TICK`; its first complete frame
        /// publishes the default Clear state.
        fn login(chat_sequence: i32) -> Option<Self> {
            let tables = TABLES.as_ref()?.clone();
            let mut condition = SlotCondition::default();
            condition.session_started(LOGIN_TICK, chat_sequence, Some((tables, 6)));
            let mut snapshot = GameSnapshot::new();
            snapshot.seed_ingame(2);
            snapshot.seed_local_player(local_player());
            snapshot.seed_stats(vec![StatView {
                index: 3,
                name: "Hitpoints".into(),
                effective: 40,
                base: 40,
                xp: 0,
                used: true,
            }]);
            snapshot.seed_inventory(Vec::new(), 28);
            snapshot.seed_inventory_packet_generations(Some(1), None);
            let mut client = Client::new(ClientConfig {
                host: "127.0.0.1".into(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: true,
            });
            client.ingame = true;
            client.local_player = Some(ClientPlayer::at(1, 1));
            let pump = host::Pump::from_gens(client.gens);
            let mut rig = Self {
                condition,
                snapshot,
                client,
                pump,
                tick: LOGIN_TICK,
                cycle: 0,
            };
            rig.observe(1, None, false);
            Some(rig)
        }

        /// One drain of `packets` PLAYER_INFO packets, as the host pumps it.
        fn observe(&mut self, packets: u32, mark: Option<(i32, i32)>, modal: bool) {
            self.client.gens.player_info += u64::from(packets);
            self.client.gens.npc_info += u64::from(packets);
            let drain = self.pump.drain_client(&self.client);
            assert_eq!(drain.packet_delta, u64::from(packets));
            assert!(drain.npc_rows_coherent);
            self.tick += packets;
            self.snapshot.seed_tick(self.tick);
            self.snapshot
                .seed_main_modal(if modal { 3824 } else { -1 }, Vec::new());
            let mut marks = [HitmarkView {
                value: 0,
                kind: 0,
                cycle: 0,
            }; 4];
            if let Some((kind, value)) = mark {
                self.cycle += 1;
                marks[0] = HitmarkView {
                    value,
                    kind,
                    cycle: self.cycle,
                };
            }
            self.snapshot.seed_hitmarks(HitmarksView {
                marks,
                loop_cycle: 0,
            });
            self.condition.observe_frame(&self.snapshot, &drain);
        }

        /// One ordinary edge, one tick after the last.
        fn edge(&mut self) -> PoisonState {
            self.observe(1, None, false);
            self.poison()
        }

        fn poison(&self) -> PoisonState {
            self.condition
                .current()
                .expect("complete live frame")
                .poison
        }
    }

    fn local_player() -> LocalPlayerView {
        LocalPlayerView {
            player: PlayerView {
                index: 0,
                actor: ActorView {
                    name: None,
                    actions: Vec::new(),
                    tile: WorldTile {
                        x: 3222,
                        z: 3218,
                        level: 0,
                    },
                    distance: 0,
                    animation: -1,
                    animation_frame: -1,
                    pose_animation: -1,
                    orientation: 0,
                    target_orientation: 0,
                    overhead_text: None,
                    spot_animation: -1,
                    spot_animation_stamp: -1,
                    health: 40,
                    total_health: 40,
                    face_entity: -1,
                    target: None,
                    moving: false,
                    running: false,
                    in_combat: false,
                },
                network: WorldTile {
                    x: 3222,
                    z: 3218,
                    level: 0,
                },
                combat_level: 3,
                skill_level: 3,
                headicons: 0,
                weapon: None,
            },
            energy: 100,
            weight: 0,
            animation_update: None,
        }
    }

    fn unknown(state: PoisonState) -> bool {
        matches!(state, PoisonState::Unknown { .. })
    }

    #[test]
    fn a_poison_hitmark_from_clear_is_retained() {
        let Some(mut rig) = Rig::login(0) else {
            return;
        };
        assert_eq!(rig.poison(), PoisonState::Clear);
        rig.observe(1, Some((2, 4)), false);
        assert!(matches!(
            rig.poison(),
            PoisonState::Poisoned { per_tick: 4, .. }
        ));
    }

    #[test]
    fn an_unsupported_mark_keeps_unknown_open_for_the_session() {
        let Some(mut rig) = Rig::login(0) else {
            return;
        };
        rig.observe(1, Some((5, 3)), false);
        for _ in 0..64 {
            assert!(unknown(rig.edge()));
        }
    }

    #[test]
    fn a_new_session_resets_poison_to_clear() {
        let Some(mut rig) = Rig::login(0) else {
            return;
        };
        rig.observe(1, Some((2, 4)), false);
        assert!(matches!(rig.poison(), PoisonState::Poisoned { .. }));
        let tables = TABLES.as_ref().expect("tables available").clone();
        rig.condition.session_ended();
        rig.condition
            .session_started(LOGIN_TICK + 500, 0, Some((tables, 6)));
        rig.tick = LOGIN_TICK + 500;
        rig.observe(1, None, false);
        assert_eq!(rig.poison(), PoisonState::Clear);
    }

    #[test]
    fn poison_chat_confirms_onset_before_its_first_mark() {
        let Some(mut rig) = Rig::login(0) else {
            return;
        };
        rig.snapshot.seed_chat_lines(vec![ChatLineView {
            type_: 0,
            username: None,
            text: POISON_LINE.into(),
            sequence: 1,
        }]);
        rig.edge();
        assert!(matches!(
            rig.poison(),
            PoisonState::Onset {
                q: Some(6),
                hit_since_line: false,
                ..
            }
        ));
        rig.observe(1, Some((2, 6)), false);
        assert!(matches!(
            rig.poison(),
            PoisonState::Poisoned { per_tick: 6, .. }
        ));
    }

    #[test]
    #[ignore = "bounded, isolated W2 footprint and dormant-edge timing"]
    fn w2_retained_and_dense_dormant() {
        use crate::script_runtime::{step_manual_walk_guard, step_script_walk_guard, NavBot};
        use script::combat::{
            guard::WalkGuard,
            risk::{Crossing, CrossingGeom, RouteAssessment, RoutePlan, SupplyNeed, ZoneInterval},
        };
        use std::{hint::black_box, mem::size_of, time::Instant};

        if !api::test_support::game_data_available() {
            return;
        }
        let Some(pack) =
            api::test_support::local_asset_path("BOT_NAV_PACK", "", "revision 289 nav pack")
        else {
            return;
        };
        let world = nav_planner::world::NavWorld::load_pack(&pack).unwrap();
        let cold = Instant::now();
        let memory = allocation_counter::measure(|| {
            black_box(script::combat::guard::shared_tables().unwrap());
        });
        println!(
            "cold CombatTables: {:?} allocated={} retained={} peak={}",
            cold.elapsed(),
            memory.bytes_total,
            memory.bytes_current,
            memory.bytes_max
        );
        println!("retained bytes: assessment={} plan_inline={} interval={} geometry={} crossing={} supply={} route_path={} manual_projection={} slot_nav={} slot_guard={} admission={}",
            size_of::<RouteAssessment>(), size_of::<RoutePlan>(), size_of::<ZoneInterval>(),
            size_of::<CrossingGeom>(), size_of::<Crossing>(), size_of::<SupplyNeed>(),
            size_of::<crate::walk_plan::RoutePath>(), size_of::<crate::WalkArm>(),
            size_of::<NavBot>(), size_of::<Option<WalkGuard>>(),
            size_of::<crate::admission::Admission>());

        let mut rig = Rig::login(0).unwrap();
        rig.snapshot
            .seed_world(api::snapshot::WorldStateView::default());
        rig.snapshot.seed_equipment(Vec::new());
        // The Death Plateau route has a retained crossing well after its
        // origin. The measured edges do not approach it.
        let at = WorldTile {
            x: 2846,
            z: 3607,
            level: 0,
        };
        let to = WorldTile { z: 3589, ..at };
        let mut local = local_player();
        local.player.network = at;
        local.player.actor.tile = at;
        rig.snapshot.seed_local_player(local);
        let players = (1..=64)
            .map(|index| {
                let mut player = local_player().player;
                player.index = index;
                player.network = at;
                player.network.x += index as i32 % 10;
                player.network.z += index as i32 / 10;
                player.actor.tile = player.network;
                player
            })
            .collect();
        rig.snapshot.seed_players(players);
        rig.snapshot.seed_npcs(
            (0..160)
                .map(|index| {
                    let tile = WorldTile {
                        x: at.x + index as i32 % 16,
                        z: at.z + index as i32 / 16,
                        ..at
                    };
                    api::snapshot::NpcView {
                        index,
                        r#type: Some(1),
                        name: None,
                        actions: Vec::new(),
                        tile,
                        distance: 1,
                        animation: -1,
                        animation_frame: -1,
                        pose_animation: -1,
                        orientation: 0,
                        target_orientation: 0,
                        overhead_text: None,
                        spot_animation: -1,
                        spot_animation_stamp: -1,
                        health: 1,
                        total_health: 1,
                        face_entity: -1,
                        target: None,
                        moving: false,
                        running: false,
                        in_combat: false,
                        level: 1,
                        size: 1,
                        network: tile,
                        x: 0,
                        z: 0,
                        yaw: 0,
                    }
                })
                .collect(),
        );
        let route = nav_planner::router::find_with(
            &world.collision,
            &world.graph,
            at,
            to,
            nav_planner::router::FindOptions {
                zones: nav_planner::zones::ZoneExempt::all(),
                ..Default::default()
            },
            &nav_planner::WorldState::empty().with_map_members(true),
        )
        .unwrap();
        let mut input = crate::admission::RiskInput::default();
        input.pos = at;
        input.combat = Some(3);
        input.set_map_members(true);
        let admission = crate::admission::Admission::manual(
            crate::WalkGlobals::default().manual_decision(true),
            input,
            19,
        );
        let assessment = crate::admission::assess(&route, &world, &admission);
        assert!(assessment.plan.complete && !assessment.plan.crossings.is_empty());
        let arm = crate::WalkArm {
            route: Some(Arc::new(route)),
            route_generation: admission.generation,
            admission: Some(Box::new(admission)),
            assessment: Some(assessment),
            ..Default::default()
        };
        let mut driver = rig.client;
        const SAMPLES: usize = 1_024;
        for (case, world) in [("no-world", None), ("installed", Some(&world))] {
            let mut manual = NavBot::default();
            let mut script = NavBot {
                route: arm.route.clone(),
                route_generation: arm.route_generation,
                admission: arm.admission.clone(),
                assessment: arm.assessment.clone(),
                ..Default::default()
            };
            let mut manual_ns = [0; SAMPLES];
            let mut script_ns = [0; SAMPLES];
            let memory = allocation_counter::measure(|| {
                for (edge, (manual_ns, script_ns)) in
                    manual_ns.iter_mut().zip(&mut script_ns).enumerate()
                {
                    rig.snapshot.seed_tick(LOGIN_TICK + edge as u32);
                    let start = Instant::now();
                    let observed = step_manual_walk_guard(
                        &mut driver,
                        &rig.snapshot,
                        &mut manual,
                        &arm,
                        world,
                        "alice",
                        false,
                    );
                    *manual_ns = start.elapsed().as_nanos();
                    assert!(black_box(observed).is_none());
                    let start = Instant::now();
                    let observed = step_script_walk_guard(
                        &mut driver,
                        &rig.snapshot,
                        &mut script,
                        world,
                        "alice",
                        false,
                    );
                    *script_ns = start.elapsed().as_nanos();
                    assert!(black_box(observed).is_none());
                }
            });
            assert!(manual.walk_guard.is_some() && script.walk_guard.is_some());
            for (label, values) in [("manual", &mut manual_ns), ("script", &mut script_ns)] {
                values.sort_unstable();
                println!(
                    "dormant {case} {label}: edges={SAMPLES} NPCs=160 players=64 p50={}ns p95={}ns",
                    values[SAMPLES / 2],
                    values[SAMPLES * 95 / 100]
                );
            }
            println!(
                "dormant {case}: allocated={} retained={}",
                memory.bytes_total, memory.bytes_current
            );
            assert_eq!(memory.bytes_total, 0, "{case}");
        }
    }
}

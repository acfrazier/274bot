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

/// The strange-fruit signals paired inside one `fruit_origin` window: the
/// chat line or the inventory count loss.
#[derive(Clone, Copy)]
enum FruitSignal {
    Chat,
    CountLoss,
    Neither,
}

/// The tick window one edge's chat lines pair against: the frame tick, the
/// observed edge hit, and the completion state the latch gate reads.
#[derive(Clone, Copy)]
struct EdgeWindow {
    tick: u32,
    hit_at_edge: bool,
    now: u16,
    k: u32,
    prev_complete: bool,
    previous_edge_tick: u16,
}

/// The frame's tick window carried through one `observe_frame` pass.
#[derive(Clone, Copy)]
struct FrameClock {
    tick: u32,
    now: u16,
    k: u32,
    prev_complete: bool,
    previous_edge_tick: u16,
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
        signal: FruitSignal,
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

        match (pending, signal) {
            (Some(PendingFruit::Chat { tick }), FruitSignal::CountLoss)
            | (Some(PendingFruit::CountLoss { tick }), FruitSignal::Chat) => {
                self.pending_fruit = PendingFruit::None;
                Some(tick)
            }
            (_, FruitSignal::Chat) => {
                self.pending_fruit = PendingFruit::Chat { tick: now };
                None
            }
            (_, FruitSignal::CountLoss) => {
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
            self.observe_paused_hits(snapshot, drain);
            self.transition(PoisonEvent::TimerPaused {
                tick: snapshot.tick() as u16,
            });
        }
        let Some(hp) = self.validated_hp(snapshot) else {
            return;
        };
        let Some(inv_gen) = self.validated_inventory(snapshot) else {
            return;
        };
        let derived = match self.derive_facts(snapshot, inv_gen) {
            Ok(derived) => derived,
            Err(error) => {
                self.incomplete(error);
                return;
            }
        };
        let clock = self.frame_clock(snapshot, drain);
        self.observe_fruit_window(derived, clock);
        let mut drink_origin = None;
        let mut hits = [None; 4];
        let mut hit_at_edge = false;
        if drain.packet_delta != 0 {
            self.observe_edge_block(
                snapshot,
                drain,
                &mut drink_origin,
                &mut hits,
                &mut hit_at_edge,
                clock,
            );
        }
        self.observe_super_drink(derived, drink_origin, clock);
        if drain.packet_delta != 0 {
            // Kind 2 reveals the fire's value. A same-edge ordinary hit may
            // follow it server-side, so process it afterward and fail closed.
            self.resolve_edge_hits(&hits, clock.now);
            self.transition(PoisonEvent::Tick { tick: clock.now });
        }
        if drain.npc_rows_coherent {
            self.settle_coherent_latch(snapshot, clock.now);
        }
        self.settle_frame_facts(snapshot, hp, derived, inv_gen, clock);
        self.complete = true;
        self.chat_visible = snapshot
            .chat_lines()
            .first()
            .map_or(self.chat_visible, |line| line.sequence);
    }

    /// Derive fresh condition facts when the inventory packet generation moved;
    /// `None` keeps the previously published facts.
    fn derive_facts(
        &self,
        snapshot: &GameSnapshot,
        inv_gen: u64,
    ) -> Result<Option<BotCondition>, ConditionError> {
        if self.inv_gen == Some(inv_gen) {
            return Ok(None);
        }
        script::survival::condition::derive(
            snapshot,
            self.tables.as_deref().expect("validated selected tables"),
        )
        .map(Some)
    }

    /// The frame's tick window: this tick, the previous observed edge, and
    /// the completion state the latch gate reads.
    fn frame_clock(&mut self, snapshot: &GameSnapshot, drain: &DrainResult) -> FrameClock {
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
        FrameClock {
            tick,
            now,
            k,
            prev_complete,
            previous_edge_tick,
        }
    }

    /// Pair the strange-fruit count loss with the fruit window; a proven fruit
    /// clears the latch.
    fn observe_fruit_window(&mut self, derived: Option<BotCondition>, clock: FrameClock) {
        let fruit_count_loss =
            derived.is_some_and(|fact| fact.cures.strange_fruit < self.fact.cures.strange_fruit);
        let fruit_signal = if fruit_count_loss {
            FruitSignal::CountLoss
        } else {
            FruitSignal::Neither
        };
        if let Some(origin) = self.fruit_origin(fruit_signal, clock.previous_edge_tick, clock.now) {
            // strange_fruit.rs2:10 sets %poison to min(%poison, -1). Its
            // negative timer proves that no future immunity fire can occur,
            // so the fruit earns zero lower-bound immunity credit.
            self.transition(PoisonEvent::ProvenFruit { origin });
            self.latch = None;
        }
    }

    /// Pair the super-antipoison count loss with the drink origin; a proven
    /// super-dose clears the latch.
    fn observe_super_drink(
        &mut self,
        derived: Option<BotCondition>,
        drink_origin: Option<u16>,
        clock: FrameClock,
    ) {
        let super_antipoison_count_loss = derived
            .is_some_and(|fact| fact.cures.super_antipoison < self.fact.cures.super_antipoison);
        if let Some(origin) = self.super_drink_origin(
            drink_origin,
            super_antipoison_count_loss,
            clock.previous_edge_tick,
            clock.now,
        ) {
            self.transition(PoisonEvent::ProvenSuperDrink { origin });
        }
    }

    /// One PLAYER_INFO edge: close a stale latch, record the edge hitmarks,
    /// consume the chat ring, then advance the chat watermark.
    fn observe_edge_block(
        &mut self,
        snapshot: &GameSnapshot,
        drain: &DrainResult,
        drink_origin: &mut Option<u16>,
        hits: &mut [Option<(i32, i32)>; 4],
        hit_at_edge: &mut bool,
        clock: FrameClock,
    ) {
        // Close only a latch opened by an earlier edge, before new evidence.
        if self.latch.take().is_some() {
            self.transition(PoisonEvent::LatchComplete { q: self.q_unknown });
        }
        self.observe_edge_hitmarks(snapshot, hits, hit_at_edge);
        // The ring is newest first. Every new line has the same conservative
        // origin, but its oldest poison/drink ordering still matters.
        self.observe_chat_ring(
            snapshot,
            drain,
            drink_origin,
            EdgeWindow {
                tick: clock.tick,
                hit_at_edge: *hit_at_edge,
                now: clock.now,
                k: clock.k,
                prev_complete: clock.prev_complete,
                previous_edge_tick: clock.previous_edge_tick,
            },
        );
        self.chat_seen = snapshot
            .chat_lines()
            .first()
            .map_or(self.chat_seen, |line| line.sequence.max(self.chat_seen));
    }

    /// Complete a latch left open by a coherent NPC drain, pricing its pulse
    /// only when the latch opened on this edge with a hit.
    fn settle_coherent_latch(&mut self, snapshot: &GameSnapshot, now: u16) {
        if let Some(latch) = self.latch.take() {
            let q = if latch.since == now && latch.hit_at_edge {
                self.line_pulse(snapshot)
            } else {
                self.q_unknown
            };
            self.transition(PoisonEvent::LatchComplete { q });
        }
    }

    /// Publish this frame's HP, food/cure and poison facts, then settle the
    /// poison arming clocks.
    fn settle_frame_facts(
        &mut self,
        snapshot: &GameSnapshot,
        hp: &api::snapshot::StatView,
        derived: Option<BotCondition>,
        inv_gen: u64,
        clock: FrameClock,
    ) {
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
        self.fact.tick = clock.tick;
        self.settle_poison_clocks(snapshot, clock.tick, clock.prev_complete, clock.k);
    }

    /// Same-drain ordinary hits observed while a main/chat modal blocks the
    /// normal timers. The normal scan below still owns hit_seen and latch
    /// ordering.
    fn observe_paused_hits(&mut self, snapshot: &GameSnapshot, drain: &DrainResult) {
        if drain.packet_delta != 0 && self.tables.is_some() && snapshot.local_player().is_some() {
            if let Some(marks) = snapshot.hitmarks() {
                self.record_paused_marks(marks, snapshot.tick() as u16);
            }
        }
    }

    /// Record only the ordinary (kind 0/1) hitmarks of the paused-modal scan,
    /// skipping cycles already seen or already looped.
    fn record_paused_marks(&mut self, marks: &api::snapshot::HitmarksView, tick: u16) {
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

    /// The frame's HP row once the fact sources validate; each failure marks
    /// the fact incomplete and returns `None`.
    fn validated_hp<'a>(
        &mut self,
        snapshot: &'a GameSnapshot,
    ) -> Option<&'a api::snapshot::StatView> {
        if self.tables.is_none() {
            // Without selected content, zero food/cures would falsely mean
            // "none held". An unpublished fact keeps both summaries unknown.
            self.complete = false;
            return None;
        }
        if snapshot.local_player().is_none() {
            self.incomplete(ConditionError::NoLocalPlayer);
            return None;
        }
        let mut hp_rows = snapshot.stats().iter().filter(|stat| stat.index == 3);
        let Some(hp) = hp_rows.next() else {
            self.incomplete(ConditionError::StatsUnavailable);
            return None;
        };
        if hp_rows.next().is_some()
            || !hp.used
            || u8::try_from(hp.effective).is_err()
            || u8::try_from(hp.base).is_err()
        {
            self.incomplete(ConditionError::StatsUnavailable);
            return None;
        }
        Some(hp)
    }

    /// The inventory packet generation once the inventory is observable; a
    /// missing inventory marks the fact incomplete and returns `None`.
    fn validated_inventory(&mut self, snapshot: &GameSnapshot) -> Option<u64> {
        if snapshot.inventory_size() <= 0 || snapshot.inventory_packet_generation().is_none() {
            self.incomplete(ConditionError::InventoryUnavailable);
            return None;
        }
        Some(
            snapshot
                .inventory_packet_generation()
                .expect("validated inventory packet"),
        )
    }

    /// Record this edge's new hitmarks, keeping the newest cycle per slot and
    /// reporting whether an ordinary hit (kind 0/1) arrived on the edge.
    fn observe_edge_hitmarks(
        &mut self,
        snapshot: &GameSnapshot,
        hits: &mut [Option<(i32, i32)>; 4],
        hit_at_edge: &mut bool,
    ) {
        let Some(marks) = snapshot.hitmarks() else {
            return;
        };
        for (slot, mark) in marks.marks.iter().enumerate() {
            if mark.cycle <= marks.loop_cycle || mark.cycle == self.hit_seen[slot] {
                continue;
            }
            self.hit_seen[slot] = mark.cycle;
            *hit_at_edge |= matches!(mark.kind, 0 | 1);
            hits[slot] = Some((mark.kind, mark.value));
        }
    }

    /// Consume the chat ring's new system lines: the poison line may open or
    /// complete the latch, the drink line proves the super-dose origin, and
    /// the fruit line may prove the fruit origin.
    fn observe_chat_ring(
        &mut self,
        snapshot: &GameSnapshot,
        drain: &DrainResult,
        drink_origin: &mut Option<u16>,
        window: EdgeWindow,
    ) {
        let previous_seen = self.chat_seen;
        for line in snapshot.chat_lines().iter().rev().filter(|line| {
            line.sequence > previous_seen && line.type_ == 0 && line.username.is_none()
        }) {
            if line.text == POISON_LINE {
                self.observe_poison_line(line, drain, window);
            } else if line.text == DRINK_LINE {
                self.prove_drink_line(drink_origin, window);
            } else if line.text == FRUIT_LINE {
                self.prove_fruit_line(window);
            }
        }
    }

    /// The drink line proves the super-dose origin and clears the latch.
    fn prove_drink_line(&mut self, drink_origin: &mut Option<u16>, window: EdgeWindow) {
        // anti_poison.rs2:5-19 shares one drink line across both families.
        // Pair it with the super-dose loss when both observations arrive.
        let origin = window
            .tick
            .saturating_sub(window.k.max(1).saturating_sub(1)) as u16;
        *drink_origin = Some(origin);
        self.transition(PoisonEvent::ProvenDrink { origin });
        self.latch = None;
    }

    /// The fruit line may prove the fruit origin within the edge window.
    fn prove_fruit_line(&mut self, window: EdgeWindow) {
        if let Some(origin) =
            self.fruit_origin(FruitSignal::Chat, window.previous_edge_tick, window.now)
        {
            // strange_fruit.rs2:10 sets %poison to min(%poison, -1).
            // That negative timer proves no future immunity fire, so
            // fruit grants zero lower-bound immunity credit.
            self.transition(PoisonEvent::ProvenFruit { origin });
            self.latch = None;
        }
    }

    /// One new poison chat line: prove the poison, then open the latch only on
    /// a proven one-tick window with an edge hit, else complete any latch.
    fn observe_poison_line(
        &mut self,
        line: &api::snapshot::ChatLineView,
        drain: &DrainResult,
        window: EdgeWindow,
    ) {
        if matches!(self.pending_fruit, PendingFruit::Chat { .. }) {
            self.pending_fruit = PendingFruit::None;
        }
        self.transition(PoisonEvent::PoisonChat { tick: window.now });
        let proven = line.sequence <= self.chat_visible || !drain.npc_rows_coherent;
        let can_latch = proven
            && window.k == 1
            && window.prev_complete
            && self.tables.is_some()
            && window.hit_at_edge;
        if can_latch && matches!(self.memory.state, PoisonState::Onset { .. }) {
            self.latch = Some(PendingLatch {
                since: window.now,
                hit_at_edge: window.hit_at_edge,
            });
        } else {
            self.transition(PoisonEvent::LatchComplete { q: self.q_unknown });
        }
    }

    /// Resolve the edge's recorded hitmarks after the fire value is revealed:
    /// ordinary hits first, then the value-revealing kind, failing closed.
    fn resolve_edge_hits(&mut self, hits: &[Option<(i32, i32)>; 4], now: u16) {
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
    }

    /// Settle the poison arming clocks from this frame's combat XP total and
    /// worn-set observation.
    fn settle_poison_clocks(
        &mut self,
        snapshot: &GameSnapshot,
        tick: u32,
        prev_complete: bool,
        k: u32,
    ) {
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

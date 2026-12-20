//! Attack evidence read from one frame: NPC and player animations and spot
//! animations, projectile launches and the impact on the local player.
use super::super::frame::Frame;
use super::super::request::{ActorKind, ActorRef};
use super::super::select;
use super::super::tables::{CombatTables, SpotanimStyle, StyleMask, StyleWhere};
use super::{
    clamp_frame, cycle_newer, cycle_recent, cycle_to_tick, faces_us, npc_launch_distance,
    npc_local_attack_evidence, player_style, projectile_due_tick, projectile_family,
    projectile_launch_cycle, sole_facing, tick_age, tick_until, tile_chebyshev, DueAttribution,
    ProjectileFamily, StyleObs, Threat, ThreatSet, PRIORITY_ANIMATION, PRIORITY_IMPACT,
    PRIORITY_PROJECTILE, PRIORITY_SPOT,
};
use api::snapshot::{
    ActorTargetView, HitmarksView, NpcView, PlayerView, ProjectileView, WorldTile,
};

/// One actor's posted animation: its id, its frame and the style its id maps to.
#[derive(Clone, Copy)]
struct AnimFact {
    id: i32,
    frame: i32,
    mask: Option<StyleMask>,
}

/// One projectile launch to record against its target row.
#[derive(Clone, Copy)]
struct Launch {
    style: StyleObs,
    launch_cycle: i32,
    launch_tick: u16,
    due: Option<u16>,
    family: ProjectileFamily,
}

impl ThreatSet {
    /// The attack evidence of one frame, from projectiles, NPCs, players and
    /// the impact spot on the local player.
    pub(super) fn observe_attackers(
        &mut self,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
    ) {
        self.observe_projectiles(frame, tables, tick);
        let hitmarks = HitmarksView {
            marks: frame.hitmarks,
            loop_cycle: frame.loop_cycle,
        };
        for npc in frame.npcs {
            self.observe_npc(npc, frame, &hitmarks, tables, tick);
        }
        for player in frame.players {
            self.observe_player(player, frame, tables, tick);
        }
        self.observe_impact_spot(frame, tables, tick);
    }

    fn observe_npc(
        &mut self,
        npc: &NpcView,
        frame: &Frame<'_>,
        hitmarks: &HitmarksView,
        tables: &CombatTables,
        tick: u16,
    ) {
        let Some(index) = u16::try_from(npc.index).ok() else {
            return;
        };
        let actor = ActorRef {
            kind: ActorKind::Npc,
            index,
        };
        let ident = npc
            .r#type
            .and_then(|id| i32::try_from(id).ok())
            .unwrap_or(-1);
        let faces = faces_us(npc.target, frame.me());
        let hint = faces && npc.in_combat;
        if !self.is_slot_tracked(actor) && !npc_has_threat_signal(npc, faces, hitmarks) {
            return;
        }
        let evidence = npc_local_attack_evidence(npc, frame.me(), Some(hitmarks), tables);
        let existing = self.find_identity(actor, ident);
        if existing.is_none() && !hint && !evidence.is_live() {
            self.forget_reused_slot(actor, ident);
            return;
        }
        self.forget_reused_slot(actor, ident);
        let Some(row_index) = self.ensure_npc(actor, ident, tables, tick) else {
            return;
        };
        let row = &mut self.rows[row_index];
        row.set_fact_live(hint);
        let anim = AnimFact {
            id: npc.animation,
            frame: npc.animation_frame,
            mask: tables.style_seq(npc.animation),
        };
        observe_animation(row, faces, anim, tick, frame.loop_cycle);
        observe_spot(
            row,
            faces,
            tables.style_spotanim(npc.spot_animation),
            npc.spot_animation_stamp,
            tick,
            frame.loop_cycle,
        );
        row.rate = tables.npc(ident).map_or(0, |fact| tables.npc_rate(fact));
    }

    fn observe_player(
        &mut self,
        player: &PlayerView,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
    ) {
        let Some(index) = u16::try_from(player.index).ok() else {
            return;
        };
        let actor = ActorRef {
            kind: ActorKind::Player,
            index,
        };
        let ident = player
            .actor
            .name
            .as_deref()
            .map(select::ident::fnv1a)
            .unwrap_or(0);
        let faces = faces_us(player.actor.target, frame.me());
        let animation = player.actor.animation;
        if !self.is_slot_tracked(actor)
            && !player_has_threat_signal(player, faces, frame.loop_cycle)
        {
            return;
        }
        let spot = tables.style_spotanim(player.actor.spot_animation);
        if self.find_identity(actor, ident).is_none()
            && !player_attack_signal(player, faces, frame.loop_cycle, spot, tables)
        {
            self.forget_reused_slot(actor, ident);
            return;
        }
        self.forget_reused_slot(actor, ident);
        let Some(row_index) = self.ensure_player(player, actor, ident, tables, tick) else {
            return;
        };
        let row = &mut self.rows[row_index];
        let (visible_style, rate, family) = player_style(player, tables);
        let weapon_changed = family != row.projectile_family() || rate != row.rate;
        if !row.has_event() || weapon_changed {
            row.style = visible_style;
        }
        row.rate = rate;
        if !row.has_due() {
            row.set_projectile_family(family);
        }
        let anim = AnimFact {
            id: animation,
            frame: player.actor.animation_frame,
            mask: tables.style_seq(animation),
        };
        observe_animation(row, faces, anim, tick, frame.loop_cycle);
        observe_spot(
            row,
            faces,
            spot,
            player.actor.spot_animation_stamp,
            tick,
            frame.loop_cycle,
        );
    }

    /// The single actor that launched a projectile from `src`, within
    /// `max_distance`: `Err` when two candidates tie.
    fn take_launcher(
        &self,
        frame: &Frame<'_>,
        src: WorldTile,
        max_distance: u32,
    ) -> Result<Option<ActorRef>, ()> {
        let mut source = None;
        for npc in frame.npcs {
            if npc_launch_distance(npc, src) > max_distance {
                continue;
            }
            let Some(actor) = npc_launcher(self, frame, npc) else {
                continue;
            };
            if source.replace(actor).is_some() {
                return Err(());
            }
        }
        for player in frame.players {
            if tile_chebyshev(player.network, src) > max_distance {
                continue;
            }
            let Some(actor) = player_launcher(self, frame, player) else {
                continue;
            };
            if source.replace(actor).is_some() {
                return Err(());
            }
        }
        Ok(source)
    }

    /// The launcher of a projectile from `src`: an exact-tile launcher, else the
    /// unique launcher one tile away. `None` when neither is unique.
    fn launcher(&self, frame: &Frame<'_>, src: WorldTile) -> Option<ActorRef> {
        match self.take_launcher(frame, src, 0) {
            Ok(Some(actor)) => Some(actor),
            Ok(None) => match self.take_launcher(frame, src, 1) {
                Ok(Some(actor)) => Some(actor),
                Err(()) | Ok(None) => None,
            },
            Err(()) => None,
        }
    }

    fn observe_projectiles(&mut self, frame: &Frame<'_>, tables: &CombatTables, tick: u16) {
        let me = ActorTargetView {
            kind: ActorKind::Player,
            index: frame.me(),
        };
        for projectile in frame
            .projectiles
            .iter()
            .filter(|projectile| projectile.target == Some(me))
        {
            self.observe_projectile(projectile, frame, tables, tick);
        }
    }

    fn observe_projectile(
        &mut self,
        projectile: &ProjectileView,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
    ) {
        if !cycle_recent(frame.loop_cycle, projectile.t1.saturating_sub(32)) {
            return;
        }
        if duplicate_launch(frame, projectile) {
            self.mark_projectile_unknown(projectile, tick, frame.loop_cycle);
            return;
        }
        let style = projectile_style(tables, projectile);
        let Some(actor) = self.launcher(frame, projectile.src) else {
            self.mark_projectile_unknown(projectile, tick, frame.loop_cycle);
            return;
        };
        let Some(index) = self.ensure_actor(actor, frame, tables, tick) else {
            self.mark_projectile_unknown(projectile, tick, frame.loop_cycle);
            return;
        };
        let family = projectile_family(actor, style, frame, tables);
        let launch_cycle = projectile_launch_cycle(projectile, family)
            .unwrap_or_else(|| projectile.t1.saturating_sub(51).max(0));
        if !cycle_recent(frame.loop_cycle, launch_cycle) {
            return;
        }
        let launch_tick = cycle_to_tick(tick, frame.loop_cycle, launch_cycle);
        let due = projectile_due_tick(projectile, family, tick, frame.loop_cycle);
        if family == ProjectileFamily::Unknown || due.is_none() {
            self.mark_projectile_unknown(projectile, tick, frame.loop_cycle);
        }
        let launch = Launch {
            style,
            launch_cycle,
            launch_tick,
            due,
            family,
        };
        if let Some((start, until)) = self.record_launch(index, launch, tick) {
            self.mark_unknown_window(tick, start, until);
        }
    }

    /// Record one new launch on its target row. Returns the window of two
    /// overlapping dues that cannot be told apart, when there is one.
    fn record_launch(&mut self, index: usize, launch: Launch, tick: u16) -> Option<(u16, u16)> {
        let Launch {
            style,
            launch_cycle,
            launch_tick,
            due,
            family,
        } = launch;
        let row = &mut self.rows[index];
        let new_launch = cycle_newer(launch_cycle, row.last_cycle)
            || (style != StyleObs::Unknown
                && launch_cycle == row.last_cycle
                && tick_age(launch_tick, row.last_seen) <= 2
                && row.priority() < PRIORITY_PROJECTILE);
        if !new_launch {
            return None;
        }
        if style == StyleObs::Unknown {
            ThreatSet::record_unknown_onset(row, launch_tick, launch_cycle);
        } else {
            ThreatSet::record_event(
                row,
                style,
                PRIORITY_PROJECTILE,
                launch_tick,
                launch_cycle,
                Some(launch_tick),
            );
        }
        let due_tick = due.filter(|due_tick| *due_tick == tick || tick_until(*due_tick, tick))?;
        let overlaps = row.has_due() && (row.due_tick == tick || tick_until(row.due_tick, tick));
        if !overlaps {
            row.add_due(due_tick, family);
            return None;
        }
        let old_due = row.due_tick;
        let first = if old_due.wrapping_sub(tick) <= due_tick.wrapping_sub(tick) {
            old_due
        } else {
            due_tick
        };
        let latest = if tick_until(due_tick, old_due) {
            due_tick
        } else {
            old_due
        };
        Some((first, latest))
    }

    fn is_slot_tracked(&self, actor: ActorRef) -> bool {
        self.rows
            .iter()
            .any(|row| row.valid() && row.actor == actor)
    }

    fn observe_impact_spot(&mut self, frame: &Frame<'_>, tables: &CombatTables, tick: u16) {
        let stamp = frame.local.player.actor.spot_animation_stamp;
        if stamp < 0
            || !cycle_recent(frame.loop_cycle, stamp)
            || !cycle_newer(stamp, self.impact_seen)
        {
            return;
        }
        self.impact_seen = stamp;
        let style = tables
            .style_spotanim(frame.local.player.actor.spot_animation)
            .filter(|row| row.where_ == StyleWhere::OnUs)
            .map_or(StyleObs::Unknown, |row| select::style_from_mask(row.style));
        if style == StyleObs::Unknown {
            return;
        }
        match self.due_source(tick) {
            DueAttribution::Unique(actor) => {
                if let Some(index) = self.ensure_actor(actor, frame, tables, tick) {
                    Self::record_impact(&mut self.rows[index], tick);
                }
            }
            DueAttribution::Ambiguous => self.mark_unknown(tick),
            DueAttribution::None => self.record_facing_impact(frame, tables, tick, style, stamp),
        }
    }

    /// The impact of a spell with no retained due: attributed to the one actor
    /// facing the local player, or unknown.
    fn record_facing_impact(
        &mut self,
        frame: &Frame<'_>,
        tables: &CombatTables,
        tick: u16,
        style: StyleObs,
        stamp: i32,
    ) {
        let Some(actor) = sole_facing(frame) else {
            self.mark_unknown(tick);
            return;
        };
        let Some(index) = self.ensure_actor(actor, frame, tables, tick) else {
            self.mark_unknown(tick);
            return;
        };
        let event_tick = cycle_to_tick(tick, frame.loop_cycle, stamp);
        Self::record_event(
            &mut self.rows[index],
            style,
            PRIORITY_IMPACT,
            event_tick,
            stamp,
            None,
        );
    }
}

/// Record one actor's animation onset on its row, then remember the posted
/// animation and frame.
fn npc_has_threat_signal(npc: &NpcView, faces: bool, hitmarks: &HitmarksView) -> bool {
    faces
        && (npc.in_combat
            || npc.animation >= 0
            || cycle_recent(hitmarks.loop_cycle, npc.spot_animation_stamp)
            || hitmarks.marks.iter().any(|mark| {
                mark.cycle > 0
                    && cycle_recent(hitmarks.loop_cycle, mark.cycle)
                    && matches!(mark.kind, super::HITMARK_BLOCK | super::HITMARK_DAMAGE)
            }))
}

fn player_has_threat_signal(player: &PlayerView, faces: bool, loop_cycle: i32) -> bool {
    faces
        && (player.actor.animation >= 0
            || cycle_recent(loop_cycle, player.actor.spot_animation_stamp))
}

fn player_attack_signal(
    player: &PlayerView,
    faces: bool,
    loop_cycle: i32,
    spot: Option<SpotanimStyle>,
    tables: &CombatTables,
) -> bool {
    let has_attack_animation = player.actor.animation >= 0
        && tables
            .style_seq(player.actor.animation)
            .is_some_and(|mask| mask.bits() != 0);
    let has_attack_spot = faces
        && cycle_recent(loop_cycle, player.actor.spot_animation_stamp)
        && spot.is_some_and(|row| row.where_ == StyleWhere::Attacker);
    (faces && has_attack_animation) || has_attack_spot
}

fn observe_animation(row: &mut Threat, faces: bool, anim: AnimFact, tick: u16, loop_cycle: i32) {
    let animation = anim.id;
    let old_animation = row.animation_seen;
    let old_frame = row.animation_frame;
    let frame_now = clamp_frame(anim.frame);
    let anim_onset =
        animation != old_animation || (animation == old_animation && frame_now < old_frame);
    if faces && anim_onset && animation >= 0 {
        let style = anim.mask.map_or(StyleObs::Unknown, select::style_from_mask);
        if style == StyleObs::Unknown {
            ThreatSet::record_unknown_onset(row, tick, loop_cycle);
        } else {
            ThreatSet::record_event(row, style, PRIORITY_ANIMATION, tick, loop_cycle, Some(tick));
        }
    }
    row.animation_seen = animation;
    row.animation_frame = frame_now;
}

/// Record one actor's attack spot animation onset on its row.
fn observe_spot(
    row: &mut Threat,
    faces: bool,
    spot: Option<SpotanimStyle>,
    stamp: i32,
    tick: u16,
    loop_cycle: i32,
) {
    if !(faces && cycle_recent(loop_cycle, stamp) && cycle_newer(stamp, row.last_cycle)) {
        return;
    }
    let Some(style) = spot
        .filter(|value| value.where_ == StyleWhere::Attacker)
        .map(|value| select::style_from_mask(value.style))
    else {
        return;
    };
    let event_tick = cycle_to_tick(tick, loop_cycle, stamp);
    if style == StyleObs::Unknown {
        ThreatSet::record_unknown_onset(row, event_tick, stamp);
    } else {
        ThreatSet::record_event(
            row,
            style,
            PRIORITY_SPOT,
            event_tick,
            stamp,
            Some(event_tick),
        );
    }
}

/// The NPC row that is a launcher candidate: it faces the local player or is
/// already a known attacker.
fn npc_launcher(threats: &ThreatSet, frame: &Frame<'_>, npc: &NpcView) -> Option<ActorRef> {
    let index = u16::try_from(npc.index).ok()?;
    let actor = ActorRef {
        kind: ActorKind::Npc,
        index,
    };
    let ident = npc
        .r#type
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or(-1);
    (faces_us(npc.target, frame.me()) || threats.find_identity(actor, ident).is_some())
        .then_some(actor)
}

/// The player row that is a launcher candidate: it faces the local player or is
/// already a known attacker.
fn player_launcher(
    threats: &ThreatSet,
    frame: &Frame<'_>,
    player: &PlayerView,
) -> Option<ActorRef> {
    let index = u16::try_from(player.index).ok()?;
    let actor = ActorRef {
        kind: ActorKind::Player,
        index,
    };
    let ident = player
        .actor
        .name
        .as_deref()
        .map(select::ident::fnv1a)
        .unwrap_or(0);
    (faces_us(player.actor.target, frame.me()) || threats.find_identity(actor, ident).is_some())
        .then_some(actor)
}

/// Whether two projectiles of this launch share its source and due tick, which
/// makes the launch ambiguous.
fn duplicate_launch(frame: &Frame<'_>, projectile: &ProjectileView) -> bool {
    let me = ActorTargetView {
        kind: ActorKind::Player,
        index: frame.me(),
    };
    frame
        .projectiles
        .iter()
        .filter(|candidate| {
            candidate.target == Some(me)
                && candidate.src == projectile.src
                && candidate.t1 == projectile.t1
        })
        .take(2)
        .count()
        > 1
}

/// The style a projectile's spot animation names, when it is a projectile style.
fn projectile_style(tables: &CombatTables, projectile: &ProjectileView) -> StyleObs {
    tables
        .style_spotanim(projectile.spotanim)
        .filter(|row| row.where_ == StyleWhere::Projectile)
        .map_or(StyleObs::Unknown, |row| select::style_from_mask(row.style))
}

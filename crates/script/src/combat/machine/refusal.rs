use super::*;

impl Combat {
    /// The engaged player's row on this frame, matched by slot and name hash.
    pub(super) fn engaged_player<'f>(
        &self,
        frame: &Frame<'f>,
    ) -> Option<&'f api::snapshot::PlayerView> {
        let actor = self
            .engaged
            .filter(|actor| actor.kind == ActorKind::Player)?;
        frame.players.iter().find(|row| {
            row.index == usize::from(actor.index)
                && self.player_ident().is_some()
                && row.actor.name.as_deref().map(select::ident::fnv1a) == self.player_ident()
        })
    }
    pub(super) fn pvp_abort(&mut self, reason: PvpRefusal, tick: u16) {
        self.finish(CombatEnd::Aborted(AbortReason::PvpRefused(reason)), tick);
    }
    /// The level-range refusal with the values the machine computes itself.
    pub(super) fn level_refusal(&self, frame: &Frame<'_>) -> PvpRefusal {
        let (wilderness, difference) = match self.engaged_player(frame) {
            Some(row) => (
                frame
                    .wilderness
                    .map_or(0, |rules| rules.level(frame.here))
                    .min(frame.wilderness.map_or(0, |rules| rules.level(row.network))),
                frame.local.player.combat_level.abs_diff(row.combat_level),
            ),
            None => (0, 0),
        };
        PvpRefusal::LevelRange {
            wilderness: u8::try_from(wilderness).unwrap_or(u8::MAX),
            difference: u8::try_from(difference).unwrap_or(u8::MAX),
        }
    }
    /// One server line while a player is engaged (PVP-DESIGN-1026 §2.4): every
    /// `mes` of `pvp_combat.rs2` and `duel_arena.rs2` an attack can produce has
    /// a reaction here, matched byte for byte, never by substring.
    pub(super) fn pvp_line(&mut self, frame: &Frame<'_>, tick: u16, line: &str) {
        match line {
            "You can't attack players who aren't in the wilderness." => {
                self.pvp_abort(PvpRefusal::OpponentOutside, tick);
            }
            "Your level difference is too great!"
            | "You need to move deeper into the wilderness." => {
                let refusal = self.level_refusal(frame);
                self.pvp_abort(refusal, tick);
            }
            "Saradomin won't let you attack your allies!"
            | "Zamorak wants you to kill your enemies!"
            | "Kolodion allows only magical combat within the arena." => {
                self.oos_retries = self.oos_retries.saturating_add(1);
                if self.oos_retries >= OOS_RETRY {
                    self.finish(CombatEnd::Aborted(AbortReason::Unattackable), tick);
                }
            }
            "I'm already under attack." => self.hold_attack(tick, SINGLE_WAY_WINDOW),
            _ => self.pvp_line_rest(frame, tick, line),
        }
    }
    fn pvp_line_rest(&mut self, frame: &Frame<'_>, tick: u16, line: &str) {
        match line {
            "Someone else is already fighting your opponent." => {
                self.hold_attack(tick, SINGLE_WAY_WINDOW);
                self.single_way_lines = self.single_way_lines.saturating_add(1);
                if self.single_way_lines >= SINGLE_WAY_END {
                    self.finish(CombatEnd::TargetGone, tick);
                }
            }
            "You cannot attack players in the challenge area." => {
                self.pvp_abort(PvpRefusal::ChallengeArea, tick);
            }
            "You can only attack your opponent!" => {
                self.pvp_abort(PvpRefusal::NotOpponent, tick);
            }
            "The duel has not started yet!" => {
                self.duel_wait_lines = self.duel_wait_lines.saturating_add(1);
                if self.duel_wait_lines >= DUEL_WAIT_END {
                    self.pvp_abort(PvpRefusal::DuelNotStarted, tick);
                } else {
                    self.hold_attack(tick, 1);
                }
            }
            other => {
                if self
                    .engaged_player(frame)
                    .and_then(|row| row.actor.name.as_deref())
                    .is_some_and(|name| select::is_kill_line(other, name))
                {
                    self.flags2 |= PVP_KILL_LINE;
                }
            }
        }
    }
    /// Keep the attack row out of the plans for `ticks` ticks from `tick`.
    pub(super) fn hold_attack(&mut self, tick: u16, ticks: u16) {
        self.pvp_hold_until = tick.wrapping_add(ticks);
        self.flags2 |= PVP_HOLD;
    }
    /// A hit landed on the engaged NPC since the previous poll, while the bot
    /// targets it. The client applies a hit (including a 0) to an NPC with
    /// `combat_cycle = loop_cycle + 400` and the new `health` bytes
    /// (`vendor/fr-client-rust/crates/client/src/client/client.rs:10300-10303`,
    /// `:10371-10374`), so the NPC's health-bar window opening (`in_combat`,
    /// `api/src/snapshot/decode.rs:1509`) or its health dropping is that hit.
    /// A hit while the window is already open and the health is unchanged (a
    /// miss) shows neither; the next real hit does.
    pub(super) fn npc_hit_landed(&mut self, frame: &Frame<'_>) -> bool {
        let Some(actor) = self.engaged.filter(|actor| actor.kind == ActorKind::Npc) else {
            self.hit_index = u16::MAX;
            return false;
        };
        let Some(row) = frame
            .npcs
            .iter()
            .find(|row| row.index == usize::from(actor.index))
        else {
            self.hit_index = u16::MAX;
            return false;
        };
        let health = u8::try_from(row.health.max(0)).unwrap_or(u8::MAX);
        let seen = self.hit_index == actor.index;
        let was_open = self.flags2 & SW_COMBAT != 0;
        let was_health = self.hit_health;
        self.hit_index = actor.index;
        self.hit_health = health;
        if row.in_combat {
            self.flags2 |= SW_COMBAT;
        } else {
            self.flags2 &= !SW_COMBAT;
        }
        seen && frame
            .in_combat
            .target
            .is_some_and(|target| actor.matches(target))
            && ((row.in_combat && !was_open) || health < was_health)
    }
    /// An attack on an NPC was refused by single-way combat. The content lets
    /// the bot attack only the NPC that last attacked it while that attack is
    /// less than 8 ticks old (`player_combat.rs2:115`; `npc_combat.rs2:367-370`
    /// sets it on every NPC attack), and that NPC changes from tick to tick
    /// when several NPCs hit the bot. So the reaction follows the content:
    /// attack an NPC that is hitting the bot and that the request may fight;
    /// else, when the request fights back NPC intruders, attack the NPC that
    /// holds the bot although the request does not list it (the listed target
    /// is suspended and comes back when the blocker dies, the way a player
    /// intruder is fought); else hold the attack for the window and send it
    /// again.
    ///
    /// The budget measures the engine's window, not raw refusals. The first
    /// refusal opens a window of `SINGLE_WAY_WINDOW` observed ticks and counts
    /// once; refusals inside it retarget but do not count. The fight ends
    /// (`single_way_window_close`) when the third window with a refusal closes
    /// and no hit landed on the engaged NPC in between. Refusals that arrive
    /// while a hold is running belong to the attack the hold already answers.
    pub(super) fn npc_single_way_refusal(&mut self, frame: &Frame<'_>, tick: u16) {
        // Only a fight that sends attacks reacts: a refusal read after the
        // fight ended or while it prepares belongs to no attack of this run.
        if !matches!(self.phase, Phase::Engage | Phase::Fight) || self.flags2 & PVP_HOLD != 0 {
            return;
        }
        if self.flags2 & SW_WINDOW == 0 {
            self.single_way_lines = self.single_way_lines.saturating_add(1);
            self.single_way_until = tick.wrapping_add(SINGLE_WAY_WINDOW);
            self.flags2 |= SW_WINDOW;
        }
        let mut attacker = select::single_way_attacker(
            &self.request,
            self.switch.pending().unwrap_or(self.active),
            frame,
            &self.threats,
            self.engaged,
        );
        let mut blocker = if self.request.intruder.npc == IntruderRule::FightBack {
            select::single_way_blocker(
                &self.request,
                self.switch.pending().unwrap_or(self.active),
                frame,
                &self.threats,
                self.engaged,
            )
        } else {
            None
        };
        // The NPC that attacked last holds the lock: every other NPC is
        // refused while it attacks. Fight that one, listed or not.
        if let (Some(listed), Some(other)) = (attacker, blocker) {
            if select::evidence_age(&self.threats, frame.tick, other)
                < select::evidence_age(&self.threats, frame.tick, listed)
            {
                attacker = None;
            } else {
                blocker = None;
            }
        }
        api::host_log!(
            api::hostlog::Category::ScriptTrace,
            api::hostlog::Level::Debug,
            "combat single-way refusal tick={tick} windows={} engaged={:?} suspended={:?} listed_attacker={attacker:?} blocker={blocker:?} threats={:?} hitting_bot={:?}",
            self.single_way_lines,
            self.engaged,
            self.suspended,
            // Formatted lazily, straight from the iterators: no vectors.
            std::fmt::from_fn(|out| out
                .debug_list()
                .entries(
                    self.threats
                        .iter(tick)
                        .map(|threat| (threat.actor.index, threat.ident))
                )
                .finish()),
            std::fmt::from_fn(|out| out
                .debug_list()
                .entries(
                    frame
                        .npcs
                        .iter()
                        .filter(|row| row.target.is_some_and(|target| {
                            target.kind == ActorKind::Player && target.index == frame.me()
                        }))
                        .map(|row| (row.index, row.r#type, row.in_combat, row.health))
                )
                .finish()),
        );
        if let Some(actor) = attacker {
            // A listed NPC is the fight again: nothing stays suspended behind it.
            self.suspended = None;
            self.engage(actor, frame);
            self.restore_spell_cursor();
            self.begin_refused_engagement();
        } else if let Some(actor) = blocker {
            if self.suspended.is_none() {
                self.suspended = self.engaged;
                self.suspended_type = self.engaged_type();
                self.park_spell_cursor();
            }
            if self.engage(actor, frame) {
                self.counters.intruders = self.counters.intruders.saturating_add(1);
            }
            self.begin_refused_engagement();
        } else {
            // Hold to the end of the window, never past it.
            self.pvp_hold_until = self.single_way_until;
            self.flags2 |= PVP_HOLD;
        }
    }
    /// Keep the listed target's place in the spell order while a blocker is
    /// fought, so interruptions do not restart the order at its first spell
    /// (each blast must hit Chronozon once).
    pub(super) fn park_spell_cursor(&mut self) {
        if let StyleState::Magic(state) = &mut self.style_state {
            state.park_cursor();
        }
    }
    pub(super) fn restore_spell_cursor(&mut self) {
        if let StyleState::Magic(state) = &mut self.style_state {
            state.restore_cursor();
        }
    }
    /// The refused click began no attack cycle, and the new target is a fresh
    /// engagement: its attack goes out now under the Engage rules.
    pub(super) fn begin_refused_engagement(&mut self) {
        self.schedule.refused(OpKind::Attack);
        self.phase = Phase::Engage;
        self.flags &= !ENGAGEMENT_ATTACK;
    }
    /// Close the refusal window once its ticks have passed. The fight ends as
    /// `SingleWayBlocked` when this was the third window in a row with a
    /// refusal and no landed hit: about three windows (24 ticks) without
    /// progress. A landed hit clears the window and the count first.
    pub(super) fn single_way_window_close(&mut self, tick: u16) {
        if self.flags2 & SW_WINDOW == 0 || !reached(tick, self.single_way_until) {
            return;
        }
        self.flags2 &= !SW_WINDOW;
        if self.single_way_lines >= SINGLE_WAY_END {
            api::host_log!(
                api::hostlog::Category::ScriptTrace,
                api::hostlog::Level::Debug,
                "combat single-way blocked tick={tick} engaged={:?} suspended={:?}",
                self.engaged,
                self.suspended,
            );
            self.finish(CombatEnd::Aborted(AbortReason::SingleWayBlocked), tick);
        }
    }
    pub(super) fn magic_refusal(&mut self, line: &str) {
        let Some(index) = self.magic().selected else {
            return;
        };
        let spell = &self.tables.selected().spells()[usize::from(index)];
        match magic::refusal(line, spell) {
            Some(Refusal::Spell) => self.deselect(true),
            Some(Refusal::Runes) => self.deselect(false),
            None => {}
        }
    }
}

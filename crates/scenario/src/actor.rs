//! Armed selected-actor records. Cached actor families retain their existing behavior.
use api::snapshot::{ActorChatStyle, ActorObservationView, ActorSelector, WorldTile};
use client_adapter::snapshot::actor_observation;
use client_adapter::Client;
use serde::Serialize;

const MAX_RECORDS: usize = 1024;

/// Identity and clock of one native sample. A slot is not a persistent spawn ID.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct ActorStamp {
    pub actor: ActorSelector,
    pub index: usize,
    pub session: u64,
    pub source_cycle: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActorRecord {
    ActorSample {
        #[serde(flatten)]
        stamp: ActorStamp,
        name: Option<String>,
        npc_type: Option<usize>,
        tile: WorldTile,
        network: WorldTile,
        animation: i32,
        animation_frame: i32,
        pose_animation: i32,
    },
    ActorStyle {
        #[serde(flatten)]
        stamp: ActorStamp,
        style: ActorChatStyle,
    },
    Overhead {
        #[serde(flatten)]
        stamp: ActorStamp,
        transition: &'static str,
        /// Observable transition that established freshness during this observation.
        #[serde(skip_serializing_if = "Option::is_none")]
        freshness: Option<&'static str>,
        /// Only message-start records own text. Countdown records reference them.
        text: Option<String>,
        message_record: Option<usize>,
        remaining_cycles: i32,
    },
    Unavailable {
        actor: ActorSelector,
        session: u64,
        source_cycle: i32,
    },
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ActorEvidence {
    pub records: Vec<ActorRecord>,
    pub overflowed: bool,
}

#[derive(Clone, Copy)]
struct Current {
    stamp: ActorStamp,
    scalar_record: usize,
    message_record: Option<usize>,
    style: ActorChatStyle,
    remaining: i32,
    decreased: bool,
    ended: bool,
}

/// Absent until an ObserveActor step runs. Unchanged samples retain no new storage.
#[derive(Default)]
pub struct ActorObserver {
    evidence: ActorEvidence,
    selected: Option<ActorSelector>,
    current: Option<Current>,
    unavailable: bool,
}

impl ActorObserver {
    fn push(&mut self, record: ActorRecord) -> Result<usize, &'static str> {
        if self.evidence.records.len() == MAX_RECORDS {
            self.evidence.overflowed = true;
            self.current = None;
            return Err("actor-observation-overflow");
        }
        let index = self.evidence.records.len();
        self.evidence.records.push(record);
        Ok(index)
    }

    fn text(&self, record: Option<usize>) -> Option<&str> {
        match self.evidence.records.get(record?)? {
            ActorRecord::Overhead { text, .. } => text.as_deref(),
            _ => None,
        }
    }

    fn same_actor(&self, previous: Current, sample: ActorObservationView<'_>) -> bool {
        previous.stamp.actor == sample.actor
            && previous.stamp.index == sample.index
            && previous.stamp.session == sample.session
            && matches!(&self.evidence.records[previous.scalar_record],
                ActorRecord::ActorSample { name, npc_type, .. }
                if name.as_deref() == sample.name && *npc_type == sample.npc_type)
    }

    fn same_pose(&self, previous: Current, sample: ActorObservationView<'_>) -> bool {
        matches!(&self.evidence.records[previous.scalar_record],
            ActorRecord::ActorSample { tile, network, animation, animation_frame, pose_animation, .. }
            if *tile == sample.tile && *network == sample.network
                && *animation == sample.animation && *animation_frame == sample.animation_frame
                && *pose_animation == sample.pose_animation)
    }

    /// The optional owner check precedes the selected-client read and all recording.
    pub fn observe(
        owner: Option<&mut Self>,
        client: &Client,
        selected: Option<ActorSelector>,
    ) -> Result<(), &'static str> {
        let Some(owner) = owner else { return Ok(()) };
        if owner.selected != selected {
            owner.selected = selected;
            owner.current = None;
            owner.unavailable = false;
        }
        let Some(actor) = selected else { return Ok(()) };
        if owner.evidence.overflowed {
            return Err("actor-observation-overflow");
        }
        let Some(sample) = actor_observation(client, Some(actor)) else {
            owner.current = None;
            if !owner.unavailable {
                owner.push(ActorRecord::Unavailable {
                    actor,
                    session: client.api_gens().session,
                    source_cycle: client.loop_cycle(),
                })?;
                owner.unavailable = true;
            }
            return Ok(());
        };
        owner.unavailable = false;
        owner.sample(sample)
    }

    fn sample(&mut self, sample: ActorObservationView<'_>) -> Result<(), &'static str> {
        let stamp = ActorStamp {
            actor: sample.actor,
            index: sample.index,
            session: sample.session,
            source_cycle: sample.source_cycle,
        };
        let previous = self.current.filter(|&old| self.same_actor(old, sample));
        let scalar_record = self.scalar_record_for(stamp, previous, sample)?;
        self.record_style_change(stamp, previous, sample)?;
        let active = sample.overhead_text.is_some() && sample.remaining_cycles > 0;
        let same_message = previous.is_some_and(|old| {
            !old.ended
                && self.text(old.message_record) == sample.overhead_text
                && sample.remaining_cycles <= old.remaining
        });
        let mut current = Current {
            stamp,
            scalar_record,
            message_record: None,
            style: sample.chat_style,
            remaining: sample.remaining_cycles,
            decreased: false,
            ended: false,
        };
        if active {
            if same_message {
                let old = previous.expect("same message requires a preceding sample");
                self.continue_same_message(stamp, old, sample, &mut current)?;
            } else {
                self.record_new_overhead(stamp, previous, sample, &mut current)?;
            }
        } else if let Some(old) = previous.filter(|old| old.message_record.is_some()) {
            self.record_cleared_overhead(stamp, old, sample, &mut current)?;
        }
        self.current = Some(current);
        Ok(())
    }

    /// Reuse the previous scalar record when the actor and pose are unchanged,
    /// else push a fresh ActorSample.
    fn scalar_record_for(
        &mut self,
        stamp: ActorStamp,
        previous: Option<Current>,
        sample: ActorObservationView<'_>,
    ) -> Result<usize, &'static str> {
        if let Some(old) = previous.filter(|&old| self.same_pose(old, sample)) {
            return Ok(old.scalar_record);
        }
        self.push(ActorRecord::ActorSample {
            stamp,
            name: sample.name.map(str::to_owned),
            npc_type: sample.npc_type,
            tile: sample.tile,
            network: sample.network,
            animation: sample.animation,
            animation_frame: sample.animation_frame,
            pose_animation: sample.pose_animation,
        })
    }

    /// Push a chat-style record when there is no previous sample or the style changed.
    fn record_style_change(
        &mut self,
        stamp: ActorStamp,
        previous: Option<Current>,
        sample: ActorObservationView<'_>,
    ) -> Result<(), &'static str> {
        if previous.is_none_or(|old| old.style != sample.chat_style) {
            self.push(ActorRecord::ActorStyle {
                stamp,
                style: sample.chat_style,
            })?;
        }
        Ok(())
    }

    /// Continue the same overhead message: carry its record, track the countdown
    /// decrease, and push a countdown record when the remaining cycles change.
    fn continue_same_message(
        &mut self,
        stamp: ActorStamp,
        old: Current,
        sample: ActorObservationView<'_>,
        current: &mut Current,
    ) -> Result<(), &'static str> {
        current.message_record = old.message_record;
        current.decreased = old.decreased
            || (sample.remaining_cycles < old.remaining
                && sample.source_cycle.wrapping_sub(old.stamp.source_cycle) > 0);
        if sample.remaining_cycles != old.remaining {
            self.push(ActorRecord::Overhead {
                stamp,
                transition: "countdown",
                freshness: None,
                text: None,
                message_record: old.message_record,
                remaining_cycles: sample.remaining_cycles,
            })?;
        }
        Ok(())
    }

    /// Push a new overhead record, computing its freshness and transition labels.
    fn record_new_overhead(
        &mut self,
        stamp: ActorStamp,
        previous: Option<Current>,
        sample: ActorObservationView<'_>,
        current: &mut Current,
    ) -> Result<(), &'static str> {
        let freshness = previous
            .filter(|old| sample.source_cycle.wrapping_sub(old.stamp.source_cycle) > 0)
            .and_then(|old| self.overhead_freshness(old, sample));
        current.message_record = Some(self.push(ActorRecord::Overhead {
            stamp,
            transition: overhead_transition(freshness, previous),
            freshness,
            text: sample.overhead_text.map(str::to_owned),
            message_record: None,
            remaining_cycles: sample.remaining_cycles,
        })?);
        Ok(())
    }

    /// The freshness reason a newly active overhead text earned, if any.
    fn overhead_freshness(
        &self,
        old: Current,
        sample: ActorObservationView<'_>,
    ) -> Option<&'static str> {
        if old.message_record.is_none() || old.ended || old.remaining <= 0 {
            Some("text_became_active")
        } else if self.text(old.message_record) != sample.overhead_text {
            Some("text_changed")
        } else if sample.remaining_cycles > old.remaining {
            Some("countdown_restarted")
        } else {
            None
        }
    }

    /// The overhead text cleared: carry its record, mark expiry when the countdown
    /// ran out, and push an expired/cleared record.
    fn record_cleared_overhead(
        &mut self,
        stamp: ActorStamp,
        old: Current,
        sample: ActorObservationView<'_>,
        current: &mut Current,
    ) -> Result<(), &'static str> {
        current.message_record = old.message_record;
        current.decreased = old.decreased;
        current.ended = old.ended
            || (old.decreased
                && sample.remaining_cycles == 0
                && sample.overhead_text.is_none()
                && sample.source_cycle.wrapping_sub(old.stamp.source_cycle) > 0);
        if !old.ended {
            self.push(ActorRecord::Overhead {
                stamp,
                transition: if current.ended { "expired" } else { "cleared" },
                freshness: None,
                text: None,
                message_record: old.message_record,
                remaining_cycles: sample.remaining_cycles,
            })?;
            if !current.ended {
                current.message_record = None;
            }
        }
        Ok(())
    }

    pub(crate) fn holds(&self, proof: crate::Proof) -> bool {
        if self.evidence.overflowed {
            return false;
        }
        let Some(current) = self.current else {
            return false;
        };
        if !matches!(
            current
                .message_record
                .and_then(|index| self.evidence.records.get(index)),
            Some(ActorRecord::Overhead {
                freshness: Some(_),
                ..
            })
        ) {
            return false;
        }
        match proof {
            crate::Proof::ActorChatStyle {
                actor,
                colour,
                effect,
            } => {
                current.stamp.actor == actor
                    && current.remaining > 0
                    && !current.ended
                    && current.message_record.is_some()
                    && current.style == ActorChatStyle { colour, effect }
            }
            crate::Proof::OverheadText { actor, text } => {
                current.stamp.actor == actor
                    && current.remaining > 0
                    && !current.ended
                    && self.text(current.message_record) == Some(text)
            }
            crate::Proof::OverheadTextLifetime { actor, text } => {
                current.stamp.actor == actor
                    && current.ended
                    && self.text(current.message_record) == Some(text)
            }
            _ => false,
        }
    }

    pub fn into_evidence(self) -> ActorEvidence {
        self.evidence
    }
}

/// The transition label for a newly pushed overhead record.
fn overhead_transition(freshness: Option<&'static str>, previous: Option<Current>) -> &'static str {
    if freshness.is_none() {
        "present_at_arm"
    } else if previous.is_some_and(|old| old.message_record.is_some()) {
        "replaced"
    } else {
        "appeared"
    }
}

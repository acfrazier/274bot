use super::*;

/// The edge and its chosen crossing-dialogue answer, for the choice-page helper.
struct ChoiceState<'a> {
    edge: &'a TransportEdge,
    answer: Option<api::crossing_dialogue::Answer>,
}

fn choice_kind_label(kind: TransportKind, has_dialogue: bool) -> &'static str {
    if has_dialogue {
        "crossing dialogue loc"
    } else {
        match kind {
            TransportKind::SpiritTree => "spirit tree",
            TransportKind::Teleport => "jewellery",
            TransportKind::Door => "door",
            _ => "npc",
        }
    }
}

fn crossing_choice_and_answer<'a>(
    dialogue: Option<&'a api::crossing_dialogue::CrossingDialogue>,
    dialogue_active: bool,
    prefer: &[std::sync::Arc<str>],
) -> (
    Option<Result<&'a api::crossing_dialogue::Answer, api::crossing_dialogue::AmbiguousAnswers>>,
    Option<&'a api::crossing_dialogue::Answer>,
) {
    let chosen = if dialogue_active {
        dialogue.map(|row| row.answer_for(prefer))
    } else {
        None
    };
    let answer = match chosen.as_ref() {
        Some(Ok(answer)) => Some(*answer),
        _ => None,
    };
    (chosen, answer)
}

impl FollowRun {
    pub(crate) fn drive_hop_dialogue<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        if let Some(outcome) = self.drive_refusal_gate(d, snapshot, hop, edge, options) {
            return Some(outcome);
        }
        if guidor_gate_search_page(edge, snapshot) {
            let _ = Interactions::new(snapshot, d).continue_dialog(None);
            return None;
        }
        self.drive_crossing_dialogue(d, snapshot, hop, edge, options)
    }

    fn drive_refusal_gate<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        hop.refusal_watch?;
        let matched = poll_gate_refusal_dialog(d, snapshot, hop, options, self.budget)?;
        let watch = hop
            .refusal_watch
            .expect("a matched refusal has an active watch");
        let gates = edge
            .quest_gates
            .as_ref()
            .expect("a refusal watch requires authored quest gates")
            .shared_gates();
        fire_leg(options, &hop.leg, LegPhase::Failed);
        Some(TravelOutcome::GateRefused {
            at: here(snapshot),
            leg: self.leg_index,
            crossing: watch.crossing,
            gates,
            matched,
        })
    }

    fn drive_crossing_dialogue<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let here = here(snapshot);
        let npc_hop = npc_backed(edge);
        let dialogue = crossing_dialogue(edge, options);
        let dialogue_active = snapshot.chat_continue_component_id() != -1
            || !snapshot.chat_options().is_empty()
            || self.dialogue.finished;
        let prefer = options
            .crossing_dialogue_prefer
            .as_deref()
            .map_or(&[][..], |prefer| &prefer[..]);
        let (chosen, answer) = crossing_choice_and_answer(dialogue, dialogue_active, prefer);
        if hop.refusal_watch.is_none() && drives_hop_dialogs(edge, options) {
            if let Some(Err(ambiguous)) = &chosen {
                let why = BlockedWhy::AmbiguousCrossingDialogue(ambiguous.clone());
                api::host_log!(Category::NavEvent, Level::Warn, "{why}");
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why,
                });
            }
            if answer.is_some_and(|answer| answer.shows_last_page(snapshot.chat_modal_texts())) {
                self.dialogue.finished = true;
            }
            if npc_hop
                && (snapshot.chat_continue_component_id() != -1
                    || !snapshot.chat_options().is_empty()
                    || snapshot.modals().main == GLIDER_MAP_ROOT)
            {
                hop.npc_recovery.dialog_started = true;
            }
            let answer = answer.cloned();
            if let Some(outcome) =
                self.drive_crossing_chat(d, snapshot, hop, ChoiceState { edge, answer }, options)
            {
                return Some(outcome);
            }
        }
        None
    }

    fn drive_crossing_chat<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        state: ChoiceState<'_>,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let edge = state.edge;
        if snapshot.chat_continue_component_id() != -1 {
            let mut ix = Interactions::new(snapshot, d);
            if matches!(ix.continue_dialog(None), SendResult::Sent { .. }) {
                api::host_log!(
                    Category::NavEvent,
                    Level::Info,
                    "continued the npc {} dialog",
                    edge.loc_id
                );
            }
        } else if !snapshot.chat_options().is_empty() {
            if let Some(outcome) = self.drive_choice_page(d, snapshot, hop, state, options) {
                return Some(outcome);
            }
        } else if snapshot.modals().main == GLIDER_MAP_ROOT {
            self.drive_glider_page(d, snapshot, hop, edge);
        }
        None
    }

    fn drive_choice_page<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        state: ChoiceState<'_>,
        options: &mut TravelOptions<'_>,
    ) -> Option<TravelOutcome> {
        let here = here(snapshot);
        let dialogue = crossing_dialogue(state.edge, options);
        let mut ix = Interactions::new(snapshot, d);
        let page = chat_page_key(snapshot);
        if hop.dialog_page.as_deref() == Some(page.as_str()) {
            return None;
        }
        let choice = match (dialogue, state.answer.as_ref()) {
            (Some(_), answer) => answer.and_then(|answer| answer.answer(snapshot.chat_options())),
            (None, _) => hop_dialog_choice(
                &hop.leg,
                options.teleports,
                options.edges,
                snapshot.chat_options(),
            ),
        };
        let Some(choice) = choice else {
            if state.edge.kind == TransportKind::Door || dialogue.is_some() {
                fire_leg(options, &hop.leg, LegPhase::Failed);
                return Some(TravelOutcome::Blocked {
                    at: here,
                    leg: self.leg_index,
                    why: BlockedWhy::UnrecognizedJourneyDialogue,
                });
            }
            hop.npc_recovery.detail = Some(NpcHopBlockReason::UnrecognizedJourneyDialogue);
            return None;
        };
        if let Some(why) = door_hop_choice_blocked(state.edge, snapshot, choice) {
            fire_leg(options, &hop.leg, LegPhase::Failed);
            return Some(TravelOutcome::Blocked {
                at: here,
                leg: self.leg_index,
                why,
            });
        }
        if matches!(ix.answer_choice(choice), SendResult::Sent { .. }) {
            hop.dialog_page = Some(page);
            if state.answer.is_some_and(|answer| answer.ends_with_choice()) {
                self.dialogue.finished = true;
            }
            api::host_log!(
                Category::NavEvent,
                Level::Info,
                "answered choice {} for {} {}",
                choice,
                choice_kind_label(state.edge.kind, dialogue.is_some()),
                state.edge.loc_id
            );
        }
        None
    }

    fn drive_glider_page<D: Driver>(
        &mut self,
        d: &mut D,
        snapshot: &GameSnapshot,
        hop: &mut TransportHop,
        edge: &TransportEdge,
    ) {
        let Some(com) = dest_map_component(edge) else {
            return;
        };
        let page = format!("if:{com}");
        if hop.dialog_page.as_deref() == Some(page.as_str()) {
            return;
        }
        let Some(widget) = snapshot.widgets().iter().find(|w| w.component_id == com) else {
            return;
        };
        let mut ix = Interactions::new(snapshot, d);
        if matches!(ix.press(widget), SendResult::Sent { .. }) {
            hop.dialog_page = Some(page);
            api::host_log!(
                Category::NavEvent,
                Level::Info,
                "pressed glidermap {} for dest ({}, {}, {})",
                com,
                edge.to.x,
                edge.to.z,
                edge.to.level
            );
        }
    }

    /// Restart the loc once only when its selected content answer says the
    /// dialogue ended without crossing and the chat modal has closed.
    pub(crate) fn click_again_after_dialogue(
        &mut self,
        snapshot: &GameSnapshot,
        hop: &TransportHop,
        options: &TravelOptions<'_>,
    ) -> Option<Poll> {
        let Leg::Transport { edge } = &hop.leg else {
            return None;
        };
        let dialogue = crossing_dialogue(edge, options)?;
        let prefer = options
            .crossing_dialogue_prefer
            .as_deref()
            .map_or(&[][..], |prefer| &prefer[..]);
        let answer = dialogue.answer_for(prefer).ok()?;
        if hop.approach.is_some()
            || !self.dialogue.finished
            || snapshot.modals().chat != -1
            || self.dialogue.clicks >= answer.then.extra_clicks()
        {
            return None;
        }
        self.dialogue.clicks += 1;
        self.dialogue.finished = false;
        self.requeue_transport(Leg::Transport { edge: edge.clone() });
        api::host_log!(
            Category::NavEvent,
            Level::Info,
            "crossing dialogue for loc {} ended without the crossing; clicking again ({}/{})",
            edge.loc_id,
            self.dialogue.clicks,
            answer.then.extra_clicks()
        );
        Some(Poll::Watching)
    }
}

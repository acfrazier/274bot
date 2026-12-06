use super::*;
use scenario::tutorial::{
    chat_baseline, parse_tutorial_reply, TUTORIAL_COMPLETE, TUTORIAL_GETVAR, TUTORIAL_SETVAR,
};

/// Send one guarded account preamble cheat command.
fn send_cheat(client: &mut Client, command: &str) -> Result<(), String> {
    api::interact::cheat(client, command)
        .is_sent()
        .then_some(())
        .ok_or_else(|| "guarded account preamble send was refused".to_owned())
}

/// Ask the account to set and then read back its tutorial varp.
fn get_tutorial(client: &mut Client) -> Result<(), String> {
    send_cheat(client, TUTORIAL_SETVAR)?;
    send_cheat(client, TUTORIAL_GETVAR)
}

/// Whether a tutorial completion reply was posted after the chat baseline.
fn tutorial_confirmed(snapshot: &GameSnapshot, chat: i32) -> bool {
    snapshot.chat_lines().iter().any(|line| {
        line.sequence > chat && parse_tutorial_reply(&line.text) == Some(TUTORIAL_COMPLETE)
    })
}

impl Role {
    /// Advance the account preamble state machine. True once the account is ready.
    pub(super) fn prepare_account(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        arm: &SlotArm,
    ) -> Result<bool, String> {
        let relog = self.options.preamble.is_some();
        match &state.preamble {
            Preamble::Begin if self.options.mainland => {
                self.begin_mainland(state, client, snapshot)?;
                Ok(false)
            }
            Preamble::Begin if relog => {
                self.begin_tutorial(state, client, snapshot)?;
                Ok(false)
            }
            Preamble::Begin | Preamble::Ready => Ok(true),
            Preamble::Mainland {
                session,
                player_info,
            } => {
                let (session, player_info) = (*session, *player_info);
                self.poll_mainland(state, client, snapshot, session, player_info, relog)
            }
            Preamble::PreRelog { session, chat } => {
                let (session, chat) = (*session, *chat);
                self.poll_pre_relog(state, snapshot, arm, session, chat)?;
                Ok(false)
            }
            Preamble::Relog {
                intent,
                before,
                sent,
            } => {
                let pending = (*intent, *before, *sent);
                self.poll_relog_preamble(state, client, snapshot, arm, pending)?;
                Ok(false)
            }
            Preamble::PostRelog { session, chat } => {
                let (session, chat) = (*session, *chat);
                self.poll_post_relog(state, snapshot, session, chat)
            }
        }
    }

    /// Start the guarded mainland hop before the tutorial preamble.
    pub(super) fn begin_mainland(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        // Existing guarded hop: api::interact::mainland_hop and the
        // Table runner's exact MAINLAND_LANDING check.
        let gens = snapshot.gens();
        send_cheat(client, &format!("tele {}", api::interact::OFF_ISLAND_TELE))?;
        send_cheat(client, TUTORIAL_SETVAR)?;
        state.preamble = Preamble::Mainland {
            session: gens.session,
            player_info: gens.player_info,
        };
        Ok(())
    }

    /// Start the tutorial preamble for a relog-only account.
    pub(super) fn begin_tutorial(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
    ) -> Result<(), String> {
        let gens = snapshot.gens();
        send_cheat(client, TUTORIAL_SETVAR)?;
        get_tutorial(client)?;
        state.preamble = Preamble::PreRelog {
            session: gens.session,
            chat: chat_baseline(snapshot),
        };
        Ok(())
    }

    /// Wait for the mainland landing tile, then continue to the tutorial or finish.
    pub(super) fn poll_mainland(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        session: SessionKey,
        player_info: u64,
        relog: bool,
    ) -> Result<bool, String> {
        let gens = snapshot.gens();
        if gens.session != session {
            return Err("mainland hop crossed an unowned session".into());
        }
        if gens.player_info > player_info && snapshot.tile() == Some(MAINLAND_LANDING) {
            state.record(json!({"preamble":"mainland","tile":MAINLAND_LANDING,"session":gens.session,"player_info":gens.player_info}))?;
            if !relog {
                state.preamble = Preamble::Ready;
                return Ok(true);
            }
            get_tutorial(client)?;
            state.preamble = Preamble::PreRelog {
                session: gens.session,
                chat: chat_baseline(snapshot),
            };
        }
        Ok(false)
    }

    /// Wait for the tutorial completion reply, then request the owned relog.
    pub(super) fn poll_pre_relog(
        &self,
        state: &mut State,
        snapshot: &GameSnapshot,
        arm: &SlotArm,
        session: SessionKey,
        chat: i32,
    ) -> Result<(), String> {
        if snapshot.gens().session != session {
            return Err("tutorial preamble crossed an unowned session".into());
        }
        if tutorial_confirmed(snapshot, chat) {
            let before = arm
                .session_key()
                .ok_or("tutorial preamble has no current session")?;
            let intent = arm
                .post_intent(Intent::RelogNow)
                .ok_or("tutorial relog was refused")?
                .generation();
            state.preamble = Preamble::Relog {
                intent,
                before,
                sent: Instant::now(),
            };
        }
        Ok(())
    }

    /// Wait for the owned relog to confirm, then reseed the tutorial varp.
    pub(super) fn poll_relog_preamble(
        &self,
        state: &mut State,
        client: &mut Client,
        snapshot: &GameSnapshot,
        arm: &SlotArm,
        pending: (IntentGeneration, SessionKey, Instant),
    ) -> Result<(), String> {
        let (intent, before, sent) = pending;
        if !arm.confirms_file_relog(intent, before) {
            if arm.session_key() != Some(before) || sent.elapsed() >= LOGOUT_CAP {
                return Err("tutorial preamble did not observe its owned relog".into());
            }
        } else if snapshot
            .side_tabs()
            .iter()
            .any(|tab| tab.index == 3 && tab.available)
        {
            get_tutorial(client)?;
            state.preamble = Preamble::PostRelog {
                session: snapshot.gens().session,
                chat: chat_baseline(snapshot),
            };
        }
        Ok(())
    }

    /// Wait for the tutorial completion reply after the reseed.
    pub(super) fn poll_post_relog(
        &self,
        state: &mut State,
        snapshot: &GameSnapshot,
        session: SessionKey,
        chat: i32,
    ) -> Result<bool, String> {
        if snapshot.gens().session != session {
            return Err("tutorial reseed crossed an unowned session".into());
        }
        if tutorial_confirmed(snapshot, chat) {
            state.record(json!({"preamble":"tutorial","session":snapshot.gens().session,"tutorial":TUTORIAL_COMPLETE}))?;
            state.preamble = Preamble::Ready;
            return Ok(true);
        }
        Ok(false)
    }
}

// Focused Client implementation slice.
use super::*;

mod accept;
mod connection;
mod handshake;
mod responses;

impl Client {
    pub fn adopt_from(&mut self, other: &mut Client) -> Result<(), ClientAdoptionError> {
        match (&self.session_profile, &other.session_profile) {
            (None, None)
                if self.transport == other.transport
                    && self.cheat_admission == other.cheat_admission => {}
            (Some(left), Some(right)) if left == right => {}
            _ => return Err(ClientAdoptionError::ProfileMismatch),
        }
        if !other.out.is_outbound() {
            return Err(ClientAdoptionError::SourcePacketNotOutbound);
        }
        if !self.out.is_outbound() {
            return Err(ClientAdoptionError::TargetPacketNotOutbound);
        }
        let Some(stream) = other.stream.take() else {
            return Err(ClientAdoptionError::NoLiveStream);
        };
        // Session baton carries the stream's revision with ISAAC/frame state
        // so size tables and dispatch cannot silently diverge midstream.
        if self.revision.is_377() != other.revision.is_377() {
            self.outbound = OutboundState::new(other.revision);
        }
        self.revision = other.revision;
        if let Some(trace) = &mut self.shell.ground_trace {
            trace.complete("session_transfer");
        }
        self.shell.ground_trace = None;
        self.stream = Some(stream);
        self.random_in = other.random_in.take();
        let mut out = std::mem::replace(&mut other.out, Packet::alloc_outbound(1));
        out.preserve_observer_from(&mut self.out);
        self.out = out;
        self.r#in = std::mem::replace(&mut other.r#in, Packet::alloc_inbound(1));
        self.ptype = std::mem::replace(&mut other.ptype, 0);
        self.ptype0 = std::mem::replace(&mut other.ptype0, 0);
        self.ptype1 = std::mem::replace(&mut other.ptype1, 0);
        self.ptype2 = std::mem::replace(&mut other.ptype2, 0);
        self.psize = std::mem::replace(&mut other.psize, 0);
        self.session_frames = std::mem::take(&mut other.session_frames);
        self.recent_frames = std::mem::take(&mut other.recent_frames);
        self.baton = true;
        Ok(())
    }

    pub fn write_login_block(&mut self, seed: [i32; 4], username: &str, password: &str) {
        if self.revision.is_377() {
            super::super::outbound_377::write_login_block(
                &mut self.out,
                seed,
                self.login_uid,
                username,
                password,
            );
            return;
        }
        self.out.pos = 0;
        self.out.p1(10);
        self.out.p4(seed[0]);
        self.out.p4(seed[1]);
        self.out.p4(seed[2]);
        self.out.p4(seed[3]);
        self.out.p4(self.login_uid);
        self.out.pjstr(username);
        self.out.pjstr(password);
    }

    pub fn set_login_deadline(&mut self, deadline: Instant) {
        self.login_deadline = Some(deadline);
    }

    pub fn set_login_cancel(&mut self, cancel: LoginCancel) {
        self.login_cancel = Some(cancel);
    }

    pub fn login(
        &mut self,
        username: &str,
        password: &str,
        reconnect: bool,
    ) -> Result<(), LoginError> {
        handshake::login(self, username, password, reconnect)
    }

    pub(crate) fn fail_title_login(&mut self, e: LoginError, reconnect: bool) -> LoginError {
        if !reconnect {
            self.login_mes1.clone_from(&e.mes1);
            self.login_mes2.clone_from(&e.mes2);
            self.loginscreen = 2;
        }
        e
    }
}

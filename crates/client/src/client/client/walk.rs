// Focused Client implementation slice.
use super::*;

mod movement;

#[derive(Debug, Clone, Copy, Default)]
pub struct TryMoveArgs {
    pub src_x: i32,
    pub src_z: i32,
    pub dx: i32,
    pub dz: i32,
    pub try_nearest: bool,
    pub loc_width: i32,
    pub loc_length: i32,
    pub loc_angle: i32,
    pub loc_shape: i32,
    pub forceapproach: i32,
    pub move_type: i32,
}

impl Client {
    #[expect(
        non_snake_case,
        reason = "Java/TS `tryMove` name kept for the RawClient mapping; called by client-adapter and the integration tests"
    )]
    pub fn tryMove(&mut self, args: TryMoveArgs) -> bool {
        let target = movement::TryMoveTarget {
            src_x: args.src_x,
            src_z: args.src_z,
            dx: args.dx,
            dz: args.dz,
            try_nearest: args.try_nearest,
            loc_width: args.loc_width,
            loc_length: args.loc_length,
            loc_angle: args.loc_angle,
            loc_shape: args.loc_shape,
            forceapproach: args.forceapproach,
        };
        let mut scratch = scene_residency::TryMoveScratch::acquire();
        let Some(route) = self.try_move_route(&target, &mut scratch) else {
            return false;
        };
        let waypoints = Self::move_waypoints(&mut scratch, &route, &target);
        self.write_move_trace(&waypoints, args.move_type);
        self.write_move_packet(&waypoints, args.move_type)
    }

    pub fn tcp_in(&mut self) -> bool {
        match self.read_packet() {
            Ok(true) => {
                // `handle_packet` takes the payload out of `self` (it is
                // callable with an external packet in tests), so swap the
                // `in` buffer out for the dispatch and put it back.
                let ptype = self.ptype;
                let psize = self.psize;
                let mut packet = std::mem::replace(&mut self.r#in, Packet::alloc_inbound(1));
                self.handle_packet(ptype, &mut packet);
                self.r#in = packet;
                // Recorded after dispatch: a protocol error inside it
                // reports the frames before the failing one.
                self.recent_frames.push(ptype, psize);
                self.session_frames += 1;
                true
            }
            Ok(false) => false,
            Err(error) => {
                let transport = self.record_read_exit(&error);
                if error.kind() == io::ErrorKind::Other && !transport {
                    // Java `catch (Exception)`: report and log out. A plain
                    // `Other` here is the oversized psize/AIOOBE equivalent;
                    // WSS/TLS errors carry a transport observation instead.
                    eprintln!("T2 - {},{},{}", self.ptype, self.ptype1, self.ptype2);
                    self.record_session_exit(self.protocol_error("T2", self.ptype));
                    self.logout();
                } else {
                    self.lost_con();
                }
                true
            }
        }
    }

    pub(crate) fn read_packet(&mut self) -> io::Result<bool> {
        let Some(mut stream) = self.stream.take() else {
            return Ok(false);
        };
        let result = self.read_packet_from(&mut stream);
        self.stream = Some(stream);
        result
    }

    fn read_packet_from(&mut self, stream: &mut ClientStream) -> io::Result<bool> {
        let available = stream.available()?;
        if available == 0 {
            return Ok(false);
        }
        if !self.read_packet_header(stream, available)? {
            return Ok(false);
        }
        self.read_packet_payload(stream)
    }

    fn read_packet_header(
        &mut self,
        stream: &mut ClientStream,
        mut available: i32,
    ) -> io::Result<bool> {
        if self.ptype == -1 {
            self.r#in.clear_frame_end();
            available -= Self::read_packet_opcode(
                stream,
                &mut self.r#in,
                &mut self.random_in,
                self.revision,
                &mut self.ptype,
                &mut self.psize,
            )?;
        }
        if self.psize == -1 {
            if available <= 0 {
                return Ok(false);
            }
            available -= Self::read_packet_size_1(stream, &mut self.r#in, &mut self.psize)?;
        }
        if self.psize == -2 {
            if available <= 1 {
                return Ok(false);
            }
            available -= Self::read_packet_size_2(stream, &mut self.r#in, &mut self.psize)?;
        }
        Ok(available >= self.psize)
    }

    fn read_packet_payload(&mut self, stream: &mut ClientStream) -> io::Result<bool> {
        let psize = self.psize as usize;
        if psize > self.r#in.length() {
            return Err(io::Error::other("packet exceeds in buffer"));
        }
        self.r#in.pos = 0;
        stream.read_bytes(self.r#in.data_mut(), 0, psize)?;
        self.r#in.set_frame_end(psize);
        self.last_response = Some(Instant::now());
        self.ptype2 = self.ptype1;
        self.ptype1 = self.ptype0;
        self.ptype0 = self.ptype;
        Ok(true)
    }

    fn read_packet_opcode(
        stream: &mut ClientStream,
        input: &mut Packet,
        random: &mut Option<Isaac>,
        revision: ClientRevision,
        packet_type: &mut i32,
        packet_size: &mut i32,
    ) -> io::Result<i32> {
        stream.read_bytes(input.data_mut(), 0, 1)?;
        let opcode = input.data()[0] as i32 & 0xff;
        let opcode = match random {
            Some(random) => opcode.wrapping_sub(random.next_int()) & 0xff,
            None => opcode,
        };
        *packet_type = opcode;
        *packet_size = revision.server_prot_sizes()[opcode as usize];
        Ok(1)
    }

    fn read_packet_size_1(
        stream: &mut ClientStream,
        input: &mut Packet,
        packet_size: &mut i32,
    ) -> io::Result<i32> {
        stream.read_bytes(input.data_mut(), 0, 1)?;
        *packet_size = input.data()[0] as i32 & 0xff;
        Ok(1)
    }

    fn read_packet_size_2(
        stream: &mut ClientStream,
        input: &mut Packet,
        packet_size: &mut i32,
    ) -> io::Result<i32> {
        stream.read_bytes(input.data_mut(), 0, 2)?;
        input.pos = 0;
        *packet_size = input.g2();
        Ok(2)
    }
}

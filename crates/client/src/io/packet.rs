// Port of `~/experiments/Server/webclient/src/io/Packet.ts` lines 1–275
// (p1Enc and rsaenc are ported separately). CRC is bit-identical to the TS
// table; all value math uses i32 wrapping like JS `| 0`.
use std::cell::RefCell;
use std::num::NonZeroUsize;
use std::sync::Arc;

use num_bigint::BigUint;

use super::isaac::Isaac;

mod codec;

/// Observes completed encrypted output packets without changing their bytes.
///
/// Packet bodies use their revision-specific descriptor: a nonnegative value
/// is a fixed body length, `-1` is a one-byte variable-length prefix, and `-2`
/// is a two-byte variable-length prefix.
pub trait PacketObserver: Send + Sync {
    /// Returns the revision-specific body-length descriptor for this opcode.
    fn packet_body_length(&self, opcode: u8) -> i16;

    /// Reports one completed encoded packet, including its opcode and length
    /// prefix.
    fn packet_committed(&self, opcode: u8, encoded_length: usize);

    /// Reports the observed player-info tick and current session boundary.
    fn observed_tick(&self, _tick: u64, _session: u64) {}

    /// Reports an accepted local edit that may encode no packet.
    fn foreign_local_input(&self) {}

    /// Returns the observer's monotonic count of all committed packet types.
    fn committed_packet_count(&self) -> Option<u64> {
        None
    }
}

#[derive(Clone, Copy)]
struct PacketObservation {
    opcode: u8,
    body_start: NonZeroUsize,
    body_length: i16,
}
struct ObserverState {
    observer: Arc<dyn PacketObserver>,
    observation: Option<PacketObservation>,
}

enum PacketRole {
    General,
    Inbound,
    InboundFrame(usize),
    Outbound,
    OutboundObserved(Box<ObserverState>),
}

const CRC32_POLYNOMIAL: u32 = 0xedb8_8320;

const BITMASK: [i32; 33] = {
    let mut m = [0i32; 33];
    let mut i = 0;
    while i < 32 {
        m[i] = (1i32 << i).wrapping_sub(1);
        i += 1;
    }
    m[32] = -1;
    m
};

const CRC_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut remainder = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if remainder & 1 == 1 {
                remainder = (remainder >> 1) ^ CRC32_POLYNOMIAL;
            } else {
                remainder >>= 1;
            }
            bit += 1;
        }
        table[i] = remainder;
        i += 1;
    }
    table
};

// Packet pool: thread-local lists for now (moved onto Client in Task 10).
thread_local! {
    static CACHE_MIN: RefCell<Vec<Packet>> = const { RefCell::new(Vec::new()) };
    static CACHE_MID: RefCell<Vec<Packet>> = const { RefCell::new(Vec::new()) };
    static CACHE_MAX: RefCell<Vec<Packet>> = const { RefCell::new(Vec::new()) };
}

pub struct Packet {
    data: Vec<u8>,
    pub pos: usize,
    pub bit_pos: usize,
    pub random: Option<Isaac>,
    role: PacketRole,
}

impl Packet {
    pub fn new(data: Vec<u8>) -> Self {
        Packet {
            data,
            pos: 0,
            bit_pos: 0,
            random: None,
            role: PacketRole::General,
        }
    }

    /// Sets the optional observer for completed encrypted output packets.
    ///
    /// # Panics
    ///
    /// Panics when attaching an observer to an inbound packet.
    pub fn set_observer(&mut self, observer: Option<Arc<dyn PacketObserver>>) {
        assert!(
            !matches!(
                &self.role,
                PacketRole::Inbound | PacketRole::InboundFrame(_)
            ) || observer.is_none(),
            "cannot observe encrypted output on an inbound packet"
        );
        let role = std::mem::replace(&mut self.role, PacketRole::General);
        self.role = match (role, observer) {
            (PacketRole::General, Some(observer)) | (PacketRole::Outbound, Some(observer)) => {
                PacketRole::OutboundObserved(Box::new(ObserverState {
                    observer,
                    observation: None,
                }))
            }
            (PacketRole::OutboundObserved(mut state), Some(observer)) => {
                state.observer = observer;
                state.observation = None;
                PacketRole::OutboundObserved(state)
            }
            (PacketRole::OutboundObserved(_), None) => PacketRole::Outbound,
            (role, None) => role,
            (_, Some(_)) => unreachable!("inbound observer attachment was rejected above"),
        };
    }

    /// Keep the receiving slot's observation identity across socket adoption.
    pub(crate) fn preserve_observer_from(&mut self, previous: &mut Self) {
        assert!(
            !matches!(
                &self.role,
                PacketRole::Inbound | PacketRole::InboundFrame(_)
            ),
            "cannot preserve an output observer into an inbound packet"
        );
        assert!(
            matches!(
                &previous.role,
                PacketRole::Outbound | PacketRole::OutboundObserved(_)
            ),
            "observer identity must come from an outbound packet"
        );
        let previous_role = std::mem::replace(&mut previous.role, PacketRole::Outbound);
        let observer_state = match previous_role {
            PacketRole::OutboundObserved(mut state) => {
                state.observation = None;
                Some(state)
            }
            PacketRole::Outbound => None,
            _ => unreachable!("outbound role was checked above"),
        };
        self.role = observer_state
            .map(PacketRole::OutboundObserved)
            .unwrap_or(PacketRole::Outbound);
    }

    /// Returns whether an encrypted-output observer is installed.
    pub fn has_observer(&self) -> bool {
        matches!(&self.role, PacketRole::OutboundObserved(_))
    }

    /// Whether this packet still carries a client outbound role.
    pub(crate) fn is_outbound(&self) -> bool {
        matches!(
            &self.role,
            PacketRole::Outbound | PacketRole::OutboundObserved(_)
        )
    }

    fn observer(&self) -> Option<&Arc<dyn PacketObserver>> {
        match &self.role {
            PacketRole::OutboundObserved(state) => Some(&state.observer),
            _ => None,
        }
    }

    /// Finalizes a variable-length packet after its caller has finished
    /// encoding it. Incomplete or mismatched packets are not reported.
    pub fn finish_packet(&mut self) {
        self.finish_observation(true);
    }

    /// Reports an input observation boundary to the optional host observer.
    pub fn observe_tick(&self, tick: u64, session: u64) {
        if let Some(observer) = self.observer() {
            observer.observed_tick(tick, session);
        }
    }

    /// Reads the installed observer's count without copying packet or cipher data.
    pub fn committed_packet_count(&self) -> Option<u64> {
        self.observer()?.committed_packet_count()
    }

    /// Reports a local prompt edit without treating it as a committed packet.
    pub fn observe_foreign_local_input(&self) {
        if let Some(observer) = self.observer() {
            observer.foreign_local_input();
        }
    }

    fn observe_progress(&mut self) {
        if self.has_observer() {
            self.finish_observation(false);
        }
    }

    fn finish_observation(&mut self, variable_is_final: bool) {
        let observation = match &self.role {
            PacketRole::OutboundObserved(state) => state.observation,
            _ => None,
        };
        let Some(observation) = observation else {
            return;
        };
        let Some(body_length) = self.pos.checked_sub(observation.body_start.get()) else {
            return;
        };
        let encoded_length = body_length + 1;
        let complete = match observation.body_length {
            body_length if body_length >= 0 => encoded_length == 1 + body_length as usize,
            -1 if variable_is_final && encoded_length >= 2 => {
                self.data[observation.body_start.get()] as usize == encoded_length - 2
            }
            -2 if variable_is_final && encoded_length >= 3 => {
                u16::from_be_bytes([
                    self.data[observation.body_start.get()],
                    self.data[observation.body_start.get() + 1],
                ]) as usize
                    == encoded_length - 3
            }
            _ => false,
        };
        if complete {
            if let PacketRole::OutboundObserved(state) = &mut self.role {
                state.observation = None;
                state
                    .observer
                    .packet_committed(observation.opcode, encoded_length);
            }
        }
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn data_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    pub fn length(&self) -> usize {
        self.data.len()
    }

    pub fn available(&self) -> usize {
        self.frame_end().unwrap_or(self.data.len()) - self.pos
    }

    /// Restrict reads to the exact bytes of the current wire frame. The
    /// backing allocation is intentionally reusable, so handlers must not see
    /// bytes left by a previous, longer packet.
    ///
    /// # Panics
    ///
    /// Panics if called on an outbound packet or if `end` exceeds the buffer.
    pub fn set_frame_end(&mut self, end: usize) {
        assert!(
            !matches!(
                &self.role,
                PacketRole::Outbound | PacketRole::OutboundObserved(_)
            ),
            "cannot apply an inbound frame bound to an outbound packet"
        );
        assert!(end <= self.data.len());
        self.role = PacketRole::InboundFrame(end);
    }

    pub fn clear_frame_end(&mut self) {
        if matches!(&self.role, PacketRole::InboundFrame(_)) {
            self.role = PacketRole::Inbound;
        }
    }

    pub fn frame_end(&self) -> Option<usize> {
        match &self.role {
            PacketRole::InboundFrame(end) => Some(*end),
            _ => None,
        }
    }

    fn assert_can_read(&self, length: usize) {
        assert!(self
            .pos
            .checked_add(length)
            .is_some_and(|end| end <= self.frame_end().unwrap_or(self.data.len())));
    }

    pub fn getcrc(src: &[u8], offset: usize, length: usize) -> i32 {
        let mut crc = 0xffff_ffffu32;
        for i in offset..length {
            crc = (crc >> 8) ^ CRC_TABLE[((crc ^ src[i] as u32) & 0xff) as usize];
        }
        (!crc) as i32
    }

    fn allocation_capacity(kind: i32) -> usize {
        match kind {
            0 => 100,
            1 => 5000,
            _ => 30000,
        }
    }

    #[cfg(feature = "render-test-hooks")]
    pub fn render_test_capacities() -> [usize; 3] {
        [
            Self::allocation_capacity(0),
            Self::allocation_capacity(1),
            Self::allocation_capacity(2),
        ]
    }

    pub fn alloc(kind: i32) -> Packet {
        let cached = match kind {
            0 => CACHE_MIN.with(|c| c.borrow_mut().pop()),
            1 => CACHE_MID.with(|c| c.borrow_mut().pop()),
            _ => CACHE_MAX.with(|c| c.borrow_mut().pop()),
        };
        if let Some(mut p) = cached {
            p.pos = 0;
            p.role = PacketRole::General;
            return p;
        }
        Packet::new(vec![0; Self::allocation_capacity(kind)])
    }

    pub(crate) fn alloc_inbound(kind: i32) -> Packet {
        let mut packet = Self::alloc(kind);
        packet.role = PacketRole::Inbound;
        packet
    }

    pub(crate) fn alloc_outbound(kind: i32) -> Packet {
        let mut packet = Self::alloc(kind);
        packet.role = PacketRole::Outbound;
        packet
    }

    pub fn release(mut self) {
        self.role = PacketRole::General;
        match self.data.len() {
            100 => CACHE_MIN.with(|c| {
                let mut cache = c.borrow_mut();
                if cache.len() < 1000 {
                    cache.push(self);
                }
            }),
            5000 => CACHE_MID.with(|c| {
                let mut cache = c.borrow_mut();
                if cache.len() < 250 {
                    cache.push(self);
                }
            }),
            30000 => CACHE_MAX.with(|c| {
                let mut cache = c.borrow_mut();
                if cache.len() < 50 {
                    cache.push(self);
                }
            }),
            _ => {}
        }
    }
}

#[cfg(test)]
mod observer_memory_tests {
    use super::*;

    #[test]
    fn packet_observer_layout_preserves_base_packet_and_client_sizes() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!(std::mem::size_of::<PacketObservation>(), 16);
            assert_eq!(std::mem::size_of::<ObserverState>(), 32);
            assert_eq!(std::mem::size_of::<PacketRole>(), 16);
            assert_eq!(std::mem::size_of::<Packet>(), 2128);
        }
        let packet_size = std::mem::size_of::<Packet>();
        let client_size = std::mem::size_of::<crate::client::Client>();
        let nav_debug_fields = std::mem::size_of::<Option<crate::render::budget::BudgetCharge>>()
            + std::mem::size_of::<Option<crate::render::budget::RenderLimit>>();
        println!(
            "S3 client memory: packet={packet_size} client={client_size} nav_debug_fields={nav_debug_fields}"
        );
        // The whole per-slot Client, 28,872 B measured on both Linux (the CI
        // lane) and macOS before the nav-debug budget fields (`nav_debug_fields`
        // above). The inventory's rule allows +8% rounded to an
        // 8-byte boundary: 28,872 * 1.08 = 31,181.8 -> 31,184 B. This also
        // covers other 64-bit targets; a smaller layout passes the ceiling.
        #[cfg(target_pointer_width = "64")]
        assert!(
            client_size <= 31_184,
            "Client grew to {client_size} B (measured 28,872 B; limit 31,184 B)"
        );
    }
}

#[cfg(test)]
mod outbound_memory_tests {
    use crate::client::{ClientConfig, ClientNpc, ClientPlayer, MiniMenuAction};
    use crate::io::{map_client_prot, ClientProt, ClientProt377, ClientRevision};
    use crate::test_allocator::COUNT;

    const WARM_WRITES: usize = 128;
    const R274_WARM_ALLOCATION_BASELINE: usize = WARM_WRITES;
    const R289_WARM_ALLOCATION_BASELINE: usize = WARM_WRITES;
    const R377_WARM_ALLOCATION_BASELINE: usize = WARM_WRITES;

    fn allocations(f: impl FnOnce()) -> usize {
        COUNT.with(|count| count.set(Some(0)));
        f();
        COUNT.with(|count| count.replace(None).expect("allocation counter is active"))
    }

    fn assert_revision_outbound_allocation_gate(revision: ClientRevision) -> usize {
        let (mut client, _environment) = crate::client::test_support::isolated_client(
            ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: true,
                lowmem: false,
            },
            revision,
        );
        crate::client::client::seed_entity_arrays(&mut client);
        client.ingame = true;
        client.local_player = Some(ClientPlayer::at(5, 5));
        client.npc[7] = Some(Box::new(ClientNpc::at(5, 5)));
        client.menu_action[0] = MiniMenuAction::OP_NPC1;
        client.menu_param_a[0] = 7;
        client.menu_param_b[0] = 10;
        client.menu_param_c[0] = 12;

        let expected_opcode = if revision == ClientRevision::R377 {
            ClientProt377::OPNPC1.id as u8
        } else {
            map_client_prot(revision, ClientProt::OPNPC1).id as u8
        };
        let expected_index = if revision == ClientRevision::R377 {
            [7, 0]
        } else {
            [0, 7]
        };
        for _ in 0..2 {
            client.out.pos = 0;
            client.doAction(0);
            assert!(client.out.pos >= 3, "the warmed action emits its packet");
            assert_eq!(
                &client.out.data()[client.out.pos - 3..client.out.pos],
                &[expected_opcode, expected_index[0], expected_index[1]]
            );
        }

        let mut writes = 0;
        let allocations = allocations(|| {
            for _ in 0..WARM_WRITES {
                client.out.pos = 0;
                client.doAction(0);
                writes += usize::from(client.out.pos >= 3);
            }
        });
        assert_eq!(writes, WARM_WRITES, "every warmed action writes a packet");

        allocations
    }

    #[test]
    fn outbound_warm_writes_stay_within_one_allocation_of_each_revision_baseline() {
        for (revision, allocations, baseline) in [
            (
                ClientRevision::R274,
                assert_revision_outbound_allocation_gate(ClientRevision::R274),
                R274_WARM_ALLOCATION_BASELINE,
            ),
            (
                ClientRevision::R289,
                assert_revision_outbound_allocation_gate(ClientRevision::R289),
                R289_WARM_ALLOCATION_BASELINE,
            ),
            (
                ClientRevision::R377,
                assert_revision_outbound_allocation_gate(ClientRevision::R377),
                R377_WARM_ALLOCATION_BASELINE,
            ),
        ] {
            eprintln!("{revision:?} outbound 128-write allocations: {allocations}");
            assert!(
                allocations <= baseline + 1,
                "{revision:?} outbound 128-write path exceeded its measured baseline plus one allocation of headroom: {allocations} > {}",
                baseline + 1
            );
        }
    }
}

#[cfg(test)]
mod rsa_encoding_tests {
    use super::*;

    #[test]
    fn rsaenc_omits_zero_top_byte_like_java_big_integer() {
        let mut raw = vec![0u8; 64];
        raw[1] = 0x7f;
        raw[63] = 0x2a;

        let mut packet = Packet::new(raw.clone());
        packet.pos = raw.len();
        let modulus = BigUint::from(1u8) << 512usize;
        let exponent = BigUint::from(1u8);
        packet.rsaenc(&modulus, &exponent);

        assert_eq!(packet.data[0], 63);
        assert_eq!(&packet.data[1..], &raw[1..]);
    }
}

// V11a: one owner per Guardian event.
//
// The real Guardian runs against a scripted client and claim source. Each test
// checks what the Guardian publishes (`claim`, `handling`, `acting`, `ours`,
// `hold`) and sends: a script that stops, pauses or fails returns its claim
// within one tick, a claim names the runtime that made it, the active event
// belongs to the current session, the toggle off publishes nothing, and the
// host emits nothing while a script owns the event.
use super::*;
use api::prot::Out;
use api::random::FightRead;
use client::client::{Client, ClientConfig, ClientPlayer, MiniMenuAction};
use client::config::if_type::{ComponentType, IfType, IfTypeMut};
use client::config::{Cache, LocType, NpcType, ObjType};
use client::dash3d::{ClientNpc, ClientObj};
use client::datastruct::LinkList;
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;

fn cfg() -> ClientConfig {
    ClientConfig {
        host: "127.0.0.1".into(),
        port: 43594,
        cache_dir: "/tmp".into(),
        members: true,
        lowmem: true,
    }
}

fn new_client() -> Client {
    let mut c = crate::prepare_client(
        cfg(),
        1,
        Arc::new(Cache::default()),
        Arc::new(vec![]),
        Vec::new(),
    );
    c.map_build_base_x = 0;
    c.map_build_base_z = 0;
    c.self_slot = 0;
    c
}

fn plant_player(c: &mut Client, name: &str, x: i32, z: i32) {
    let mut lp = ClientPlayer::at(x, z);
    lp.entity.x = x * 128 + 64;
    lp.entity.z = z * 128 + 64;
    lp.name = Some(name.to_string());
    c.local_player = Some(lp);
    c.ingame = true;
}

fn plant_npc(c: &mut Client, slot: usize, name: &str, face_entity: i32, overhead: Option<&str>) {
    plant_npc_with_op(c, slot, name, face_entity, overhead, "Talk-to");
}

fn plant_npc_typed_with_op(
    c: &mut Client,
    slot: usize,
    type_id: usize,
    name: &str,
    face_entity: i32,
    overhead: Option<&str>,
    op: &str,
) {
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.npcs.len() <= type_id {
            cache.npcs.push(NpcType::default());
        }
        cache.npcs[type_id] = NpcType {
            id: type_id as i32,
            name: name.to_string(),
            op: vec![Some(op.to_string())],
            ..Default::default()
        };
    }
    let mut npc = ClientNpc::at(0, 0);
    npc.r#type = Some(type_id);
    npc.entity.face_entity = face_entity;
    npc.entity.chat_message = overhead.map(str::to_string);
    while c.npc.len() <= slot {
        c.npc.push(None);
    }
    c.npc[slot] = Some(Box::new(npc));
    c.npc_ids[c.npc_count as usize] = slot as i32;
    c.npc_count += 1;
}

fn clear_npcs(c: &mut Client) {
    c.npc_count = 0;
    c.npc.fill(None);
}

fn plant_npc_with_op(
    c: &mut Client,
    slot: usize,
    name: &str,
    face_entity: i32,
    overhead: Option<&str>,
    op: &str,
) {
    let type_id = match name.to_ascii_lowercase().as_str() {
        "river troll" => 391,
        "swarm" => 411,
        "rock golem" => 413,
        "zombie" => 419,
        "shade" => 425,
        "watchman" => 431,
        "tree spirit" => 438,
        "strange plant" if op == "Attack" => 408,
        _ => 500 + slot,
    };
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.npcs.len() <= type_id {
            cache.npcs.push(NpcType::default());
        }
        cache.npcs[type_id] = NpcType {
            id: type_id as i32,
            name: name.to_string(),
            op: vec![Some(op.to_string())],
            ..Default::default()
        };
    }
    let mut npc = ClientNpc::at(0, 0);
    npc.r#type = Some(type_id);
    npc.entity.face_entity = face_entity;
    npc.entity.chat_message = overhead.map(str::to_string);
    while c.npc.len() <= slot {
        c.npc.push(None);
    }
    c.npc[slot] = Some(Box::new(npc));
    c.npc_ids[c.npc_count as usize] = slot as i32;
    c.npc_count += 1;
}

fn plant_ground_obj(c: &mut Client, x: i32, z: i32, obj_id: i32, name: Option<&str>) {
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.objs.len() <= obj_id as usize {
            cache.objs.push(ObjType::default());
        }
        if let Some(name) = name {
            cache.objs[obj_id as usize] = ObjType {
                id: obj_id,
                name: name.to_string(),
                ..Default::default()
            };
        }
    }
    let mut list = LinkList::new();
    list.push_front(ClientObj::new(obj_id, 1));
    c.ground_obj[0][x as usize][z as usize] = Some(Box::new(list));
}

fn tick_at(c: &mut Client, snap: &mut GameSnapshot) {
    c.gens.npc = c.gens.npc.wrapping_add(1);
    c.gens.player = c.gens.player.wrapping_add(1);
    c.gens.player_info = c.gens.player_info.wrapping_add(1);
    c.gens.scene = c.gens.scene.wrapping_add(1);
    c.gens.iface = c.gens.iface.wrapping_add(1);
    c.gens.chat = c.gens.chat.wrapping_add(1);
    snap.rebuild(c);
}

struct NoopOut;
impl Out for NoopOut {
    fn p1_enc(&mut self, _opcode: i32) {}
    fn p1(&mut self, _value: i32) {}
    fn p2(&mut self, _value: i32) {}
    fn p4(&mut self, _value: i32) {}
    fn pjstr(&mut self, _s: &str) {}
}

struct FakeDriver {
    menus: Vec<(i32, i32, i32, i32, i32)>,
    actions: Vec<i32>,
    walks: Vec<(i32, i32)>,
    walk_nearest: Vec<bool>,
    walk_ok: bool,
    walk_nearest_ok: bool,
    route_origin: Option<(i32, i32)>,
    reach: Option<((i32, i32), i32)>,
    sent_walks: Vec<(i32, i32)>,
    refuse_first: usize,
    out: NoopOut,
}

impl Default for FakeDriver {
    fn default() -> Self {
        Self {
            menus: Vec::new(),
            actions: Vec::new(),
            walks: Vec::new(),
            walk_nearest: Vec::new(),
            walk_ok: true,
            walk_nearest_ok: true,
            route_origin: Some((0, 0)),
            reach: None,
            sent_walks: Vec::new(),
            refuse_first: 0,
            out: NoopOut,
        }
    }
}

impl Driver for FakeDriver {
    fn set_menu(&mut self, slot: i32, action: i32, a: i32, b: i32, c: i32) {
        self.menus.push((slot, action, a, b, c));
    }
    fn do_action(&mut self, slot: i32) -> bool {
        self.actions.push(slot);
        true
    }
    fn dispatch_native_menu(
        &mut self,
        _snapshot: &GameSnapshot,
        target: api::interact::NativeMenuTarget<'_>,
    ) -> Result<(), api::interact::SendReason> {
        let (action, a, c) = match target {
            api::interact::NativeMenuTarget::NpcTalk(npc) => {
                (MiniMenuAction::OP_NPC1, npc.index as i32, 0)
            }
            api::interact::NativeMenuTarget::Component { widget, action } => {
                (action, 0, widget.component_id)
            }
        };
        self.set_menu(0, action, a, 0, c);
        self.do_action(0);
        Ok(())
    }
    fn try_move(
        &mut self,
        _src_x: i32,
        _src_z: i32,
        dx: i32,
        dz: i32,
        try_nearest: bool,
        _loc_width: i32,
        _loc_length: i32,
        _loc_angle: i32,
        _loc_shape: i32,
        _forceapproach: i32,
        _t: i32,
    ) -> bool {
        self.walks.push((dx, dz));
        self.walk_nearest.push(try_nearest);
        let allowed = if try_nearest {
            self.walk_nearest_ok
        } else {
            self.walk_ok && self.walks.len() > self.refuse_first
        } && self.reach.is_none_or(|(origin, radius)| {
            cheb((dx, dz), origin) <= radius + i32::from(try_nearest)
        });
        if allowed {
            self.sent_walks.push((dx, dz));
        }
        allowed
    }
    fn local_route(&self) -> Option<(i32, i32)> {
        self.route_origin
    }
    fn build_base(&self) -> (i32, i32) {
        (0, 0)
    }
    fn loc_typecode(&self, _scene_x: i32, _scene_z: i32) -> Option<i32> {
        None
    }
    fn send_packet(&mut self, packet: &api::prot::Send) -> Result<(), api::prot::PacketError> {
        packet.write_for_revision(self.revision(), &mut self.out)
    }
    fn login(&mut self, _username: &str, _password: &str, _reconnect: bool) -> bool {
        false
    }
}

fn ingame_scene(c: &mut Client) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("local addr");
    let stream =
        client::io::ClientStream::connect(&addr.ip().to_string(), addr.port()).expect("connect");
    std::mem::forget(listener);
    c.stream = Some(stream);
    c.ingame = true;
    c.scene_state = 2;
}

fn plant_inv_lamp(c: &mut Client) {
    plant_inv_ops(
        c,
        LAMP_OBJ,
        Some("Lamp"),
        [Some("Rub"), None, None, None, None],
    );
}

fn plant_inv_named(c: &mut Client, obj_id: i32, name: Option<&str>) {
    plant_inv_ops(c, obj_id, name, [None, None, None, None, None]);
}

fn plant_inv_ops(c: &mut Client, obj_id: i32, name: Option<&str>, iop: [Option<&str>; 5]) {
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.objs.len() <= obj_id as usize {
            cache.objs.push(client::config::ObjType::default());
        }
        cache.objs[obj_id as usize] = client::config::ObjType {
            id: obj_id,
            name: name.map(str::to_string).unwrap_or_default(),
            iop: iop.map(|op| op.map(str::to_string)),
            ..Default::default()
        };
    }
    c.side_icon[3] = 300;
    c.set_iface(
        300,
        IfType {
            id: 300,
            layer_id: 300,
            children: Some(vec![301]),
            ..Default::default()
        },
    );
    c.set_iface(
        301,
        IfType {
            id: 301,
            layer_id: 300,
            r#type: ComponentType::TYPE_INV,
            obj_ops: true,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        301,
        IfTypeMut {
            link_obj_type: Some(vec![obj_id + 1, 0]),
            link_obj_number: Some(vec![1, 0]),
            ..Default::default()
        },
    );
    c.bump_gens(client::io::ServerProt::UPDATE_INV_FULL);
}

fn clear_inv(c: &mut Client) {
    c.set_iface_mut(
        301,
        IfTypeMut {
            link_obj_type: Some(vec![0, 0]),
            link_obj_number: Some(vec![0, 0]),
            ..Default::default()
        },
    );
    c.bump_gens(client::io::ServerProt::UPDATE_INV_FULL);
}

fn set_lamps(c: &mut Client, n: i32) {
    c.set_iface_mut(
        301,
        IfTypeMut {
            link_obj_type: Some(vec![if n > 0 { LAMP_OBJ + 1 } else { 0 }, 0]),
            link_obj_number: Some(vec![n, 0]),
            ..Default::default()
        },
    );
    c.bump_gens(client::io::ServerProt::UPDATE_INV_FULL);
}

fn plant_loc(c: &mut Client, id: i32, name: &str, scene_x: i32, scene_z: i32) {
    plant_loc_with_op(c, id, name, scene_x, scene_z, None);
}

fn plant_loc_with_op(
    c: &mut Client,
    id: i32,
    name: &str,
    scene_x: i32,
    scene_z: i32,
    op: Option<&str>,
) {
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.locs.len() <= id as usize {
            cache.locs.push(LocType::default());
        }
        cache.locs[id as usize] = LocType {
            id,
            name: name.to_string(),
            op: op.map(|o| vec![Some(o.to_string())]).unwrap_or_default(),
            ..Default::default()
        };
    }
    let typecode = 0x4000_0000 + (id << 14) + scene_x + (scene_z << 7);
    c.world
        .set_wall(0, scene_x, scene_z, 0, 0, 0, typecode, 1 << 6, 0, 0, 0, 0);
}

fn close_chat(c: &mut Client) {
    c.chat_modal_id = -1;
    c.gens.iface += 1;
}

fn event_game_data() -> Arc<api::game_data::SelectedGameData> {
    api::game_data::for_revision(client::io::ClientRevision::R289)
        .expect("revision 289 selected content is embedded")
}

fn drop_harpoon_to_ground(c: &mut Client) {
    clear_inv(c);
    plant_ground_obj(c, 3, 0, 311, Some("Harpoon"));
}

fn plant_inv_box(c: &mut Client, qty: i32) {
    {
        api::snapshot::clear_client_adapter_cache_for_tests(&c.cache);
        let cache = Arc::get_mut(&mut c.cache).expect("sole cache owner");
        while cache.objs.len() <= STRANGE_BOX_OBJ as usize {
            cache.objs.push(client::config::ObjType::default());
        }
        cache.objs[STRANGE_BOX_OBJ as usize] = client::config::ObjType {
            id: STRANGE_BOX_OBJ,
            name: "Strange box".to_string(),
            iop: [Some("Open".into()), None, None, None, None],
            ..Default::default()
        };
    }
    c.side_icon[3] = 300;
    c.set_iface(
        300,
        IfType {
            id: 300,
            layer_id: 300,
            children: Some(vec![301]),
            ..Default::default()
        },
    );
    c.set_iface(
        301,
        IfType {
            id: 301,
            layer_id: 300,
            r#type: ComponentType::TYPE_INV,
            obj_ops: true,
            ..Default::default()
        },
    );
    c.set_iface_mut(
        301,
        IfTypeMut {
            link_obj_type: Some(vec![STRANGE_BOX_OBJ + 1, 0]),
            link_obj_number: Some(vec![qty, 0]),
            ..Default::default()
        },
    );
    c.bump_gens(client::io::ServerProt::UPDATE_INV_FULL);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Run {
    Stopped,
    Paused,
    Running,
}

/// The claim port of host-play's `ScriptRandomClaims` over a slot, reduced to
/// the script states that matter (`Slot::current_random_claim`, `Slot::on_random`
/// in `crates/script/src/slot.rs`). `live` is a Load script with cached ignore
/// membership; otherwise a compiled script answers only the rising edge.
///
/// Each double is one script runtime: replacing it (a new Start, a Stop, a
/// failure, a session replacement, or a test that swaps in another script)
/// is a new runtime identity, as the slot's runtime generation is. Pause and
/// Resume change the double in place and keep the runtime.
struct Claims {
    run: Run,
    wants: bool,
    live: bool,
    callbacks: u32,
    fight: FightSlot,
}

/// The Fight child the slot holds for the Guardian, reduced to what the
/// Guardian reads (`FightService` over the slot's `GuardianChild`): it stands
/// between an offer and the Guardian's release, and outlives a script runtime
/// (a card's Pause or Stop revokes it; the Guardian folds and releases it).
#[derive(Default)]
struct FightSlot {
    child: Option<(FightToken, FightOutcome)>,
    offers: u32,
}

thread_local! {
    /// The runtime generation of the current claim double on this test thread.
    static CLAIM_RUNTIME: Cell<u64> = const { Cell::new(0) };
}

impl Drop for Claims {
    /// The runtime ends with its double.
    fn drop(&mut self) {
        CLAIM_RUNTIME.with(|runtime| runtime.set(runtime.get() + 1));
    }
}

impl Claims {
    fn answer(&self) -> RandomClaim {
        if self.run == Run::Running && self.wants {
            RandomClaim::Handle
        } else {
            RandomClaim::Host
        }
    }

    fn current_runtime() -> ClaimRuntime {
        ClaimRuntime::new(0, CLAIM_RUNTIME.with(Cell::get))
    }
}

impl RandomClaimSource for Claims {
    fn on_random(&mut self, _event: &DetectedRandom) -> RandomClaim {
        if self.run == Run::Running && !self.live {
            self.callbacks += 1;
        }
        self.answer()
    }

    fn current_claim(&mut self, _event: &DetectedRandom) -> Option<RandomClaim> {
        if self.run != Run::Running {
            Some(RandomClaim::Host)
        } else if self.live {
            Some(self.answer())
        } else {
            None
        }
    }

    fn runtime(&mut self) -> Option<ClaimRuntime> {
        Some(Self::current_runtime())
    }

    fn fight_offer(&mut self, offer: &FightOffer) -> Result<(), FightReason> {
        self.fight.offers += 1;
        self.fight.child = Some((offer.token, FightOutcome::Pending));
        Ok(())
    }

    /// A revocation records the cancellation of a child that still runs; a
    /// result the child already holds stands.
    fn fight_revoke(&mut self, token: FightToken, cancel: FightCancel) {
        if let Some((held, outcome)) = self.fight.child.as_mut() {
            if *held == token && *outcome == FightOutcome::Pending {
                *outcome = FightOutcome::Cancelled(cancel);
            }
        }
    }

    fn fight_read(&mut self, token: FightToken) -> Option<FightRead> {
        let (held, outcome) = self.fight.child?;
        (held == token).then_some(FightRead {
            token,
            phase: if outcome == FightOutcome::Pending {
                FightPhase::Fighting
            } else {
                FightPhase::Done
            },
            outcome,
            blocked_until: None,
            observed_tick: 0,
        })
    }

    fn fight_release(&mut self, token: FightToken) {
        if self.fight.child.is_some_and(|(held, _)| held == token) {
            self.fight.child = None;
        }
    }
}

struct Rig {
    c: Client,
    snap: GameSnapshot,
    g: Guardian,
    drv: FakeDriver,
    settings: ProfileSettings,
    policies: BTreeMap<String, vault::RandomEventPolicy>,
    claims: Claims,
    data: Option<Arc<api::game_data::SelectedGameData>>,
    last: RandomStatus,
    /// `Guardian::acting` as the last published pass left it.
    last_acting: bool,
    sigs: u32,
    last_sig: Option<String>,
    emissions: usize,
    /// The Guardian is new and has not published: the old status stands.
    unpublished: bool,
    /// The fixture planted something the reset has to take away again.
    dirty: bool,
    /// The slot session the current Guardian was made for.
    session: u32,
    /// The event slot of the hostile actor the model retains.
    retained: Option<usize>,
    /// The saved policy of the listed events is Flee now.
    policy_flee: bool,
}

impl Rig {
    /// Back to the start state for the next trace on the same client.
    fn reset(&mut self, fx: &dyn Fixture) {
        self.reset_pair(fx, fx);
    }

    /// Back to the start state after a trace that may have replaced the event
    /// `first` raised by the one `second` raises. A `second` that needs
    /// detector history gets it before the trace, then `first` is prepared.
    fn reset_pair(&mut self, first: &dyn Fixture, second: &dyn Fixture) {
        if self.dirty {
            first.remove(self);
            second.remove(self);
        }
        first.chat_close(self);
        second.chat_close(self);
        self.c.chat_text.fill(String::new());
        self.c.chat_username.fill(String::new());
        self.c.chat_type.fill(0);
        // A new client: no message has arrived yet.
        self.c.chat_seq = 0;
        clear_npcs(&mut self.c);
        plant_player(&mut self.c, "Test", 0, 0);
        self.snap = GameSnapshot::new();
        self.session = 0;
        self.retained = None;
        self.policy_flee = false;
        self.g = Guardian::new();
        self.drv = FakeDriver::default();
        self.settings = ProfileSettings::default();
        self.policies.clear();
        self.start_runtime(Run::Stopped, false, false);
        self.claims.callbacks = 0;
        self.claims.fight = FightSlot::default();
        self.last = RandomStatus::default();
        self.last_acting = false;
        self.sigs = 0;
        self.last_sig = None;
        self.emissions = 0;
        self.unpublished = false;
        self.dirty = false;
        if second.name() != first.name() {
            second.prepare_second(self);
        }
        first.prepare(self);
    }

    /// A new script runtime answers the claim port from now on. The callback
    /// count is the trace's, so it carries over.
    fn start_runtime(&mut self, run: Run, wants: bool, live: bool) {
        let callbacks = self.claims.callbacks;
        let fight = std::mem::take(&mut self.claims.fight);
        self.claims = Claims {
            run,
            wants,
            live,
            callbacks,
            fight,
        };
    }
}

impl Rig {
    fn new(data: Option<Arc<api::game_data::SelectedGameData>>) -> Self {
        let mut c = new_client();
        ingame_scene(&mut c);
        plant_player(&mut c, "Test", 0, 0);
        Self {
            c,
            snap: GameSnapshot::new(),
            g: Guardian::new(),
            drv: FakeDriver::default(),
            settings: ProfileSettings::default(),
            policies: BTreeMap::new(),
            claims: Claims {
                run: Run::Stopped,
                wants: false,
                live: false,
                callbacks: 0,
                fight: FightSlot::default(),
            },
            data,
            last: RandomStatus::default(),
            last_acting: false,
            sigs: 0,
            last_sig: None,
            emissions: 0,
            unpublished: false,
            dirty: false,
            session: 0,
            retained: None,
            policy_flee: false,
        }
    }

    fn sent(&self) -> usize {
        self.drv.menus.len() + self.drv.walks.len() + self.drv.actions.len()
    }

    /// One Guardian pass. A fresh pass advances the observed game tick.
    fn pass(&mut self, fresh: bool) -> RandomStatus {
        if fresh {
            tick_at(&mut self.c, &mut self.snap);
        }
        let before = self.sent();
        let status = self.g.tick_with_live_policies(
            &mut self.drv,
            &self.snap,
            &self.settings,
            &GuardianLiveContext {
                event_policies: &self.policies,
                game_data: self.data.as_deref(),
            },
            0,
            Some(&mut self.claims as &mut dyn RandomClaimSource),
        );
        self.emissions = self.sent() - before;
        self.unpublished = false;
        if self.g.sig != self.last_sig {
            self.last_sig = self.g.sig.clone();
            if self.last_sig.is_some() {
                self.sigs += 1;
            }
        }
        self.last = status.clone();
        self.last_acting = self.g.acting();
        status
    }

    /// A pass nobody publishes: a Guardian that starts new needs its detector
    /// history (a held tool, held fishing gear) before the world changes. The
    /// published status and the bookkeeping stay as they were.
    fn history_pass(&mut self) {
        let kept = (
            self.last.clone(),
            self.last_acting,
            self.emissions,
            self.sigs,
            self.last_sig.clone(),
            self.unpublished,
        );
        self.pass(true);
        (
            self.last,
            self.last_acting,
            self.emissions,
            self.sigs,
            self.last_sig,
            self.unpublished,
        ) = kept;
    }
}

trait Fixture {
    fn name(&self) -> &'static str;
    fn needs_data(&self) -> bool {
        false
    }
    fn install(&self, rig: &mut Rig, id: u8, forced_host: bool);
    fn remove(&self, rig: &mut Rig);
    fn chat_close(&self, _rig: &mut Rig) {}
    /// The start state of one trace on a new or reset client.
    fn prepare(&self, _rig: &mut Rig) {}
    /// The start state of a trace in which this family replaces another: the
    /// detector history it needs, planted so the first family's event does
    /// not destroy it.
    fn prepare_second(&self, _rig: &mut Rig) {}
}

fn data_available() -> bool {
    api::test_support::game_data_available()
}

fn real_data() -> Option<Arc<api::game_data::SelectedGameData>> {
    data_available().then(event_game_data)
}

/// Remove the NPCs in `slots` and keep every other one, as the client's NPC
/// list does when those slots are removed.
fn remove_npcs(c: &mut Client, slots: &[usize]) {
    for &slot in slots {
        if let Some(npc) = c.npc.get_mut(slot) {
            *npc = None;
        }
    }
    let count = c.npc_count as usize;
    let mut kept = 0;
    for index in 0..count {
        let id = c.npc_ids[index];
        if !slots.contains(&(id as usize)) {
            c.npc_ids[kept] = id;
            kept += 1;
        }
    }
    c.npc_count = kept as _;
}

/// Plant an NPC in `slot` alone: whatever stood there is removed first.
fn put_npc(c: &mut Client, slot: usize, plant: impl FnOnce(&mut Client)) {
    remove_npcs(c, &[slot]);
    plant(c);
}

/// The slots the NPC families use for their two episodes. The Ent guard and
/// the fishing spot of the gear family stand in their own slots.
const EVENT_SLOTS: [usize; 2] = [0, 1];
const ENT_SLOT: usize = 8;
const FISHING_SLOT: usize = 9;

/// Remove the event-slot NPCs named `names` and keep every other one: a
/// retained hostile actor in the other event slot stays when an overlapping
/// event ends.
fn remove_named(c: &mut Client, names: &[&str]) {
    let slots: Vec<usize> = EVENT_SLOTS
        .into_iter()
        .filter(|&slot| {
            c.npc
                .get(slot)
                .and_then(Option::as_ref)
                .and_then(|npc| npc.r#type)
                .and_then(|id| c.cache.npcs.get(id))
                .is_some_and(|npc| names.contains(&npc.name.as_str()))
        })
        .collect();
    remove_npcs(c, &slots);
}

// --- The families -----------------------------------------------------------

struct DialogFx;
impl Fixture for DialogFx {
    fn name(&self) -> &'static str {
        "dialog"
    }
    fn install(&self, rig: &mut Rig, id: u8, _forced: bool) {
        let name = ["Genie", "Mysterious old man"][usize::from(id)];
        let slot = usize::from(id);
        put_npc(&mut rig.c, slot, |c| {
            plant_npc(c, slot, name, -1, Some("Greetings Test!"));
        });
    }
    fn remove(&self, rig: &mut Rig) {
        remove_named(&mut rig.c, &["Genie", "Mysterious old man"]);
    }
    fn chat_close(&self, rig: &mut Rig) {
        close_chat(&mut rig.c);
    }
}

struct BoxFx;
impl Fixture for BoxFx {
    fn name(&self) -> &'static str {
        "box"
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        plant_inv_box(&mut rig.c, 1);
    }
    fn remove(&self, rig: &mut Rig) {
        clear_inv(&mut rig.c);
    }
}

/// River troll / Rock golem under the default Flee policy; Swarm / the angry
/// plant under a saved Fight, which the base keeps with the host.
struct EvadeFx;
impl Fixture for EvadeFx {
    fn name(&self) -> &'static str {
        "evade"
    }
    fn needs_data(&self) -> bool {
        true
    }
    fn install(&self, rig: &mut Rig, id: u8, forced_host: bool) {
        let name = match (forced_host, id) {
            (false, 0) => "River troll",
            (false, _) => "Rock golem",
            (true, 0) => "Swarm",
            (true, _) => "Strange plant",
        };
        if forced_host {
            rig.policies
                .insert(name.to_ascii_lowercase(), vault::RandomEventPolicy::Fight);
        }
        let slot = usize::from(id);
        put_npc(&mut rig.c, slot, |c| {
            plant_npc_with_op(c, slot, name, 32768, None, "Attack");
        });
    }
    /// The actor is observed gone: its slot now shows another NPC. A removal
    /// while the player stands beyond the view edge is not despawn evidence,
    /// and the Guardian keeps that actor for the content's cleanup interval
    /// (`a_retained_hostile_actor_resumes_after_an_overlapping_trap_ends`).
    fn remove(&self, rig: &mut Rig) {
        for slot in EVENT_SLOTS {
            if rig.c.npc.get(slot).is_some_and(Option::is_some) {
                put_npc(&mut rig.c, slot, |c| plant_npc(c, slot, "Man", -1, None));
            }
        }
    }
}

struct MazeFx;
impl Fixture for MazeFx {
    fn name(&self) -> &'static str {
        "maze"
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        plant_player(&mut rig.c, "Test", 2891, 4555);
    }
    fn remove(&self, rig: &mut Rig) {
        plant_player(&mut rig.c, "Test", 3222, 3222);
    }
}

struct MimeFx;
impl Fixture for MimeFx {
    fn name(&self) -> &'static str {
        "mime"
    }
    fn install(&self, rig: &mut Rig, id: u8, _forced: bool) {
        plant_player(&mut rig.c, "Test", 31 * 64, 74 * 64);
        let slot = usize::from(id);
        put_npc(&mut rig.c, slot, |c| plant_npc(c, slot, "Mime", -1, None));
    }
    fn remove(&self, rig: &mut Rig) {
        remove_named(&mut rig.c, &["Mime"]);
        plant_player(&mut rig.c, "Test", 3222, 3222);
    }
}

struct LampFx;
impl Fixture for LampFx {
    fn name(&self) -> &'static str {
        "lamp"
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        plant_inv_lamp(&mut rig.c);
    }
    fn remove(&self, rig: &mut Rig) {
        set_lamps(&mut rig.c, 0);
    }
}

struct HazardFx;
impl Fixture for HazardFx {
    fn name(&self) -> &'static str {
        "hazard"
    }
    fn prepare(&self, rig: &mut Rig) {
        plant_player(&mut rig.c, "Test", 10, 10);
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        plant_loc(&mut rig.c, 510, "Smoking rock", 0, 0);
        plant_player(&mut rig.c, "Test", 0, 0);
    }
    fn remove(&self, rig: &mut Rig) {
        rig.c.world.del_wall(0, 0, 0);
        plant_player(&mut rig.c, "Test", 10, 10);
    }
}

/// A strange plant that is the player's own (its overhead text names the
/// player): the hard-evidence Pick, which walks to range and picks.
struct PickFx;
impl Fixture for PickFx {
    fn name(&self) -> &'static str {
        "pick"
    }
    fn install(&self, rig: &mut Rig, id: u8, _forced: bool) {
        let slot = usize::from(id);
        put_npc(&mut rig.c, slot, |c| {
            plant_npc_with_op(c, slot, "Strange plant", -1, Some("Pick Test!"), "Pick");
        });
    }
    fn remove(&self, rig: &mut Rig) {
        remove_named(&mut rig.c, &["Strange plant"]);
    }
}

/// Fishing gear held beside a fishing spot, then lying on the ground: the loss
/// is proved by the detector's history, so every new Guardian first sees the
/// gear held.
struct LostGearFx;
impl LostGearFx {
    fn held(rig: &mut Rig) {
        put_npc(&mut rig.c, FISHING_SLOT, |c| {
            plant_npc(c, FISHING_SLOT, "Fishing spot", -1, None);
        });
        rig.c.ground_obj[0][3][0] = None;
        plant_inv_named(&mut rig.c, 311, Some("Harpoon"));
    }
}
impl Fixture for LostGearFx {
    fn name(&self) -> &'static str {
        "lost gear"
    }
    fn prepare(&self, rig: &mut Rig) {
        Self::held(rig);
        rig.history_pass();
    }
    fn prepare_second(&self, rig: &mut Rig) {
        self.prepare(rig);
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        drop_harpoon_to_ground(&mut rig.c);
    }
    fn remove(&self, rig: &mut Rig) {
        Self::held(rig);
    }
}

/// A tool held, then its handle: the content refits it within a bounded
/// number of ticks. Like the gear, the loss needs the detector's history.
struct LostToolFx;
impl Fixture for LostToolFx {
    fn name(&self) -> &'static str {
        "lost tool"
    }
    fn needs_data(&self) -> bool {
        true
    }
    fn prepare(&self, rig: &mut Rig) {
        plant_inv_named(&mut rig.c, 1351, Some("Bronze axe"));
        rig.history_pass();
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        plant_inv_named(&mut rig.c, 492, Some("Axe handle"));
    }
    fn remove(&self, rig: &mut Rig) {
        plant_inv_named(&mut rig.c, 1351, Some("Bronze axe"));
    }
}

/// An Ent the player chops, in its own slot. Its targeting is the content's
/// `p_opnpc(1)` (`macro_event_ent.rs2:20`), seen as the player's face target.
fn plant_ent(rig: &mut Rig) {
    put_npc(&mut rig.c, ENT_SLOT, |c| {
        plant_npc_typed_with_op(c, ENT_SLOT, 448, "Oak", -1, None, "Chop down");
    });
    rig.c
        .local_player
        .as_mut()
        .expect("local player")
        .entity
        .face_entity = ENT_SLOT as i32;
}

/// The Ent guard: host work for a forced Ent, with no detected event, so no
/// claim callback and no script owner.
struct EntFx;
impl Fixture for EntFx {
    fn name(&self) -> &'static str {
        "ent"
    }
    fn install(&self, rig: &mut Rig, _id: u8, _forced: bool) {
        plant_ent(rig);
    }
    fn remove(&self, rig: &mut Rig) {
        remove_npcs(&mut rig.c, &[ENT_SLOT]);
    }
}

fn fixtures() -> Vec<Box<dyn Fixture>> {
    vec![
        Box::new(DialogFx),
        Box::new(BoxFx),
        Box::new(EvadeFx),
        Box::new(MazeFx),
        Box::new(MimeFx),
        Box::new(LampFx),
        Box::new(HazardFx),
        Box::new(PickFx),
        Box::new(LostGearFx),
        Box::new(LostToolFx),
        Box::new(EntFx),
    ]
}

/// A hazard is detected wherever its loc stands but is host work only while the
/// player is within two tiles of it: the claim, the toggle and stepping away.
#[test]
fn hazard_follows_the_script_claim_the_toggle_and_stepping_away() {
    let mut rig = Rig::new(None);
    rig.claims = Claims {
        run: Run::Running,
        wants: true,
        live: false,
        callbacks: 0,
        fight: FightSlot::default(),
    };
    HazardFx.install(&mut rig, 0, false);
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::Hazard));
    assert_eq!(status.claim, RandomClaim::Handle);
    assert!(!status.hold && rig.drv.walks.is_empty(), "a script owns it");
    assert_eq!(rig.claims.callbacks, 1);
    rig.claims.run = Run::Stopped;
    let status = rig.pass(true);
    assert_eq!(status.claim, RandomClaim::Host, "returned within one tick");
    assert!(status.hold);
    assert_eq!(rig.drv.walks.len(), 1, "the host steps off once");
    rig.settings.random_events = false;
    let status = rig.pass(true);
    assert!(!status.hold && !status.ours, "the toggle off releases it");
    rig.settings.random_events = true;
    assert!(rig.pass(true).hold);
    HazardFx.remove(&mut rig);
    let status = rig.pass(true);
    assert!(!status.hold, "the player is clear of it");
    assert!(rig.g.active.is_none());
    assert_eq!(rig.claims.callbacks, 1, "no replayed callback");
}

/// The Ent guard is host work without a detected event: no claim callback is
/// ever made for it, so a script cannot own it, and it holds only while the
/// toggle is on, the Ent stands and the claim is the host's.
#[test]
fn ent_is_host_work_that_follows_the_toggle_and_the_tree() {
    let mut rig = Rig::new(None);
    rig.claims = Claims {
        run: Run::Running,
        wants: true,
        live: false,
        callbacks: 0,
        fight: FightSlot::default(),
    };
    plant_ent(&mut rig);
    let status = rig.pass(true);
    assert!(status.hold && status.claim == RandomClaim::Host);
    assert_eq!(status.kind, None);
    assert_eq!(
        rig.claims.callbacks, 0,
        "there is no event to call back for"
    );
    rig.settings.random_events = false;
    let status = rig.pass(true);
    assert!(!status.hold && !status.ours, "the toggle off releases it");
    rig.settings.random_events = true;
    assert!(rig.pass(true).hold, "and the toggle on takes it back");
    rig.g = Guardian::new();
    rig.snap = GameSnapshot::new();
    assert!(
        !rig.pass(false).hold,
        "a new session has not seen the Ent yet"
    );
    clear_npcs(&mut rig.c);
    assert!(!rig.pass(true).hold, "the tree reverted");
}

/// Frames that repeat one observation spend no wait tick and send nothing.
#[test]
fn repeated_observations_spend_no_wait_and_send_nothing() {
    for fx in fixtures() {
        if fx.needs_data() && !data_available() {
            continue;
        }
        let mut rig = Rig::new(real_data());
        fx.prepare(&mut rig);
        fx.install(&mut rig, 0, false);
        rig.pass(true);
        let first = rig.last.clone();
        let sent = rig.sent();
        for _ in 0..20 {
            let again = rig.pass(false);
            assert_eq!(again, first, "{}", fx.name());
        }
        assert_eq!(rig.sent(), sent, "{}: a repeated frame sent", fx.name());
    }
}

// --- Acceptance tests --------------------------------------------------------

/// MAIN-ACCEPTANCE item 1: under a saved Fight, Swarm and the angry plant keep
/// the forced Host claim; a script's Handle claim does not take them.
#[test]
fn swarm_and_angry_plant_keep_the_forced_host_claim_under_saved_fight() {
    if !data_available() {
        return;
    }
    for name in ["Swarm", "Strange plant"] {
        let key = name.to_ascii_lowercase();
        let mut rig = Rig::new(real_data());
        rig.policies
            .insert(key.clone(), vault::RandomEventPolicy::Fight);
        rig.claims = Claims {
            run: Run::Running,
            wants: true,
            live: false,
            callbacks: 0,
            fight: FightSlot::default(),
        };
        plant_npc_with_op(&mut rig.c, 0, name, 32768, None, "Attack");
        let first = rig.pass(true);
        assert_eq!(first.kind, Some(RandomKind::Evade), "{name}");
        assert_eq!(
            first.claim,
            RandomClaim::Host,
            "{name}: the claim is forced"
        );
        assert!(first.hold && first.ours, "{name}: the host flees");
        assert_eq!(rig.drv.walks.len(), 1, "{name}: one flee walk");
        assert_eq!(rig.claims.callbacks, 1, "{name}: the script is told once");
        for _ in 0..3 {
            let again = rig.pass(true);
            assert_eq!(again.claim, RandomClaim::Host, "{name}");
            assert!(again.hold, "{name}");
        }
        assert_eq!(rig.claims.callbacks, 1, "{name}: no second callback");

        // The default Flee policy leaves the claim with the script.
        let mut rig = Rig::new(real_data());
        rig.claims = Claims {
            run: Run::Running,
            wants: true,
            live: false,
            callbacks: 0,
            fight: FightSlot::default(),
        };
        plant_npc_with_op(&mut rig.c, 0, name, 32768, None, "Attack");
        let status = rig.pass(true);
        assert_eq!(status.claim, RandomClaim::Handle, "{name} under Flee");
        assert!(
            !status.hold && rig.drv.walks.is_empty(),
            "{name} under Flee"
        );
    }
}

/// A claim needs a claim source: with none, nobody can own the event.
#[test]
fn a_claim_with_no_claim_source_returns_to_the_host() {
    let mut c = new_client();
    ingame_scene(&mut c);
    plant_player(&mut c, "Test", 0, 0);
    plant_npc(&mut c, 0, "Genie", -1, Some("Greetings Test!"));
    let mut g = Guardian::new();
    let mut drv = FakeDriver::default();
    let settings = ProfileSettings::default();
    let mut snap = GameSnapshot::new();
    let mut knock = |_: &DetectedRandom| RandomClaim::Handle;
    tick_at(&mut c, &mut snap);
    let status = g.tick(&mut drv, &snap, &settings, 0, Some(&mut knock));
    assert_eq!(status.claim, RandomClaim::Handle);
    assert!(drv.menus.is_empty());
    tick_at(&mut c, &mut snap);
    let status = g.tick(&mut drv, &snap, &settings, 0, None);
    assert_eq!(status.claim, RandomClaim::Host, "no source, no claim");
    assert!(
        status.hold && status.handling,
        "the host talks to the genie"
    );
    assert_eq!(drv.menus.len(), 1);
}

/// A host-owned Open survives a script that claims, stops and is replaced: one
/// Open, no duplicate, and no second rising-edge callback.
#[test]
fn host_owned_open_survives_script_stop_and_replacement_without_a_second_send() {
    let mut rig = Rig::new(None);
    rig.claims = Claims {
        run: Run::Running,
        wants: false,
        live: true,
        callbacks: 0,
        fight: FightSlot::default(),
    };
    plant_inv_box(&mut rig.c, 1);
    let first = rig.pass(true);
    assert!(first.hold);
    assert_eq!(rig.drv.menus.len(), 1, "the host sends Open");
    // A Load script takes the box from the next pass on, then stops.
    rig.claims.wants = true;
    for _ in 0..2 {
        let status = rig.pass(true);
        assert_eq!(status.claim, RandomClaim::Handle);
        assert!(!status.hold);
    }
    rig.claims.run = Run::Stopped;
    let status = rig.pass(true);
    assert_eq!(status.claim, RandomClaim::Host, "returned within one tick");
    assert!(status.hold);
    assert_eq!(rig.drv.menus.len(), 1, "the pending Open is not sent again");
    // A compiled replacement is not called back for the box already running.
    rig.claims = Claims {
        run: Run::Running,
        wants: true,
        live: false,
        callbacks: 0,
        fight: FightSlot::default(),
    };
    let status = rig.pass(true);
    assert_eq!(rig.claims.callbacks, 0, "no successor callback");
    assert_eq!(status.claim, RandomClaim::Host);
    assert_eq!(rig.drv.menus.len(), 1);
}

/// A released event leaves no owner state behind, for every family.
#[test]
fn a_released_event_leaves_no_owner_state_for_every_family() {
    for fx in fixtures() {
        if fx.needs_data() && !data_available() {
            continue;
        }
        let mut rig = Rig::new(real_data());
        fx.prepare(&mut rig);
        fx.install(&mut rig, 0, false);
        rig.dirty = true;
        for _ in 0..2 {
            rig.pass(true);
        }
        assert!(
            rig.g.active.is_some(),
            "{}: the host works on it",
            fx.name()
        );
        fx.remove(&mut rig);
        fx.chat_close(&mut rig);
        for _ in 0..40 {
            rig.pass(true);
        }
        assert!(rig.g.active.is_none(), "{}: owner state left", fx.name());
        assert!(rig.g.evade_starts.is_empty(), "{}", fx.name());
        let status = rig.pass(true);
        assert!(
            !status.hold && !status.ours && !status.handling,
            "{}",
            fx.name()
        );
    }
}

/// Unchanged observations spend the same fixed, small allocation every frame:
/// no more than the four of the base (the detected name, the signature, the
/// status row's name) measured at `e8006bd22`; the owner state adds none.
#[test]
fn unchanged_observations_allocate_the_same_every_frame() {
    let mut rig = Rig::new(None);
    plant_inv_box(&mut rig.c, 1);
    rig.pass(true);
    let measure = |rig: &mut Rig| {
        let Rig {
            g,
            drv,
            snap,
            settings,
            policies,
            ..
        } = rig;
        allocation_counter::measure(|| {
            g.tick_with_live_policies(
                drv,
                snap,
                settings,
                &GuardianLiveContext {
                    event_policies: policies,
                    game_data: None,
                },
                0,
                None,
            );
        })
    };
    let first = measure(&mut rig);
    for _ in 0..50 {
        assert_eq!(measure(&mut rig), first, "a repeated frame allocates alike");
    }
    assert!(first.count_total <= 4, "{first:?}");
}

/// The claim cycle of a family whose event needs detector history (a pick's
/// ownership evidence, a gear or tool loss baseline), so the model's single
/// `Appear` step cannot raise it. A compiled script owns the event at its
/// rising edge; the script pauses and the host takes it within one tick; the
/// toggle releases it and returns it; the callback ran once throughout.
fn claim_cycle(rig: &mut Rig, name: &str, work_outlasts: bool) {
    let status = rig.last.clone();
    assert_eq!(
        status.claim,
        RandomClaim::Handle,
        "{name}: the script owns it"
    );
    assert!(!status.hold, "{name}");
    assert_eq!(rig.emissions, 0, "{name}: the host stays out");
    assert_eq!(rig.claims.callbacks, 1, "{name}");
    rig.claims.run = Run::Paused;
    let status = rig.pass(true);
    assert_eq!(
        status.claim,
        RandomClaim::Host,
        "{name}: returned in one tick"
    );
    assert!(status.hold && status.ours, "{name}: the host owns it now");
    rig.claims.run = Run::Running;
    let status = rig.pass(true);
    assert_eq!(
        status.claim,
        RandomClaim::Host,
        "{name}: no callback, no claim"
    );
    assert_eq!(rig.claims.callbacks, 1, "{name}: the edge is not replayed");
    rig.settings.random_events = false;
    let status = rig.pass(true);
    assert!(
        !status.hold && !status.ours,
        "{name}: the toggle releases it"
    );
    rig.settings.random_events = true;
    let returned = rig.pass(true);
    if work_outlasts {
        assert!(returned.hold, "{name}: the toggle returns it");
    } else {
        assert_ne!(returned.claim, RandomClaim::Handle, "{name}");
    }
    let derived = derive_publication(rig.g.active.as_ref(), rig.g.last_inputs);
    assert_eq!(derived.hold, rig.last.hold, "{name}");
}

fn compiled_script(rig: &mut Rig) {
    rig.claims = Claims {
        run: Run::Running,
        wants: true,
        live: false,
        callbacks: 0,
        fight: FightSlot::default(),
    };
}

#[test]
fn lost_gear_follows_the_claim_cycle() {
    let mut rig = Rig::new(None);
    compiled_script(&mut rig);
    plant_npc(&mut rig.c, 0, "Fishing spot", -1, None);
    plant_inv_named(&mut rig.c, 311, Some("Harpoon"));
    assert_ne!(rig.pass(true).kind, Some(RandomKind::LostGear));
    drop_harpoon_to_ground(&mut rig.c);
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::LostGear));
    claim_cycle(&mut rig, "lost gear", true);
}

#[test]
fn lost_tool_follows_the_claim_cycle() {
    if !data_available() {
        return;
    }
    let mut rig = Rig::new(real_data());
    compiled_script(&mut rig);
    plant_inv_named(&mut rig.c, 1351, Some("Bronze axe"));
    rig.pass(true);
    plant_inv_named(&mut rig.c, 492, Some("Axe handle"));
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::LostTool));
    // The refit has a three-tick spawn grace: it ends in a release on its own
    // before the toggle comes back, which is the bounded wait ending.
    claim_cycle(&mut rig, "lost tool", false);
}

#[test]
fn strange_plant_pick_follows_the_claim_cycle() {
    let mut rig = Rig::new(None);
    compiled_script(&mut rig);
    plant_npc_with_op(
        &mut rig.c,
        0,
        "Strange plant",
        -1,
        Some("Pick Test!"),
        "Pick",
    );
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::Pick));
    claim_cycle(&mut rig, "strange plant", true);
}

// --- Content clocks ---------------------------------------------------------

/// The give-up pass of an Evade: the first pass, counted from 1, that
/// publishes `ours == false`.
fn evade_give_up_pass(
    rig: &mut Rig,
    script_owns_until: usize,
    toggle_off: Option<(usize, usize)>,
) -> usize {
    EvadeFx.install(rig, 0, false);
    rig.dirty = true;
    for pass in 1..=30 {
        if let Some((from, to)) = toggle_off {
            rig.settings.random_events = !(from..to).contains(&pass);
        }
        if pass == script_owns_until + 1 {
            rig.claims.run = Run::Stopped;
        }
        let status = rig.pass(true);
        if status.toggle && !status.ours {
            return pass;
        }
    }
    panic!("the Evade never gave up");
}

/// An Evade's budget is the content's clock: it gives up on the same fresh
/// tick whoever holds the claim and whatever the toggle says.
#[test]
fn an_evade_gives_up_on_the_content_clock_whoever_holds_the_claim() {
    if !data_available() {
        return;
    }
    let host = evade_give_up_pass(&mut Rig::new(real_data()), 0, None);
    // The shortest give-up is nine fresh ticks: the host works on nine passes
    // and lets go on the tenth.
    assert_eq!(host, 10);
    let mut rig = Rig::new(real_data());
    compiled_script(&mut rig);
    let script = evade_give_up_pass(&mut rig, 30, None);
    assert_eq!(script, host, "a script claim does not pause the clock");
    let toggled = evade_give_up_pass(&mut Rig::new(real_data()), 0, Some((3, 7)));
    assert_eq!(toggled, host, "the toggle off does not pause the clock");
}

/// A lost tool's refit window is the content's clock once the host has begun:
/// it runs through a toggle off, and the host that finds the window closed
/// sends nothing and publishes nothing.
#[test]
fn a_lost_tool_deadline_runs_through_a_toggle_off() {
    if !data_available() {
        return;
    }
    let fx = LostToolFx;
    let mut rig = Rig::new(real_data());
    fx.prepare(&mut rig);
    // Host-owned: three working passes, then it lets go.
    fx.install(&mut rig, 0, false);
    rig.dirty = true;
    for pass in 1..=3 {
        assert!(rig.pass(true).hold, "pass {pass}");
    }
    assert!(!rig.pass(true).hold && !rig.last.ours);
    // The same window with the toggle off for two of its ticks.
    rig.reset(&fx);
    fx.install(&mut rig, 0, false);
    rig.dirty = true;
    assert!(rig.pass(true).hold, "the host begins");
    rig.settings.random_events = false;
    rig.pass(true);
    rig.pass(true);
    rig.settings.random_events = true;
    let sent = rig.sent();
    let status = rig.pass(true);
    assert!(
        !status.hold && !status.ours,
        "the window closed while the toggle was off"
    );
    assert_eq!(
        rig.sent(),
        sent,
        "the host sends nothing for a spent window"
    );
}

/// A hostile actor that went out of view because the player moved on is kept
/// for its content deadline: it does not replace a trap square, and it is the
/// event again once the trap ends.
#[test]
fn a_retained_hostile_actor_resumes_after_an_overlapping_trap_ends() {
    if !data_available() {
        return;
    }
    let mut rig = Rig::new(real_data());
    EvadeFx.install(&mut rig, 0, false);
    rig.dirty = true;
    rig.pass(true);
    rig.pass(true);
    // The actor leaves the client's NPC list as the player steps onto the
    // maze far away: a view-edge removal, not despawn evidence.
    remove_npcs(&mut rig.c, &EVENT_SLOTS);
    MazeFx.install(&mut rig, 0, false);
    let status = rig.pass(true);
    assert_eq!(
        status.kind,
        Some(RandomKind::Maze),
        "the trap is not masked"
    );
    assert!(status.hold);
    MazeFx.remove(&mut rig);
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::Evade), "the actor is back");
    assert!(status.ours);
}

// --- The active event is the owner (design 3.2) -------------------------------

/// The enablement inputs of the last publication, and nothing else: the
/// toggle, the detector's `ours` and whether the event is a trapped kind.
fn enablement(rig: &Rig) -> PublicationInputs {
    rig.g.last_inputs
}

/// A latch that must outlive an episode stays outside the active event, is
/// named, and holds no authority: another family's episode publishes from its
/// own active event while the history of the lamp stands.
#[test]
fn history_that_outlives_an_episode_publishes_nothing_of_its_own() {
    let mut rig = Rig::new(None);
    LampFx.install(&mut rig, 0, false);
    rig.dirty = true;
    for _ in 0..=(MAX_LAMP_WAIT + 1) {
        rig.pass(true);
    }
    assert!(rig.g.lamp.park > 0 && !rig.last.ours);
    let parked = rig.g.lamp;
    // A genie arrives while the lamp stays in the pack.
    plant_npc(&mut rig.c, 0, "Genie", -1, Some("Greetings Test!"));
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::Dialog));
    assert!(status.hold && status.ours, "the genie is the host's");
    let active = rig.g.active.clone().expect("the host talks to the genie");
    let derived = derive_publication(Some(&active), enablement(&rig));
    assert_eq!((derived.hold, derived.ours), (status.hold, status.ours));
    assert!(
        rig.g.lamp.park <= parked.park && rig.g.lamp.rubs == parked.rubs,
        "the history is only counted down"
    );
    clear_npcs(&mut rig.c);
    close_chat(&mut rig.c);
    for _ in 0..4 {
        rig.pass(true);
    }
    assert!(
        rig.g.active.is_none(),
        "no episode state is left for the genie"
    );
    let status = rig.pass(true);
    assert_eq!(status.kind, Some(RandomKind::Lamp));
    assert!(
        !status.ours && !status.hold,
        "the parked lamp is still parked"
    );
}

/// A hostile actor's successor takes over the flee in a new episode, with no
/// pass between them that releases the slot.
#[test]
fn a_hostile_successor_inherits_the_flee_in_a_new_episode() {
    if !data_available() {
        return;
    }
    let mut rig = Rig::new(real_data());
    EvadeFx.install(&mut rig, 0, false);
    rig.dirty = true;
    let first = rig.pass(true);
    assert!(first.hold && rig.last_acting);
    let before = rig.g.active.as_ref().expect("active").key;
    assert_eq!(before.kind, Some(RandomKind::Evade));
    EvadeFx.remove(&mut rig);
    EvadeFx.install(&mut rig, 1, false);
    let second = rig.pass(true);
    assert_eq!(second.name.as_deref(), Some("rock golem"));
    assert!(second.hold && rig.last_acting, "the flee goes on");
    let after = rig.g.active.as_ref().expect("active").key;
    assert_eq!(after.generation, before.generation + 1, "a new episode");
    assert_eq!(after.kind, Some(RandomKind::Evade));
}

/// The key names the slot session: an episode of a replaced session never has
/// the key of the same event in the next one, and the new Guardian starts with
/// no active event.
#[test]
fn an_episode_key_names_its_session() {
    let mut rig = Rig::new(None);
    DialogFx.install(&mut rig, 0, false);
    let status = rig.pass(true);
    assert!(status.hold);
    let old = rig.g.active.as_ref().expect("the host talks").key;
    assert_eq!(old.session, 0);
    rig.g = Guardian::in_session(1);
    rig.snap = GameSnapshot::new();
    assert!(rig.g.active.is_none(), "a new session starts from nothing");
    rig.pass(true);
    let new = rig.g.active.as_ref().expect("the host talks again").key;
    assert_eq!((new.session, new.kind), (1, old.kind));
    assert_ne!(new, old);
}

// --- Round 3: runtime identity, content clocks, live state in the event ------

/// A claim belongs to the script runtime that made it (design 3.3). A
/// compiled script replaced before the next observation by one that never
/// claims does not inherit the claim; one that would claim is not called back
/// for the event already standing. The episode is the same throughout.
#[test]
fn a_replacement_runtime_returns_the_claim_without_a_callback() {
    for successor_wants in [false, true] {
        let mut rig = Rig::new(None);
        rig.start_runtime(Run::Running, true, false);
        DialogFx.install(&mut rig, 0, false);
        assert_eq!(rig.pass(true).claim, RandomClaim::Handle);
        assert_eq!(rig.claims.callbacks, 1);
        let active = rig.g.active.as_ref().expect("script claim");
        assert_eq!(
            active.owner,
            Owner::Script {
                runtime: Some(Claims::current_runtime())
            },
            "the claim names its runtime"
        );
        let before = active.key;
        rig.start_runtime(Run::Running, successor_wants, false);
        let callbacks = rig.claims.callbacks;
        let status = rig.pass(true);
        assert_eq!(
            status.claim,
            RandomClaim::Host,
            "successor wants {successor_wants}"
        );
        assert_eq!(rig.claims.callbacks, callbacks, "no successor callback");
        assert_eq!(rig.g.active.as_ref().expect("host work").key, before);
        assert!(
            status.hold && status.handling,
            "the host talks to the genie"
        );
    }
}

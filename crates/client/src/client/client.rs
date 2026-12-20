//! Client machine: public module root and shared client state.
//!
//! Implementation is split into focused child modules. Public paths and
//! protocol behavior are preserved.

pub use crate::dash3d::{ClientNpc, ClientPlayer};
pub(crate) use client_imports::*;
pub(crate) use constants::*;
pub(crate) use construction_state::*;
pub(crate) use core::*;
pub(crate) use helpers::*;

pub struct Client {
    pub shell: GameShell,
    /// The frame target the driver attaches (task 6 `PresentTarget`). `run`
    /// polls it for events each frame and hands it the rendered frame after
    /// the redraw; a closed window (`poll` false) sets `shell.state = -1` to
    /// stop the machine. Headless builds keep this `None`; a `Textures`
    /// host attaches a target to receive frames without a window.
    pub present: Option<Box<dyn crate::client::present::PresentTarget>>,
    pub config: ClientConfig,
    /// Protocol revision profile for framing and inbound dispatch. Bound at
    /// construction ([`Client::new`] / [`Client::new_with_revision`] /
    /// [`Client::from_shared`] / [`Client::from_shared_with_revision`]) or
    /// carried by a successful [`Client::adopt_from`]. Not publicly mutable
    /// midstream — use [`Client::revision`] to read.
    revision: ClientRevision,
    /// Generic packet facts used by borrowed host snapshots. They carry no
    /// bank policy and are cleared at every connection/session boundary.
    inventory_packet_states: HashMap<i32, InventoryPacketState>,
    main_modal_packet_state: MainModalPacketState,
    local_animation_update: Option<LocalAnimationUpdate>,
    packet_observation: u64,
    #[cfg(feature = "scenario-observe")]
    pub(super) decoded_domain_observer: Option<Box<super::scenario_observe::DecodedDomainObserver>>,
    #[cfg(feature = "scenario-observe")]
    pub(super) decoded_domain_source_serial: u64,
    #[cfg(feature = "scenario-observe")]
    pub(super) decoded_domain_application_serial: u64,
    #[cfg(feature = "scenario-observe")]
    pub(super) decoded_domain_current_application_serial: u64,
    #[cfg(feature = "scenario-observe")]
    pub(super) decoded_domain_counter_overflowed: bool,
    session_profile: Option<Arc<ClientSessionProfile>>,
    transport: crate::Transport,
    cheat_admission: CheatAdmission,
    cheat_packets_sent: u64,
    /// Config type tables (`obj`, `npc`, `loc`, ...), unpacked from the
    /// `config` jag by `Cache::unpack`; empty until loaded. Shared with
    /// every client via `Arc` (the tables are immutable once unpacked);
    /// the per-client mutable state lives in `ifaces_mut`.
    pub cache: Arc<Cache>,
    /// Interface components (`IfType` decode: type, scripts, children,
    /// names, colours, model ids), unpacked from the `interface` jag.
    /// Shared by every client via `Arc` — the host unpacks once per
    /// `cache_dir` and fifty slots point at the same immutable table.
    pub ifaces: Arc<Vec<Option<Box<IfType>>>>,
    /// The per-client mutable overlay: one small dense `IfTypeMut` per
    /// slot (hide, scroll, anim frames, inv slot arrays, live text,
    /// `IF_SET*` writes). Host construct shares one template `Arc` across
    /// slots; a write COWs only its one slot, so unwritten slots stay on
    /// the shared template.
    pub ifaces_mut: Arc<Vec<Option<Arc<IfTypeMut>>>>,
    /// True when the cache was injected already-unpacked via `from_shared`
    /// (host-side `load_cache`). `maininit` skips its `load_cache` re-unpack
    /// so the shared `Arc<Cache>` survives; `Client::new` stays false and
    /// still re-unpacks after its fresh jag fetch.
    pub cache_from_shared: bool,

    pub ingame: bool,
    /// `draw`: CPU-save switch — when false, `mainredraw` skips the frame
    /// render. Independent of the window: `client-play` sets it true after
    /// `WindowTarget::open`; headless bots keep it false.
    pub draw: bool,
    /// Retained nav-debug facts from the host, projected by the wgpu scene
    /// stage. `None` for a skip-paint slot or CpuPix3D renderer.
    pub nav_debug_paint: Option<NavDebugPaint>,
    nav_debug_charge: Option<crate::render::budget::BudgetCharge>,
    nav_debug_limit: Option<crate::render::budget::RenderLimit>,
    /// Changes whenever the host replaces or clears [`Self::nav_debug_paint`].
    /// The GPU projection cache keys on this rather than hashing the paint.
    nav_debug_paint_generation: u64,
    /// Whether the attached renderer can consume nav paint directly.
    /// Maintained by the host from the renderer's actual backend kind.
    nav_debug_drawable: bool,
    /// Host paint lease: suppresses the main modal raster while retaining the
    /// already-painted side and tab chrome.
    journal_paint_hidden: bool,
    pub scene_state: i32,
    /// `inMultizone` from client-ts (TS 132): set by `SET_MULTIWAY`.
    pub in_multizone: i32,
    /// `Client.buildMinusedlevel` from client-ts: the `minusedlevel` the
    /// current scene was built for. `check_minimap`'s low-memory rebuild
    /// compares it against `self.minusedlevel`.
    pub build_minusedlevel: i32,
    pub local_player: Option<ClientPlayer>,
    /// Boxed so 2048 empty slots are 16 KB, not ~2 MB of `ClientPlayer`.
    pub players: Vec<Option<Box<ClientPlayer>>>,
    /// Boxed so 16384 empty slots are 128 KB, not ~6 MB of `ClientNpc`.
    pub npc: Vec<Option<Box<ClientNpc>>>,

    /// `PLAYER_INFO`/`NPC_INFO` bookkeeping from client-ts: `playerCount`/
    /// `playerIds`, `npcCount`/`npcIds`, the removal/update id lists, and
    /// the raw appearance blocks re-applied when a player re-enters.
    pub player_count: i32,
    pub player_ids: Vec<i32>,
    pub npc_count: i32,
    pub npc_ids: Vec<i32>,
    pub entity_removal_count: i32,
    pub entity_removal_ids: Vec<i32>,
    pub entity_update_count: i32,
    pub entity_update_ids: Vec<i32>,
    /// Sparse ownership: empty slots are pointer-sized; occupied appearances are
    /// boxed once on receive and re-applied from the same independent `Packet`.
    pub player_appearance_buffer: Vec<Option<Box<Packet>>>,

    /// Scene height map, `groundh[level][x][z]` sized `[4][105][105]`,
    /// shared with the region base the last `map_build` installed (and with
    /// every other bot in that region). Writers go through `Arc::make_mut`.
    pub groundh: Arc<LevelHeightmaps>,
    /// Map-land flags `mapl[level][x][z]` (`MapFlag` bits), sized
    /// `[BuildArea.LEVELS][BuildArea.SIZE][BuildArea.SIZE]`, shared with the
    /// region base like `groundh`.
    pub mapl: Arc<MapFlags>,
    /// The 3D scene graph. Only a client that renders needs it: `None`
    /// while `render_world_wanted` is false, and the simulation then reads
    /// its locs from `region` + `loc_overlay`.
    pub world: Option<Box<World>>,
    /// One collision grid per level. Clean planes are the region base's
    /// shared `Arc`s; a dynamic loc change copies only its plane.
    pub collision: [Arc<CollisionMap>; 4],
    /// The shared simulation result of the last `map_build`.
    region: Arc<SharedRegionBase>,
    /// Tiles whose locs changed since that build.
    loc_overlay: LocOverlay,
    /// Bumped on every applied loc change.
    loc_generation: u64,
    /// Bumped whenever `map_build` installs a region.
    region_build_generation: u64,
    /// Whether this client keeps a 3D `world` (see `set_render_world_wanted`).
    render_world_wanted: bool,
    /// `map_build` released the parked map bytes; `PreparedMapArchive`
    /// re-reads them on demand.
    map_build_data_dropped: bool,
    /// One value a host derives from this client and shares between its
    /// readers (see [`DerivedSlot`]).
    pub derived: DerivedSlot,
    pub minusedlevel: i32,
    pub zone_update_x: i32,
    pub zone_update_z: i32,
    /// `groundObj` from client-ts: the object stacks on scene tiles, keyed
    /// by `(level, x, z)`. Only occupied tiles are stored.
    pub ground_obj: GroundObjects,
    pub loc_changes: LinkList<LocChange>,
    zone_replay_marks: ZoneReplayMarks,
    pub projectiles: LinkList<ClientProj>,
    pub spotanims: LinkList<MapSpotAnim>,
    /// `selfSlot`/`membersAccount` from `UPDATE_PID`; `worldUpdateNum`
    /// counts `gameLoop` passes while drawing (zeroed when not drawing and
    /// at the end of `game_draw`). `cycleLogic1` (the loc-change scene
    /// cycle counter) lives on `Renderer`. Slice 2.
    pub self_slot: i32,
    pub members_account: i32,
    pub world_update_num: i32,
    /// The host advances persistent animation state without a render head.
    /// False preserves the standalone renderer-owned update path.
    pub(crate) hosted_animation_cycles: bool,

    pub stat_base_level: Vec<i32>,
    pub stat_effective_level: Vec<i32>,
    pub stat_xp: Vec<i32>,
    pub var: Vec<i32>,
    /// Server-authoritative var values (`varServ` from client-ts); `var`
    /// follows them once `VARP_SYNC` confirms.
    pub var_serv: Vec<i32>,
    pub runenergy: i32,
    /// `runweight` from client-ts (143): the carried-weight stat, sent by
    /// `UPDATE_RUNWEIGHT` as a signed g2.
    pub runweight: i32,

    /// Music control plane (`Client.ts` `midiActive`/`midiSong`/...; Java
    /// `midivol` ladder 0 / -400 / -800 / -1200). `midi` is the backend
    /// (`NullMidi` headless, `RustyMidi` behind `audio`).
    pub midi_active: bool,
    pub midi_song: i32,
    pub next_midi_song: i32,
    pub next_music_delay: i32,
    pub midi_fading: bool,
    pub midi_volume: i32,
    pub midi: Arc<Mutex<dyn Midi>>,
    /// A zone-song change held by `saveMidi(fading=true)`: `(bytes, midivol)`
    /// played by `music_tick` once the current song has faded out to the
    /// floor.
    pub midi_pending: Option<(Vec<u8>, i32)>,
    /// The backend holds a song until the host's background SoundFont load
    /// finishes (`sound::preload_sound_font_async`); `music_tick` starts it.
    pub midi_deferred: bool,
    /// True once the first song/jingle has been handed to the backend; the
    /// first song plays immediately (Java first-song short-circuit), later
    /// zone-song changes fade the current song out first.
    pub midi_playing: bool,

    /// The period fade and current JagFX playback, shared with the audio
    /// output thread. `saveMidi`/`stopMidi`/`setMidiVolume` arm the fade;
    /// `AudioOut` steps it from the device clock and advances the wave cursor.
    pub fade: Arc<Mutex<Fade>>,
    pub waves: Arc<Mutex<WavePlayback>>,
    /// Last wave accepted by Java's one-wave signlink player. A matching
    /// id/loop pair resets the retained playback cursor (`wavereplay`) but
    /// does not move this accepted wave's arbitration deadline.
    pub last_wave_id: i32,
    pub last_wave_loops: i32,
    last_wave_start: Option<Instant>,
    last_wave_len: usize,

    /// `SYNTH_SOUND` queue (`Client.ts` `waveEnabled`/`waveIds`/...).
    pub wave_enabled: bool,
    /// `waveVolume` from client-ts (clientcode 4): 0/-400/-800/-1200; 4 mutes.
    pub wave_volume: i32,
    /// `chatEffects` from client-ts (clientcode 6).
    pub chat_effects: i32,
    pub wave_count: i32,
    pub wave_ids: Vec<i32>,
    pub wave_loops: Vec<i32>,
    pub wave_delay: Vec<i32>,
    /// The `JagFX` table (`sounds.dat` init lands with the loading task).
    pub jagfx: JagFX,

    pub menu_num_entries: i32,
    pub menu_option: Vec<String>,
    pub menu_action: Vec<i32>,
    pub menu_param_a: Vec<i32>,
    pub menu_param_b: Vec<i32>,
    pub menu_param_c: Vec<i32>,
    /// Minimenu chrome (`Client.ts` `isMenuOpen`/`menuArea`/`menuX`/...,
    /// 444-450): `open_menu` opens the menu in the panel holding the click
    /// (`menu_area` 0 viewport, 1 side, 2 chat) and clamps its geometry
    /// into that panel; `draw_minimenu` renders it there.
    pub is_menu_open: bool,
    pub menu_area: i32,
    pub menu_x: i32,
    pub menu_y: i32,
    pub menu_width: i32,
    pub menu_height: i32,
    /// `objSelectedName`/`targetOp`/`targetMask` (TS 440/447/449): the
    /// Use/Target hint text and the spell target mask for `draw_feedback`;
    /// set by the `USEHELD_START`/`TGT_*` doAction arms (Task 3).
    pub obj_selected_name: String,
    pub target_op: String,
    pub target_mask: i32,
    /// `crossX`/`crossY`/`crossMode`/`crossCycle` (TS 373-376): the
    /// crosshair position for the last op click, set by the `doAction` /
    /// `interactWithLoc` arms (mode 2) and the walk consume (mode 1). The
    /// 8 sprite frames plot here live on `Renderer`.
    pub cross_x: i32,
    pub cross_y: i32,
    pub cross_mode: i32,
    pub cross_cycle: i32,
    /// Anticheat oplogic counters (Java `Client.java` static fields),
    /// accumulated inside the `doAction` arms and flushed as the
    /// `ANTICHEAT_OPLOGIC*` packets when they pass their thresholds.
    pub oplogic1: i32,
    pub oplogic2: i32,
    pub oplogic3: i32,
    pub oplogic4: i32,
    pub oplogic5: i32,
    pub oplogic6: i32,
    pub oplogic7: i32,
    pub oplogic8: i32,
    pub oplogic9: i32,
    pub cyclelogic2: i32,
    pub(crate) cyclelogic7_legacy: i32,
    pub(crate) outbound: OutboundState,
    /// `Client.cyclelogic6` from client-ts (a TS static, instance here):
    /// anticheat counter sent with `ANTICHEAT_CYCLELOGIC6` from
    /// `addPlayers` when the dest flag is cleared on arrival.
    pub cyclelogic6: i32,
    /// `reportAbuseInput`/`reportAbuseMuteOption`/`reportAbuseComId` (TS):
    /// the report-abuse form state set by the `ABUSE_REPORT` doAction arm.
    pub report_abuse_input: String,
    pub report_abuse_mute_option: bool,
    pub report_abuse_com_id: i32,

    /// Every scene tile of the last successful `tryMove` BFS (src → dest).
    /// The `route_x`/`route_z` lists below that are only direction-change
    /// waypoints for the MOVE packet (capped at 25). Nav debug paints this
    /// full path while the click is live; arrival, cancel (`UNSET_MAP_FLAG`),
    /// logout/login, and off-path publish retire it. Scene rebuild shifts
    /// the stored scene coords with the origin so world tiles stay stable.
    pub try_move_path: Vec<(i32, i32)>,
    pub try_move_nearest: i32,
    pub minimap_flag_x: i32,
    pub minimap_flag_z: i32,
    pub map_build_base_x: i32,
    pub map_build_base_z: i32,
    pub map_build_centre_zone_x: i32,
    pub map_build_centre_zone_z: i32,
    pub map_build_prev_base_x: i32,
    pub map_build_prev_base_z: i32,
    pub within_tutorial_island: bool,
    pub awaiting_player_info: bool,
    pub scene_load_start_time: Instant,
    pub map_build_index: Vec<i32>,
    pub map_build_ground_file: Vec<i32>,
    pub map_build_location_file: Vec<i32>,
    pub map_build_ground_data: Vec<Option<Vec<u8>>>,
    pub map_build_location_data: Vec<Option<Vec<u8>>>,
    /// Only opcode 53 retains a template grid; ordinary clients allocate none.
    map_build_region_377: Option<Rebuild377>,

    pub use_mode: i32,
    pub target_mode: i32,
    /// `oneMouseButton` (Java `Client.java` 808): the one-button-mouse
    /// option (`WINDOW_STATUS`), 0 off 1 on — a left click on a multi-entry
    /// menu opens it instead of firing the last entry (TS 8370-8372).
    pub one_mouse_button: i32,
    /// `playerOp`/`playerOpPriority` (TS 412-413): the five right-click
    /// options on other players, set by `SET_PLAYER_OP` and consumed by
    /// `add_player_options`.
    pub player_op: [Option<String>; 5],
    pub player_op_priority: [bool; 5],
    pub redraw_side: bool,
    /// Side-tab state (`Client.ts` `sideIcon`/`activeIcon`): `side_icon[icon]`
    /// is the interface id drawn on tab `icon` (-1 hidden), `active_icon` the
    /// selected tab. The modal ids are the open side/chat interfaces (-1 none);
    /// `IF_OPENSIDE`/`IF_CLOSE` populate them in the HUD task.
    pub active_icon: i32,
    pub side_icon: [i32; 14],
    pub side_modal_id: i32,
    pub chat_modal_id: i32,
    /// The open main modal (Java `mainModalId`), set by the report-abuse
    /// button in `chat_mode_loop` and cleared by `close_modal` (-1 none).
    pub main_modal_id: i32,
    /// Java 377 fullscreen main and overlay layers; -1 means closed.
    pub fullscreen_interface_id_0: i32,
    pub fullscreen_interface_id_1: i32,
    /// `mainOverlayId` (TS): the interface drawn above the game view,
    /// written by `IF_OPENOVERLAY` (-1 none).
    pub main_overlay_id: i32,
    /// `tutComId` (TS): the tutorial chat interface, set by `TUT_OPEN`
    /// (-1 none).
    pub tut_com_id: i32,
    /// Java 289 aString4: None is no acknowledgement; Some("") still is one.
    pub tut_com_message: Option<String>,
    /// `tutFlashIcon` (TS): the flashing tutorial side tab, set by
    /// `TUT_FLASH` (-1 none).
    pub tut_flash_icon: i32,
    /// `dialogInputOpen` (TS): a server-opened chatback prompt is active.
    /// R377's name-versus-amount mode lives in `Outbound377`.
    pub dialog_input_open: bool,
    /// `dialogInput` text shared by amount prompts and the R377 name prompt;
    /// each mode applies its own validation and response packet.
    pub dialog_input: String,
    /// `resumedPauseButton` (TS): the pause button latched since the last
    /// modal transition.
    pub resumed_pause_button: bool,
    /// `overMainComId`/`overSideComId`/`overChatComId` (TS 453-456): the
    /// component under the pointer in each region, from the `update_if_pointer`
    /// walk (TS `buildMinimenu` 2524-2566). Defaults 0 like TS — 0 means
    /// nothing hovered; a hidden layer still draws while its id matches.
    pub over_main_com_id: i32,
    pub over_side_com_id: i32,
    pub over_chat_com_id: i32,
    /// `lastOverComId` (TS 453): the walk's running value, reset between the
    /// main/side/chat regions.
    pub last_over_com_id: i32,
    /// `hoveredSlot`/`hoveredSlotComId` (TS 385/389): the TYPE_INV slot under
    /// the pointer — set even on empty slots (the Task 8 drop target).
    pub hovered_slot: i32,
    pub hovered_slot_com_id: i32,
    pub target_com_id: i32,
    pub obj_com_id: i32,
    pub obj_selected_slot: i32,
    pub obj_selected_com_id: i32,
    /// `selectedArea`/`selectedComId`/`selectedItem`/`selectedCycle`
    /// (TS 378-381): the last OP_HELD slot and its 15-cycle outline
    /// timeout, cleared in `game_loop`.
    pub selected_area: i32,
    pub selected_com_id: i32,
    pub selected_item: i32,
    pub selected_cycle: i32,
    /// `objDragArea`/`objDragComId`/`objDragSlot`/`objGrabX`/`objGrabY`/
    /// `objGrabThreshold`/`objDragCycles` (TS 383-391): the in-flight
    /// inventory drag grabbed from a TYPE_INV click. `obj_drag_area` is
    /// 1 main modal, 2 side panel, 3 chat modal, 0 none.
    pub obj_drag_area: i32,
    pub obj_drag_com_id: i32,
    pub obj_drag_slot: i32,
    pub obj_grab_x: i32,
    pub obj_grab_y: i32,
    pub obj_grab_threshold: bool,
    pub obj_drag_cycles: i32,
    /// `bankArrangeMode` (TS): the bank's arrange-mode toggle; when 1,
    /// drops into a bank interface insert instead of swapping.
    pub bank_arrange_mode: i32,

    pub out: Packet,
    pub r#in: Packet,
    pub ptype: i32,
    pub ptype0: i32,
    pub ptype1: i32,
    pub ptype2: i32,
    pub psize: i32,

    pub stream: Option<ClientStream>,
    /// OnDemand worker (TS `onDemand`); `None` without a `versionlist` pack
    /// in the cache dir, which behaves like TS `onDemand === null`.
    pub on_demand: Option<OnDemand>,
    pub staffmodlevel: i32,
    pub mouse_tracked: bool,
    pub random_in: Option<Isaac>,
    pub jag_checksum: [i32; 9],

    /// Per-client login uid, sent in the 274 handshake RSA block. `new`
    /// fills it with a random non-zero i32 (`login_uid()`); the host may
    /// overwrite it with a profile uid before `login`.
    pub login_uid: i32,
    pub login_user: String,
    pub login_pass: String,
    pub login_mes1: String,
    pub login_mes2: String,
    pub loop_cycle: i32,

    /// `lastProgressPercent`/`lastProgressMessage` from client-ts (144-145):
    /// the most recent `draw_progress` values, readable even headless.
    /// `http_port` is the web-origin port of the later HTTP jag fetch (TS
    /// `getJagChecksums` downloads `/crc` from it); default 80, tests that
    /// stub HTTP set it, and `client-play --http-port` overrides it for a
    /// non-privileged local web server.
    pub last_progress_percent: i32,
    pub last_progress_message: String,
    pub http_port: u16,
    /// `alreadyStarted` from client-ts: set at the start of `maininit`;
    /// a second `maininit` call is a no-op.
    pub already_started: bool,
    /// Base wait between `maininit` HTTP retries (TS `getJagChecksums`/
    /// `getJagFile` start at 5 s and double to a 60 s cap), spent as one
    /// countdown tick per second (`retry_countdown`). Tests that stub HTTP
    /// set it small so retry paths do not sleep.
    pub fetch_retry_wait: Duration,

    /// Render-adjacent bridges to the separate `Renderer` (task 2b): the
    /// 3D pick list `game_draw_main` mirrors onto `Client` so the sim's
    /// `build_minimenu`/`add_world_options` can read it without a renderer
    /// handle, the brightness change `apply_clientcode` defers for the
    /// renderer to gamma-correct the texture palettes at the next draw, and
    /// the scrollbar input state (`chat_interface`/`scroll_grabbed`/
    /// `scroll_input_padding`/`scroll_cycle`) that the sim's menu walk
    /// (`add_component_options` → `do_scrollbar`) reads/writes.
    pub pick_count: i32,
    pub pick_typecodes: Vec<i32>,
    pub pending_brightness: Option<f64>,
    /// Shared texture-average cache: `finish_build` (sim, scene build)
    /// reads the per-texture average brightness for the ground overlays;
    /// the renderer refreshes it whenever it re-gammas the texture palettes
    /// (`prepare_game`, brightness changes). Zeroed before any renderer ran,
    /// which matches `Pix3DDraw::get_texture_average` for missing palettes.
    pub tex_average: [i32; 50],
    /// `chatInterface` from client-ts (480): the synthetic IfType the chat
    /// scrollbar reads/writes (not in the jag), synced to the chat scroll
    /// state by `game_draw`/`draw_chat`.
    pub chat_interface: IfTypeMut,
    /// Scrollbar input state (`scrollGrabbed`/`scrollInputPadding`/
    /// `scrollCycle` from client-ts 338-340): `scroll_grabbed` widens the
    /// track hit area to 32 px while held, and `scroll_cycle` is the
    /// mouse-held repeat (set from `shell.mouse_button` at the top of
    /// `game_draw`, since the TS GameShell already ticks it).
    pub scroll_grabbed: bool,
    pub scroll_input_padding: i32,
    pub scroll_cycle: i32,
    /// `loginscreen` from client-ts (1378-1416): the title-screen state
    /// (0 = login form, 2 = invalid, 3 = connecting); written by
    /// `title_screen_loop`/`fail_title_login`, read by `title_screen_draw`.
    pub loginscreen: i32,
    /// `loginSelect` from client-ts: the focused login field (0 user,
    /// 1 pass).
    pub login_select: i32,
    /// `redrawFrame` from client-ts: the title frame redraw latch.
    pub redraw_frame: bool,

    /// Camera state (`Client.ts` `gameDrawMain`/`camFollow`/`followCamera`,
    /// 3222-4465): the orbit camera the 3D pass follows and the per-frame
    /// eye it produces. `orbit_camera_pitch/yaw/x/z`, the two velocity
    /// fields, `camera_pitch_clamp`, and `macro_camera_angle` default as
    /// the TS field initializers; `macro_camera_x/z` exist for
    /// `followCamera` but stay 0 (the TS random-drift block is not ported);
    /// `cam_*` holds the `camFollow` result.
    pub cam_x: i32,
    pub cam_y: i32,
    pub cam_z: i32,
    pub cam_pitch: i32,
    pub cam_yaw: i32,
    /// Cutscene camera from client-ts (`cinemaCam`/`camLookAt*`/
    /// `camMoveTo*` 132-146, `camShake*` 147-156): the CAM_* packets drive
    /// `cinema_camera()`, and `cam_shake_*` jitter the rendered eye each
    /// frame. The payload mapping keeps the TS field names even though it
    /// is shifted: `cam_shake_axis` holds the packet's `ran` byte,
    /// `cam_shake_ran` its `amp` byte and `cam_shake_amp` its `rate` byte.
    /// The `rand` source the jitter uses lives on `Renderer`.
    pub cinema_cam: bool,
    pub cam_look_at_lx: i32,
    pub cam_look_at_lz: i32,
    pub cam_look_at_hei: i32,
    pub cam_look_at_rate: i32,
    pub cam_look_at_rate2: i32,
    pub cam_move_to_lx: i32,
    pub cam_move_to_lz: i32,
    pub cam_move_to_hei: i32,
    pub cam_move_to_rate: i32,
    pub cam_move_to_rate2: i32,
    pub cam_shake: [bool; 5],
    pub cam_shake_axis: [i32; 5],
    pub cam_shake_ran: [i32; 5],
    pub cam_shake_amp: [i32; 5],
    pub cam_shake_cycle: [i32; 5],
    pub orbit_camera_pitch: i32,
    pub orbit_camera_yaw: i32,
    pub orbit_camera_yaw_velocity: i32,
    pub orbit_camera_pitch_velocity: i32,
    pub orbit_camera_x: i32,
    pub orbit_camera_z: i32,
    pub macro_camera_x: i32,
    pub macro_camera_z: i32,
    pub camera_pitch_clamp: i32,
    pub macro_camera_angle: i32,
    pub redraw_icons: bool,
    pub redraw_chat: bool,
    pub redraw_chat_mode: bool,
    /// Minimap state kept on `Client` because the sim reads/writes it:
    /// `minimap_state` (the click gate, set by `SET_MINIMAP_STATE`),
    /// `minimap_level` (the level the minimap buffer was built for, reset
    /// by `login`/`map_build`), and the macro angle/zoom read by
    /// `minimap_loop`. The minimap buffers/sprites live on `Renderer`.
    pub minimap_state: i32,
    pub minimap_level: i32,
    pub macro_minimap_angle: i32,
    pub macro_minimap_zoom: i32,
    /// The hint fields (TS 161-165) gate the `minimapDrawArrow` branch
    /// (`hintType` 0 → skipped).
    pub hint_type: i32,
    pub hint_npc: i32,
    pub hint_player: i32,
    pub hint_tile_x: i32,
    pub hint_tile_z: i32,
    /// `hintHeight`/`hintOffsetX`/`hintOffsetZ` from client-ts (161-165):
    /// the tile-hint arrow's height above the tile and the per-type tile
    /// corner offset, read by `HINT_ARROW`.
    pub hint_height: i32,
    pub hint_offset_x: i32,
    pub hint_offset_z: i32,
    pub chat_public_mode: i32,
    pub chat_private_mode: i32,
    pub chat_trade_mode: i32,
    /// Chat history (`Client.ts` `chatType`/`chatUsername`/`chatText`, 100
    /// slots) and the input line. `chat_scroll_height` defaults to 78 and is
    /// recomputed by `draw_chat` as TS does.
    pub chat_type: [i32; 100],
    pub chat_username: [String; 100],
    pub chat_text: [String; 100],
    pub chat_input: String,
    pub chat_scroll_pos: i32,
    pub chat_scroll_height: i32,
    /// Stable per-message id: bumped once per `add_chat` append so hosts can
    /// refer to a chat line without snapshot-owned counters.
    pub chat_seq: u64,
    /// Ignore list and `chatDisabled` from client-ts (`ignoreCount`/
    /// `ignoreUserhash[100]`/`chatDisabled`). The CHAT mask reads them for
    /// the `type <= 1` skip; the list itself is filled by the social slice.
    pub ignore_count: i32,
    pub ignore_userhash: [i64; 100],
    pub chat_disabled: i32,
    /// Friend list and PM state from client-ts (`friendCount`/
    /// `friendUserhash[200]`/`friendUsername[200]`/`friendNodeId[200]`/
    /// `friendServerStatus`/`privateMessageIds[100]`/`privateMessageCount`)
    /// plus the local `nodeId` (static in TS, default 10) the friend sort
    /// compares against.
    pub friend_count: i32,
    pub friend_userhash: [i64; 200],
    pub friend_username: [String; 200],
    pub friend_node_id: [i32; 200],
    pub friend_server_status: i32,
    /// LAST_LOGIN_INFO fields and the selected welcome component. The IP is
    /// retained for state parity but is never included in diagnostics.
    pub last_login_ip: i32,
    pub days_since_login: i32,
    pub days_since_recovery_change: i32,
    pub last_login_message_count: i32,
    pub members_warning: i32,
    pub welcome_interface_id: i32,
    pub last_login_dns_display: Option<String>,
    /// Complete revision-377 LAST_LOGIN_INFO, without synchronous DNS.
    pub last_login_377: Option<crate::client::packet_377::LastLogin377>,
    pub private_message_ids: [i32; 100],
    pub private_message_count: i32,
    pub node_id: i32,
    /// Social enter-name dialog from client-ts (`socialInputOpen`/
    /// `socialInput`/`socialInputType` 1-5/`socialInputHeader`/
    /// `socialUserhash`): the add/del friend (1/2), PM (3) and add/del
    /// ignore (4/5) prompts. `splitPrivateChat` (clientcode 8) splits the
    /// PM overlay out of the main chat area.
    pub social_input_open: bool,
    pub social_input: String,
    pub social_input_type: i32,
    pub social_input_header: String,
    pub social_userhash: i64,
    pub split_private_chat: i32,
    /// Player-design (300-327) state from client-ts 559-564: the gender
    /// flag, the preview redraw latch, and the kit/colour selection.
    /// `idk_design_part` inits at -1 (the brief's choice over TS's
    /// zero-filled `Int32Array`, so an empty idk table never indexes kit 0);
    /// `idk_design_button1/2` snapshot the male/female switch-button
    /// graphics (TS 10822-10836).
    pub idk_design_gender: bool,
    pub idk_design_redraw: bool,
    pub idk_design_part: [i32; 7],
    pub idk_design_colour: [i32; 5],
    pub idk_design_button1: Option<String>,
    pub idk_design_button2: Option<String>,

    /// Reconnect flag of the most recent `login` call (`None` until the
    /// first login). `lostCon` reestablishes with `reconnect = true`
    /// (wrapper opcode 18); the flag is how the reconnect path is observed.
    pub last_login_reconnect: Option<bool>,
    /// Host-title state bitset: external reconnect owner, hosted chrome, and a
    /// pending login request. This replaces the pre-existing owner `bool`, so
    /// the hosted title does not grow each `Client`.
    hosted_title_state: u8,
    /// Socket-adopt flag: when true, the next `login(reconnect = true)`
    /// reuses `stream` (`Client::adopt_from`) instead of opening a new TCP
    /// — the opcode-18 handshake runs in place so a channel-head tune swaps
    /// net+sim without a TCP drop. Cleared at the start of that login.
    pub baton: bool,
    /// Deadline for the next `login` call's socket I/O
    /// ([`Client::set_login_deadline`]); taken by that call.
    login_deadline: Option<Instant>,
    /// Cancel handle for the next `login` call's socket
    /// ([`Client::set_login_cancel`]); taken by that call.
    login_cancel: Option<LoginCancel>,
    /// `logoutTimer` from Java: frames remaining until a requested logout.
    pub logout_timer: i32,
    /// `rebootTimer` from client-ts (140): seconds until the server reboot,
    /// sent by `UPDATE_REBOOT_TIMER` scaled by 30 (the `gameLoop` tick
    /// counts it down in the overlay).
    pub reboot_timer: i32,
    /// Wall-clock dead-server watchdog: `Instant` of the last full in-game
    /// packet (or login grant). `gameLoop` calls `lostCon` once the stamp
    /// is older than [`SERVER_TIMEOUT`] — elapsed time, not a pass count,
    /// so a parked host slot (one `gameLoop` pass per ~600 ms, not 20 ms)
    /// still detects a dead server in ~15 s, not ~450 s. `None` until the
    /// first grant/packet (never trips the watchdog).
    pub last_response: Option<Instant>,
    /// Last successful outbound flush. `game_loop` writes `NO_TIMEOUT` after
    /// one wall-clock second of silence, independent of host pump cadence.
    pub last_outbound: Instant,
    /// `errorLoading` from Java/TS: missing required cache jag or a failed
    /// map request. `mainloop` returns immediately; framerate is 1.
    pub error_loading: bool,
    /// Packet-family generations (`ClientGens`): bumped by `handle_packet`
    /// after every applied packet so the host can tell which world slices
    /// changed since its last poll.
    pub gens: ClientGens,
    /// Monotonic count of applied local-player `PLAYER_INFO` Teleport events.
    /// The host uses it to fence measurements without inferring from tile distance.
    pub local_player_teleport_watermark: u64,
    /// Generation watermark at the most recent successful login grant.
    /// A packet drain can straddle a reconnect, so its beginning/end alone
    /// cannot identify which decoded updates belong to the new connection.
    session_start_gens: ClientGens,
    /// Bridge for unconverted handlers that call logout internally instead of
    /// returning failure. Cleared at R289 dispatch entry, set by lifecycle reset.
    r289_packet_reset: bool,
    /// A revision-289 idle request whose containing frame was accepted by
    /// `ClientStream::write` and is still inside `logout_timer`'s window.
    pending_local_idle_request: bool,
    /// First typed session-exit cause. It survives teardown until the host
    /// consumes it and is cleared by the next successful login.
    session_exit_reason: Option<SessionExitReason>,
    /// The last session ended in the in-world connection-loss branch, which
    /// keeps the map for a reconnect (see [`Client::session_resumable`]).
    session_resumable: bool,
    /// Frames this session dispatched, and the last few of them, for the
    /// protocol-error reason.
    session_frames: u64,
    recent_frames: RecentFrames,
}

#[path = "actor_289.rs"]
mod actor_289;

#[path = "misc_289.rs"]
mod misc_289;

#[path = "runtime_377.rs"]
mod runtime_377;

#[path = "scene_residency.rs"]
mod scene_residency;

#[path = "zone_289.rs"]
mod zone_289;

use scene_residency::LocSlot;
pub use scene_residency::{DerivedSlot, GroundObjects};
mod action_items;
mod action_locs;
mod action_npcs;
mod action_objects;
mod action_players;
mod action_social;
mod actions;
mod assets;
mod audio;
mod client_imports;
#[cfg(test)]
mod client_tests;
mod constants;
mod construct;
mod construction_state;
mod core;
mod entities;
mod entities_npc;
mod helpers;
mod ifaces;
mod init;
mod interfaces;
mod login;
mod menu;
mod menu_entities;
mod menu_input;
mod outbound_state;
mod packets;
mod packets_dispatch;
mod packets_rebuild;
mod r289;
mod r289_decode;
mod r289_dispatch;
mod render;
mod runtime;
mod runtime_loops;
mod runtime_midi;
mod session;
mod social;
mod update;
mod walk;

pub use assets::JagFileSpec;
pub use constants::{APPLET_H, APPLET_W};
pub use core::{
    AssetFetchError, CheatAdmission, CheatRefusal, CheatSend, ClientAdoptionError, ClientGens,
    InboundFrame, InventoryPacketState, LocalAnimationUpdate, MainModalPacketState, RecentFrames,
    Scrollbar, SessionExitReason,
};
pub use walk::TryMoveArgs;

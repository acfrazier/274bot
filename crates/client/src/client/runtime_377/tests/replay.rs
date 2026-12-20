use super::*;

pub(super) struct CaptureReplay377 {
    pub(super) client: Client,
    pub(super) frame_count: usize,
    pub(super) dialogue_pages: usize,
    pub(super) head_updates: usize,
    pub(super) animations: usize,
    pub(super) text_updates: usize,
    pub(super) hide_updates: usize,
    pub(super) map_flag_resets: usize,
    pub(super) interface_closes: usize,
}

struct ReplayContext<'a> {
    client: &'a Client,
    models: &'a [u8],
    midi: &'a [u8],
}

impl PacketContext377 for ReplayContext<'_> {
    fn contains(&self, kind: R, id: i32) -> bool {
        let table = match kind {
            R::Model => Some(self.models),
            R::Midi => Some(self.midi),
            _ => None,
        };
        if let Some(table) = table {
            return usize::try_from(id)
                .ok()
                .and_then(|id| table.get(id * 2..id * 2 + 2))
                .is_some_and(|bytes| bytes != [0, 0]);
        }
        self.client.contains(kind, id)
    }
    fn inventory_capacity(&self, id: i32) -> Option<usize> {
        self.client.inventory_capacity(id)
    }
    fn visible_player_count(&self) -> Option<usize> {
        self.client.visible_player_count()
    }
    fn visible_npc_count(&self) -> Option<usize> {
        self.client.visible_npc_count()
    }
}

fn load_replay_client(cache_dir: &str) -> (Client, Vec<u8>, Vec<u8>) {
    let (cache, ifaces, overlays) =
        Client::load_cache_revision(cache_dir, true, ClientRevision::R377).unwrap();
    let versionlist = JagFile::new(std::fs::read(format!("{cache_dir}/versionlist")).unwrap());
    let model_versions = versionlist.read("model_version").unwrap();
    let midi_versions = versionlist.read("midi_version").unwrap();
    let mut client = Client::from_shared_with_revision(
        ClientConfig {
            host: "127.0.0.1".into(),
            port: 43595,
            cache_dir: cache_dir.into(),
            members: true,
            lowmem: true,
        },
        Arc::new(cache),
        Arc::new(ifaces),
        Arc::new(overlays),
        ClientRevision::R377,
    );
    client.ingame = true;
    client.local_player = Some(ClientPlayer::default());
    (client, model_versions, midi_versions)
}

fn count_frame_opcodes(replay: &mut CaptureReplay377, opcode: u8) {
    match opcode {
        109 => replay.dialogue_pages += 1,
        162 => replay.head_updates += 1,
        2 => replay.animations += 1,
        232 => replay.text_updates += 1,
        82 => replay.hide_updates += 1,
        61 => replay.map_flag_resets += 1,
        29 => replay.interface_closes += 1,
        _ => {}
    }
}

fn frame_bytes(frame: &serde_json::Value) -> Vec<u8> {
    frame["payload"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_u64().unwrap() as u8)
        .collect()
}

fn check_spawn_position(client: &Client) {
    let local = client.local_player.as_ref().unwrap();
    assert!(local.ready);
    assert_eq!(
        (
            client.map_build_base_x + local.route_x[0],
            client.map_build_base_z + local.route_z[0]
        ),
        (3094, 3106)
    );
    assert!(client.npc_count > 0);
}

fn replay_capture(cache_dir: &str, capture_path: &str, check_spawn: bool) -> CaptureReplay377 {
    let (client, model_versions, midi_versions) = load_replay_client(cache_dir);
    let capture: serde_json::Value =
        serde_json::from_slice(&std::fs::read(capture_path).unwrap()).unwrap();
    let frames = capture["inbound"].as_array().unwrap();
    let mut replay = CaptureReplay377 {
        client,
        frame_count: frames.len(),
        dialogue_pages: 0,
        head_updates: 0,
        animations: 0,
        text_updates: 0,
        hide_updates: 0,
        map_flag_resets: 0,
        interface_closes: 0,
    };
    for frame in frames {
        let opcode = frame["opcode"].as_u64().unwrap() as u8;
        count_frame_opcodes(&mut replay, opcode);
        let bytes = frame_bytes(frame);
        let context = ReplayContext {
            client: &replay.client,
            models: &model_versions,
            midi: &midi_versions,
        };
        let operation = decode_packet_377(opcode, &bytes)
            .unwrap()
            .validate(&context)
            .unwrap()
            .into_operation();
        replay.client.preflight_377(&operation).unwrap();
        let open_chat = matches!(&operation, O::Interface(I::OpenChat { .. }));
        let close_interface = matches!(&operation, O::Interface(I::Close));
        if open_chat {
            replay.client.resumed_pause_button = true;
        }
        if check_spawn && opcode == 5 {
            check_spawn_position(&replay.client);
        }
        if let Some(publication) = replay.client.apply_operation_377(operation) {
            publication.publish(&mut replay.client.gens);
        }
        if open_chat || close_interface {
            assert!(!replay.client.resumed_pause_button);
        }
        if close_interface {
            assert_eq!(replay.client.chat_modal_id, -1);
        }
    }
    replay
}

#[test]
fn actual_engine_login_capture_replays_against_its_cache() {
    let (Ok(cache_dir), Ok(capture)) = (
        std::env::var("CLIENT_377_RUNTIME_CACHE_DIR"),
        std::env::var("CLIENT_377_CAPTURE"),
    ) else {
        eprintln!(
                "377 captured replay not provisioned: set CLIENT_377_RUNTIME_CACHE_DIR and CLIENT_377_CAPTURE"
            );
        return;
    };
    let mut replay = replay_capture(&cache_dir, &capture, true);
    assert!(!replay.client.ingame);
    assert!(matches!(
        replay.client.take_session_exit_reason(),
        Some(SessionExitReason::ServerLogout { .. })
    ));
    eprintln!(
            "377 replayed {} actual engine frames with actual cache references; no socket, asset delivery, or scene2 rendering claimed",
            replay.frame_count
        );
}

#[test]
fn actual_engine_interaction_capture_replays_dialogue_cohort() {
    let (Ok(cache_dir), Ok(capture)) = (
        std::env::var("CLIENT_377_RUNTIME_CACHE_DIR"),
        std::env::var("CLIENT_377_INTERACTION_CAPTURE"),
    ) else {
        eprintln!(
                "377 interaction replay not provisioned: set CLIENT_377_RUNTIME_CACHE_DIR and CLIENT_377_INTERACTION_CAPTURE"
            );
        return;
    };
    let mut replay = replay_capture(&cache_dir, &capture, false);
    assert!(replay.dialogue_pages >= 5);
    assert!(replay.head_updates > 0);
    assert!(replay.animations > 0);
    assert!(replay.text_updates > 0);
    assert!(replay.hide_updates > 0);
    assert!(replay.map_flag_resets > 0);
    assert!(replay.interface_closes > 0);
    assert_eq!(replay.client.chat_modal_id, -1);
    assert!(!replay.client.resumed_pause_button);
    assert!(!replay.client.ingame);
    assert!(matches!(
        replay.client.take_session_exit_reason(),
        Some(SessionExitReason::ServerLogout { .. })
    ));
    eprintln!(
        "377 replayed {} captured dialogue interaction frames; {} IF_OPENCHAT pages applied",
        replay.frame_count, replay.dialogue_pages
    );
}

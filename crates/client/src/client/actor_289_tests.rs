#[cfg(test)]
mod fidelity_tests {
    use super::super::*;
    use crate::config::ObjType;

    fn appearance(parts: &[u16]) -> Appearance {
        let mut raw = vec![0, 0];
        for (slot, &part) in parts.iter().enumerate() {
            if part == 0 {
                raw.push(0);
            } else {
                raw.extend(part.to_be_bytes());
            }
            if slot == 0 && part == u16::MAX {
                raw.extend([0, 0]);
                break;
            }
        }
        raw.extend([0; 5]);
        raw.extend([255; 14]);
        raw.extend(1i64.to_be_bytes());
        raw.extend([3, 0, 0]);
        Appearance::decode(raw)
    }

    #[test]
    fn fidelity_b2_appearance_uses_last_nonzero_worn_team_and_resets() {
        let cache = Cache {
            objs: [7, 0, 9]
                .map(|team| ObjType {
                    team,
                    ..ObjType::default()
                })
                .into(),
            ..Cache::default()
        };
        let mut player = ClientPlayer::default();
        let mut parts = [0; 12];
        parts[..4].copy_from_slice(&[512, 513, 514, 65_534]);
        appearance(&parts).apply(&mut player, &cache);
        assert_eq!(player.team, 9);
        appearance(&[0; 12]).apply(&mut player, &cache);
        assert_eq!(player.team, 0);
        appearance(&parts).apply(&mut player, &cache);
        appearance(&[u16::MAX]).apply(&mut player, &cache);
        assert_eq!(player.team, 0, "transmog must not read retained worn slots");
    }
    #[test]
    fn local_player_teleport_watermark_tracks_applied_mode_three_only() {
        let mut client = crate::client::test_support::isolated_client_handle(
            crate::client::ClientConfig {
                host: String::new(),
                port: 0,
                cache_dir: String::new(),
                members: false,
                lowmem: true,
            },
            crate::io::ClientRevision::R274,
        );
        client.local_player = Some(ClientPlayer::default());
        let local = LOCAL_PLAYER_INDEX as usize;

        ActorFrame {
            npc: false,
            plane: Some(0),
            retained: vec![LOCAL_PLAYER_INDEX],
            removed: Vec::new(),
            movements: vec![(
                local,
                Movement::Teleport {
                    x: 1,
                    z: 0,
                    jump: true,
                },
            )],
            masks: Vec::new(),
        }
        .apply(&mut client);
        assert_eq!(client.local_player_teleport_watermark, 1);

        ActorFrame {
            npc: false,
            plane: None,
            retained: vec![LOCAL_PLAYER_INDEX],
            removed: Vec::new(),
            movements: vec![(
                local,
                Movement::Step {
                    run: true,
                    first: 0,
                    second: Some(0),
                },
            )],
            masks: Vec::new(),
        }
        .apply(&mut client);
        assert_eq!(client.local_player_teleport_watermark, 1);

        client.players[0] = Some(Box::new(ClientPlayer::default()));
        ActorFrame {
            npc: false,
            plane: None,
            retained: vec![LOCAL_PLAYER_INDEX, 0],
            removed: Vec::new(),
            movements: vec![(
                0,
                Movement::Teleport {
                    x: 2,
                    z: 0,
                    jump: true,
                },
            )],
            masks: Vec::new(),
        }
        .apply(&mut client);
        assert_eq!(client.local_player_teleport_watermark, 1);
    }
}

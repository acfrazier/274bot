//! Optional LIVE draw-level render trace.
//!
//! Compiled only with `--features render-diagnostics`. Ordinary release
//! builds must not mention this module. There is no public start/take API,
//! no TLS recorder, and no hot-path `env::var` once the OnceLock config is
//! parsed. Enable at runtime with `BOT_RENDER_TRACE=1` plus a tile region
//! and/or loc IDs; output stops after `BOT_RENDER_TRACE_FRAMES` (max 300).

mod events;
mod pixel_roi;
mod pixel_roi_sample;
mod shades;
mod state;

pub use self::events::*;
pub use self::pixel_roi::*;
pub use self::pixel_roi_sample::*;
pub use self::shades::*;
pub use self::state::*;

#[cfg(test)]
mod tests {
    use super::shades::{format_hist, shade_stats, ShadeKey, MAX_HIST_BUCKETS, SENTINEL};
    use super::state::{loc_id, loc_kind};
    use super::*;

    #[test]
    fn region_chebyshev_includes_betty_north_wall() {
        let f = TraceFilter::from_env_values(Some(3012), Some(3261), Some(4), &[], None);
        assert!(f.tile_in_region(3011, 3261));
        assert!(f.tile_in_region(3013, 3261));
        assert!(f.tile_in_region(3012, 3262));
        assert!(f.tile_in_region(3010, 3257));
        assert!(!f.tile_in_region(3020, 3270));
    }

    #[test]
    fn ids_filter_locs_but_entities_in_region_pass() {
        let f = TraceFilter::from_env_values(Some(3012), Some(3261), Some(4), &[908, 1838], None);
        assert!(f.matches(3013, 3261, 908, 2));
        assert!(f.matches(3012, 3261, 1838, 2));
        assert!(!f.matches(3012, 3261, 724, 2));
        assert!(f.matches(3012, 3258, 1, 1));
        assert!(!f.matches(3100, 3300, 908, 2));
    }

    #[test]
    fn empty_ids_match_any_loc_in_region() {
        let f = TraceFilter::from_env_values(Some(3012), Some(3261), Some(4), &[], None);
        assert!(f.matches(3011, 3261, 724, 2));
        assert!(f.matches(3012, 3262, 1902, 2));
        assert!(!f.matches(2900, 3200, 908, 2));
    }

    #[test]
    fn frames_clamp_to_300() {
        let f = TraceFilter::from_env_values(None, None, None, &[], Some(9999));
        assert_eq!(f.max_frames, 300);
        assert_eq!(f.origin_x, 3012);
        assert_eq!(f.origin_z, 3261);
        let zero = TraceFilter::from_env_values(None, None, None, &[], Some(0));
        assert_eq!(zero.max_frames, 1);
    }

    fn betty_cam() -> FrameCam {
        FrameCam {
            cycle: 1,
            eye_x: 6720,
            eye_y: -1097,
            eye_z: 5512,
            yaw: 0,
            pitch: 256,
            pre_jitter_x: 6720,
            pre_jitter_y: -1097,
            pre_jitter_z: 5512,
            orbit_x: (3012 - 2960) << 7,
            orbit_z: (3258 - 3208) << 7,
            orbit_yaw: 0,
            orbit_pitch: 256,
            macro_x: 0,
            macro_z: 0,
            macro_angle: 0,
            base_x: 2960,
            base_z: 3208,
        }
    }

    #[test]
    fn unarmed_paints_do_not_consume_cap() {
        let f = TraceFilter::from_env_values(Some(3012), Some(3261), Some(4), &[908], Some(300));
        let mut counted = 0u32;
        let unready = FrameCam {
            base_x: 0,
            base_z: 0,
            orbit_x: 0,
            orbit_z: 0,
            ..betty_cam()
        };
        let lumbridge = FrameCam {
            base_x: 3200,
            base_z: 3200,
            orbit_x: (3222 - 3200) << 7,
            orbit_z: (3218 - 3200) << 7,
            ..betty_cam()
        };
        // Same Port-Sarim-sized build as Betty, orbit still far south.
        let same_build_far = FrameCam {
            orbit_x: (3010 - 2960) << 7,
            orbit_z: (3228 - 3208) << 7,
            ..betty_cam()
        };
        for cam in [unready, lumbridge, same_build_far] {
            assert!(!station_near(&cam, &f), "{cam:?}");
            if station_near(&cam, &f) {
                counted += 1;
            }
        }
        assert_eq!(counted, 0);
        assert!(station_near(&betty_cam(), &f));
        if station_near(&betty_cam(), &f) {
            counted += 1;
        }
        assert_eq!(counted, 1);
    }

    #[test]
    fn handoff_labels_missing_not_drawn() {
        assert_eq!(
            handoff_action(HandoffState {
                occluded: true,
                submitted: false,
                model: "n/a",
            }),
            "occluded"
        );
        assert_eq!(
            handoff_action(HandoffState {
                occluded: false,
                submitted: true,
                model: "resolved",
            }),
            "submitted"
        );
        assert_eq!(
            handoff_action(HandoffState {
                occluded: false,
                submitted: false,
                model: "missing",
            }),
            "missing"
        );
        assert_eq!(
            handoff_action(HandoffState {
                occluded: false,
                submitted: false,
                model: "n/a",
            }),
            "skipped"
        );
        assert_eq!(
            handoff_action(HandoffState {
                occluded: false,
                submitted: false,
                model: "",
            }),
            "missing"
        );
    }

    #[test]
    fn shade_hist_orders_values_and_caps_buckets() {
        assert_eq!(format_hist(&[]), "none");
        assert_eq!(format_hist(&[2, 2, 3778, 2]), "2:3,3778:1");
        let many: Vec<i32> = (0..30).collect();
        let hist = format_hist(&many);
        assert!(hist.starts_with("0:1,1:1"));
        assert!(hist.ends_with("+6"), "{hist}");
        assert_eq!(hist.matches(',').count(), MAX_HIST_BUCKETS);
    }

    #[test]
    fn shade_stats_count_lightness_2_not_as_unlit() {
        let (min, max, unlit, shade2, sentinel) = shade_stats(&[0, 2, 3778, SENTINEL, 130]);
        assert_eq!(min, 0);
        assert_eq!(max, SENTINEL);
        assert_eq!(unlit, 1);
        // 2 and 130 (0x82) both have lightness 2; sentinel is excluded.
        assert_eq!(shade2, 2);
        assert_eq!(sentinel, 1);
    }

    #[test]
    fn shade_identity_connects_primitive_and_tile() {
        let wall = ShadeKey {
            layer: 1,
            world_x: 3011,
            world_z: 9816,
            id: 1417,
        };
        let other_tile = ShadeKey {
            layer: 1,
            world_x: 3010,
            world_z: 9816,
            id: 1417,
        };
        let ground = ShadeKey {
            layer: 0,
            world_x: 3011,
            world_z: 9816,
            id: 0,
        };
        assert_ne!(wall, other_tile);
        assert_ne!(wall, ground);
        assert_eq!(wall.id, 1417);
    }

    #[test]
    fn packed_roi_hist_counts_zero_palette2_rgb2_other_and_clamps() {
        // 4×3 surface; slot request extends past the right edge.
        let mut px = vec![0i32; 12];
        px[0] = 0x0000_0000;
        px[1] = 0x0009_0707;
        px[2] = 0x0002_0202;
        px[3] = 0x00ff_0000;
        px[4] = 0x0009_0707;
        px[5] = 0x0002_0202;
        px[6] = 0x00ff_0000;
        px[7] = 0x00ff_0000;
        let h = packed_roi_hist(
            &px,
            4,
            3,
            RoiRect {
                x0: 0,
                y0: 0,
                x1: 5,
                y1: 1,
            },
        );
        assert_eq!(
            h,
            PackedHist {
                n: 8,
                zero: 1,
                palette2: 2,
                rgb2: 2,
                other: 3,
            }
        );
        let empty = packed_roi_hist(
            &px,
            4,
            3,
            RoiRect {
                x0: 9,
                y0: 9,
                x1: 10,
                y1: 10,
            },
        );
        assert_eq!(empty.n, 0);
        assert_eq!(empty.zero + empty.palette2 + empty.rgb2 + empty.other, 0);
    }

    #[test]
    fn rgba_roi_hist_maps_expand_channels_to_the_same_buckets() {
        // expand_rgba: 0x00RRGGBB → [R,G,B,255]
        let rgba = [
            0x00, 0x00, 0x00, 255, // zero
            0x09, 0x07, 0x07, 255, // colour_table[2] @ 0.8
            0x02, 0x02, 0x02, 255, // measured PNG hole
            0x74, 0x59, 0x2a, 255, // gold-ish other
        ];
        let h = rgba_roi_hist(
            &rgba,
            4,
            1,
            RoiRect {
                x0: 0,
                y0: 0,
                x1: 3,
                y1: 0,
            },
        );
        assert_eq!(
            h,
            PackedHist {
                n: 4,
                zero: 1,
                palette2: 1,
                rgb2: 1,
                other: 1,
            }
        );
    }

    #[test]
    fn cave_slot_applet_is_area_game_blit_plus_scene_roi() {
        assert_eq!(
            (CAVE_SLOT_SX0, CAVE_SLOT_SY0, CAVE_SLOT_SX1, CAVE_SLOT_SY1),
            (288, 80, 353, 120)
        );
        let n = packed_roi_hist(
            &vec![0i32; 512 * 334],
            512,
            334,
            RoiRect {
                x0: CAVE_SLOT_SX0,
                y0: CAVE_SLOT_SY0,
                x1: CAVE_SLOT_SX1,
                y1: CAVE_SLOT_SY1,
            },
        );
        assert_eq!(n.n, 66 * 41);
    }

    #[test]
    fn pixel_roi_sample_requires_scene2_and_armed_and_is_once() {
        assert!(
            !pixel_roi_should_sample(SampleGate {
                scene_state: 1,
                armed: true,
                already: false,
            }),
            "last-FBO freeze must not sample"
        );
        assert!(
            !pixel_roi_should_sample(SampleGate {
                scene_state: 2,
                armed: false,
                already: false,
            }),
            "unarmed TRACE must not sample"
        );
        assert!(
            !pixel_roi_should_sample(SampleGate {
                scene_state: 2,
                armed: true,
                already: true,
            }),
            "already dumped"
        );
        assert!(pixel_roi_should_sample(SampleGate {
            scene_state: 2,
            armed: true,
            already: false,
        }));
    }

    fn cam(cycle: i32, eye_x: i32) -> PixelRoiCam {
        PixelRoiCam {
            cycle,
            eye_x,
            eye_y: -664,
            eye_z: 5924,
            yaw: 0,
            pitch: 128,
            origin_x: 2960,
            origin_z: 9760,
            trace_frame: 1,
        }
    }

    fn image(min_x: f32) -> PixelRoiImage {
        PixelRoiImage {
            logical_min: [min_x, 0.0],
            logical_size: [765.0, 503.0],
            fb_scale: [2.0, 2.0],
            domain: PixelRoiCoordDomain::LogicalImGui,
        }
    }

    #[test]
    fn delayed_readback_keeps_production_cam_when_live_changes() {
        let produced =
            PixelRoiMeta::produced(7, cam(100, 6607), PackedHist::EMPTY, PackedHist::EMPTY);
        let mut live = cam(200, 1);
        attach_upload(
            &mut produced.clone(),
            PackedHist::EMPTY,
            PackedHist::EMPTY,
            0,
            "alice",
            3,
        );
        let bind = bind_shot(produced, image(16.0));
        live.cycle = 999;
        live.eye_x = 0;
        assert_eq!(label_cam(&bind, Some(&live)).cycle, 100);
        assert_eq!(label_cam(&bind, Some(&live)).eye_x, 6607);
        assert_eq!(bind.image.logical_min[0], 16.0);
        assert_eq!(bind.image.domain, PixelRoiCoordDomain::LogicalImGui);
        assert_eq!(
            pixel_roi_proof(true, Some(&bind)),
            PixelRoiProof::Accept { frame_id: 7 }
        );
    }

    #[test]
    fn selection_change_does_not_relabel_enqueued_bind() {
        let mut meta = PixelRoiMeta::produced(
            4,
            cam(10, 1),
            PackedHist {
                n: 1,
                ..PackedHist::EMPTY
            },
            PackedHist::EMPTY,
        );
        attach_upload(
            &mut meta,
            PackedHist {
                n: 1,
                ..PackedHist::EMPTY
            },
            PackedHist::EMPTY,
            0,
            "alice",
            1,
        );
        let bind = bind_shot(meta, image(8.0));
        let later = PixelRoiMeta::produced(9, cam(11, 2), PackedHist::EMPTY, PackedHist::EMPTY);
        assert_eq!(bind.meta.frame_id, 4);
        assert_eq!(
            bind.meta.upload.as_ref().map(|u| u.slot.as_str()),
            Some("alice")
        );
        assert_eq!(bind.meta.upload.as_ref().map(|u| u.generation), Some(1));
        assert_ne!(later.frame_id, bind.meta.frame_id);
        assert_eq!(
            pixel_roi_ids_agree(
                bind.meta.frame_id,
                bind.meta.upload.as_ref().map(|u| u.frame_id)
            ),
            PixelRoiProof::Accept { frame_id: 4 }
        );
        assert_eq!(
            pixel_roi_ids_agree(bind.meta.frame_id, Some(later.frame_id)),
            PixelRoiProof::RejectMismatch {
                reason: "frame-id-mismatch"
            }
        );
    }

    fn slot_pixels(tag: i32) -> (Vec<i32>, Vec<i32>) {
        let game = vec![tag; 512 * 334];
        let mut draw = vec![0i32; 765 * 503];
        for y in 0..334 {
            for x in 0..512 {
                draw[((y + 4) * 765 + (x + 4)) as usize] = tag;
            }
        }
        (game, draw)
    }

    #[test]
    fn later_armed_stamp_is_the_screenshot_proof_not_the_first() {
        let (g1, d1) = slot_pixels(0x020202);
        let (g2, d2) = slot_pixels(0x090707);
        let first = stamp_cpu_slot_pixels(Some((&g1, 512, 334)), Some((&d1, 765, 503)), cam(1, 1))
            .expect("first stamp");
        let later = stamp_cpu_slot_pixels(Some((&g2, 512, 334)), Some((&d2, 765, 503)), cam(2, 2))
            .expect("later stamp");
        assert_ne!(first.frame_id, later.frame_id);
        assert_eq!(first.area_game.rgb2, 66 * 41);
        assert_eq!(later.area_game.palette2, 66 * 41);
        assert_eq!(
            pixel_roi_proof(false, None),
            PixelRoiProof::RejectUnavailable {
                reason: "no-screenshot-request"
            }
        );
        let bind = bind_shot(later.clone(), image(16.0));
        assert_eq!(
            pixel_roi_proof(true, Some(&bind)),
            PixelRoiProof::Accept {
                frame_id: later.frame_id
            }
        );
        assert_ne!(
            pixel_roi_proof(true, Some(&bind)),
            PixelRoiProof::Accept {
                frame_id: first.frame_id
            }
        );
        assert_eq!(
            pixel_roi_proof(true, None),
            PixelRoiProof::RejectUnavailable {
                reason: "no-attached-bind"
            }
        );
    }

    #[test]
    fn tracked_then_untracked_cpu_or_gpu_or_other_slot_rejects_stale_presented() {
        reset_pixel_roi_ui();
        let alice = PixelRoiMeta::produced(
            4,
            cam(10, 1),
            PackedHist {
                n: 8,
                ..PackedHist::EMPTY
            },
            PackedHist::EMPTY,
        );
        prepare_present_roi(Some((alice.clone(), "alice", 1)));
        arm_game_image_cpu_upload();
        complete_cpu_upload(&[0u32; 4], &[0u8; 16], 2, 2);
        note_game_image_fb(16.0, 0.0, 765.0, 503.0, 2.0, 2.0);
        note_readback_context("alice");
        assert_eq!(
            snapshot_shot_bind().expect("tracked alice").meta.frame_id,
            4
        );

        prepare_present_roi(None);
        arm_game_image_cpu_upload();
        complete_cpu_upload(&[1u32; 4], &[1u8; 16], 2, 2);
        note_readback_context("alice");
        assert!(
            snapshot_shot_bind().is_none(),
            "untracked CPU present must drop alice ROI"
        );

        prepare_present_roi(Some((alice.clone(), "alice", 2)));
        arm_game_image_cpu_upload();
        complete_cpu_upload(&[0u32; 4], &[0u8; 16], 2, 2);
        note_readback_context("alice");
        assert!(snapshot_shot_bind().is_some());
        arm_game_image_gpu_present();
        note_gpu_texture_changed();
        note_readback_context("alice");
        assert!(
            snapshot_shot_bind().is_none(),
            "new GPU texture must drop prior CPU ROI"
        );

        prepare_present_roi(Some((alice, "alice", 3)));
        arm_game_image_cpu_upload();
        complete_cpu_upload(&[0u32; 4], &[0u8; 16], 2, 2);
        note_gpu_texture_held();
        note_readback_context("alice");
        assert_eq!(
            snapshot_shot_bind()
                .expect("held GPU/CPU image")
                .meta
                .frame_id,
            4
        );
        note_readback_context("bob");
        assert!(
            snapshot_shot_bind().is_none(),
            "readback context for another slot must not accept alice ROI"
        );
    }

    #[test]
    fn cave_slot_png_roi_is_logical_imgui_times_framebuffer_scale() {
        let image = PixelRoiImage {
            logical_min: [16.0, 0.0],
            logical_size: [765.0, 503.0],
            fb_scale: [2.0, 2.0],
            domain: PixelRoiCoordDomain::LogicalImGui,
        };
        let (x0, y0, x1, y1) = cave_slot_png_roi(&image, 765.0, 503.0);
        let (ax0, ay0, ax1, ay1) = cave_slot_applet();
        assert_eq!(x0, ((16.0 + ax0 as f32) * 2.0) as i32);
        assert_eq!(y0, (ay0 as f32 * 2.0) as i32);
        assert_eq!(x1, ((16.0 + ax1 as f32) * 2.0) as i32);
        assert_eq!(y1, (ay1 as f32 * 2.0) as i32);
        assert_eq!((ax0, ay0, ax1, ay1), (292, 84, 357, 124));
    }

    #[test]
    fn loc_identity_decodes_loc_typecode_not_info_byte() {
        // addLoc: loc id in bits 14.., kind loc via 0x40000000; typecode2 is
        // the signed ((angle << 6) + shape) info byte (cave wall angle 3).
        let typecode = (1417i32 << 14).wrapping_add(0x4000_0000);
        let typecode2 = (3i32 << 6).wrapping_shl(24) >> 24;
        assert_eq!(loc_id(typecode), 1417);
        assert_eq!(loc_kind(typecode), 2);
        assert_ne!(loc_id(typecode2), 1417);
        assert_ne!(loc_kind(typecode2), 2);
    }
}

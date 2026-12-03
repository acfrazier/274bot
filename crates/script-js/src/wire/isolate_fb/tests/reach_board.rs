//! Reach, collision and puzzle-board snapshot tables.

use super::*;

fn reach_words(bits: &[usize]) -> Vec<u32> {
    let mut words = vec![0u32; 3];
    for &i in bits {
        words[i / 32] |= 1u32 << (i % 32);
    }
    words
}

#[test]
fn encode_decode_reach_view_round_trips() {
    let walkable = reach_words(&[0, 31, 32, 53, 63, 64]);
    let reachable = reach_words(&[0, 32, 53]);
    let adj = reach_words(&[0, 31, 32, 53, 64]);
    let mut exact_rank = vec![u16::MAX; 9 * 8];
    exact_rank[0] = 0;
    exact_rank[32] = 7;
    exact_rank[53] = 11;
    let mut adjacent_rank = exact_rank.clone();
    adjacent_rank[31] = 6;
    adjacent_rank[64] = 13;
    let mut input = empty_input(4);
    input.reach = ReachViewInput {
        available: true,
        base_x: 3200,
        base_z: 3200,
        level: 0,
        width: 9,
        height: 8,
        walkable: &walkable,
        reachable: &reachable,
        reachable_adj: &adj,
        exact_rank: &exact_rank,
        adjacent_rank: &adjacent_rank,
        step: &[],
        canlight: &walkable,
        stamp: 0,
    };
    let bytes = encode_snapshot(&input);
    let view = decode_snapshot(&bytes).expect("snapshot decodes");
    assert!(view.has_reach(), "keyframe carries reach");
    let reach = view.reach().expect("reach table");
    assert!(reach.available());
    assert_eq!(
        (
            reach.base_x(),
            reach.base_z(),
            reach.level(),
            reach.width(),
            reach.height()
        ),
        (3200, 3200, 0, 9, 8)
    );
    let got_walkable = reach.walkable().expect("walkable bits");
    assert_eq!(got_walkable.iter().collect::<Vec<_>>(), walkable);
    assert_eq!(
        reach
            .reachable()
            .expect("reachable bits")
            .iter()
            .collect::<Vec<_>>(),
        reachable
    );
    assert_eq!(
        reach
            .reachable_adj()
            .expect("adjacent bits")
            .iter()
            .collect::<Vec<_>>(),
        adj
    );
    assert_eq!(
        reach
            .exact_rank()
            .expect("exact ranks")
            .iter()
            .collect::<Vec<_>>(),
        exact_rank
    );
    assert_eq!(
        reach
            .adjacent_rank()
            .expect("adjacent ranks")
            .iter()
            .collect::<Vec<_>>(),
        adjacent_rank
    );
    assert!(reach.step().expect("step vector").is_empty());
    assert_eq!(
        reach
            .canlight()
            .expect("lighting bits")
            .iter()
            .collect::<Vec<_>>(),
        walkable
    );
    assert_eq!(got_walkable.get(0) & (1 << 31), 1 << 31, "bit 31 in word 0");
    assert_eq!(got_walkable.get(1) & 1, 1, "bit 32 in word 1");
    assert_eq!(got_walkable.get(1) & (1 << 21), 1 << 21, "bit 53 in word 1");
    assert_eq!(got_walkable.get(1) & (1 << 31), 1 << 31, "bit 63 in word 1");
    assert_eq!(got_walkable.get(2) & 1, 1, "bit 64 in word 2");
}

#[test]
fn omitted_reach_is_absent_when_unchanged() {
    let mut input = empty_input(1);
    let walkable = reach_words(&[1]);
    let step = vec![0u8, 2, 0];
    let rank = vec![0u16, 1, u16::MAX];
    input.reach = ReachViewInput {
        available: true,
        base_x: 1,
        base_z: 2,
        level: 0,
        width: 9,
        height: 8,
        walkable: &walkable,
        reachable: &walkable,
        reachable_adj: &walkable,
        exact_rank: &rank,
        adjacent_rank: &rank,
        step: &step,
        canlight: &[],
        stamp: 0,
    };
    let (keyframe, fp) = encode_snapshot_delta(None, &input, false);
    let kf = decode_snapshot(&keyframe).expect("keyframe");
    assert!(kf.has_reach());
    assert_eq!(
        kf.reach()
            .expect("reach")
            .step()
            .expect("step vector")
            .iter()
            .collect::<Vec<_>>(),
        step
    );
    let (delta, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(!view.has_reach(), "unchanged reach omitted from delta");
    assert!(view.reach().is_none());
}

#[test]
fn unavailable_reach_is_posted_when_cleared() {
    let walkable = reach_words(&[0]);
    let rank = vec![0u16];
    let mut input = empty_input(1);
    input.reach = ReachViewInput {
        available: true,
        base_x: 3200,
        base_z: 3200,
        level: 0,
        width: 9,
        height: 8,
        walkable: &walkable,
        reachable: &walkable,
        reachable_adj: &walkable,
        exact_rank: &rank,
        adjacent_rank: &rank,
        step: &[2],
        canlight: &[],
        stamp: 0,
    };
    let (_keyframe, fp) = encode_snapshot_delta(None, &input, false);
    input.reach = ReachViewInput::UNAVAILABLE;
    let (delta, _) = encode_snapshot_delta(Some(&fp), &input, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(view.has_reach(), "available→unavailable must post reach");
    let reach = view.reach().expect("cleared view");
    assert!(!reach.available());
    assert_eq!(reach.width(), 0);
    assert!(reach.walkable().expect("walkable bits").is_empty());
    assert!(reach.exact_rank().expect("exact ranks").is_empty());
    assert!(reach.adjacent_rank().expect("adjacent ranks").is_empty());
    assert!(reach.step().expect("step vector").is_empty());
    assert!(reach.canlight().expect("lighting bits").is_empty());
}

#[test]
fn canlight_present_zeros_are_not_omitted_and_unavailable_clears_stale_bits() {
    let walkable = reach_words(&[0]);
    let rank = vec![0u16];
    let zeros = vec![0u32; 1];
    let lit = vec![1u32];
    let mut input = empty_input(1);
    input.reach = ReachViewInput {
        available: true,
        base_x: 3200,
        base_z: 3200,
        level: 1,
        width: 9,
        height: 8,
        walkable: &walkable,
        reachable: &walkable,
        reachable_adj: &walkable,
        exact_rank: &rank,
        adjacent_rank: &rank,
        step: &[2],
        canlight: &lit,
        stamp: 0,
    };
    let (keyframe, fp) = encode_snapshot_delta(None, &input, false);
    let kf = decode_snapshot(&keyframe).expect("keyframe");
    assert_eq!(
        kf.reach()
            .expect("reach")
            .canlight()
            .expect("lighting bits")
            .iter()
            .collect::<Vec<_>>(),
        lit
    );

    input.reach.canlight = &zeros;
    let (delta, fp2) = encode_snapshot_delta(Some(&fp), &input, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(view.has_reach(), "canlight change must post reach");
    assert_eq!(
        view.reach()
            .expect("reach")
            .canlight()
            .expect("lighting bits")
            .iter()
            .collect::<Vec<_>>(),
        zeros
    );

    input.reach = ReachViewInput::UNAVAILABLE;
    let (cleared, _) = encode_snapshot_delta(Some(&fp2), &input, false);
    let view = decode_snapshot(&cleared).expect("cleared");
    assert!(view.has_reach());
    assert!(view
        .reach()
        .expect("cleared")
        .canlight()
        .expect("lighting bits")
        .is_empty());
}

#[test]
fn collision_keyframe_posts_and_unchanged_delta_omits() {
    let flags = vec![0i32, 1, 2, 3];
    let mut native = NativeFactsInput {
        collision: Some(CollisionViewInput {
            available: true,
            base_x: 3200,
            base_z: 3200,
            level: 0,
            width: 2,
            height: 2,
            flags: &flags,
        }),
        ..NativeFactsInput::default()
    };
    let input = empty_input(1);
    let (keyframe, fp) = encode_snapshot_delta_with_native(None, &input, native, false);
    let kf = decode_snapshot(&keyframe).expect("keyframe");
    assert!(kf.has_collision());
    let c = kf.collision().expect("collision");
    assert!(c.available());
    assert_eq!(
        c.flags()
            .expect("collision flags")
            .iter()
            .collect::<Vec<_>>(),
        flags
    );
    let (delta, fp2) = encode_snapshot_delta_with_native(Some(&fp), &input, native, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(!view.has_collision(), "unchanged collision omitted");
    assert!(
        std::sync::Arc::ptr_eq(&fp.collision.flags, &fp2.collision.flags),
        "unchanged tick reuses the last flags Arc"
    );

    native.collision = Some(CollisionViewInput::UNAVAILABLE);
    let (cleared, _) = encode_snapshot_delta_with_native(Some(&fp2), &input, native, false);
    let view = decode_snapshot(&cleared).expect("cleared");
    assert!(view.has_collision(), "available→false must post");
    let c = view.collision().expect("cleared");
    assert!(!c.available());
    assert!(c.flags().expect("collision flags").is_empty());
}

#[test]
fn first_post_without_collision_table_omits_field() {
    let input = empty_input(1);
    let bytes = encode_snapshot(&input);
    let view = decode_snapshot(&bytes).expect("snapshot");
    assert!(!view.has_collision());
}

fn board_row(ops: &[String], id: i32, slot: i32, component_id: i32) -> ItemRowInput<'_> {
    ItemRowInput {
        name: Some("Piece"),
        count: 1,
        id,
        ops,
        noted: false,
        cert: -1,
        component_id,
        slot,
    }
}

fn board_native<'a>(
    rows: &'a [ItemRowInput<'a>],
    size: i32,
    generation: u64,
) -> NativeFactsInput<'a> {
    NativeFactsInput {
        puzzle_board: Some(PuzzleBoardInput {
            component_id: 6600,
            size,
            items: rows,
            generation,
        }),
        ..NativeFactsInput::default()
    }
}

#[test]
fn omitted_puzzle_board_is_absent_on_an_old_buffer() {
    // A buffer written before the board slots existed (append-only
    // schema): both slots are absent and the generation reads 0.
    let mut b = flatbuffers::FlatBufferBuilder::new();
    let mut snapshot = SnapshotBuilder::new(&mut b);
    snapshot.add_tick(7);
    let root = snapshot.finish();
    b.finish(root, None);
    let view = Snapshot::from_bytes(b.finished_data()).expect("old snapshot");
    assert!(!view.has_puzzle_board());
    assert!(view.puzzle_board().is_none());
    assert!(!view.has_puzzle_board_generation());
    assert_eq!(view.puzzle_board_generation(), 0);
}

#[test]
fn keyframe_without_a_board_posts_neither_slot() {
    let bytes = encode_snapshot(&empty_input(1));
    let view = decode_snapshot(&bytes).expect("keyframe");
    assert!(!view.has_puzzle_board());
    assert!(!view.has_puzzle_board_generation());
}

#[test]
fn present_puzzle_board_writes_identity_size_and_rows_in_one_table() {
    let ops = vec!["Take".to_string()];
    let rows = [
        board_row(&ops, 2201, 3, 6600),
        board_row(&[], 2202, 4, 6600),
    ];
    let native = board_native(&rows, 25, 4);
    let (bytes, _) = encode_snapshot_delta_with_native(None, &empty_input(1), native, false);
    let view = decode_snapshot(&bytes).expect("keyframe");
    let board = view.puzzle_board().expect("present board");
    assert_eq!(board.component_id(), 6600);
    assert_eq!(board.size(), 25);
    let items = board.items().expect("board items");
    assert_eq!(items.len(), 2, "one row per stored slot, no gap rows");
    let first = items.get(0);
    assert_eq!(first.id(), 2201);
    assert_eq!(first.slot(), 3);
    assert_eq!(first.component_id(), 6600);
    assert_eq!(
        first
            .ops()
            .expect("item operations")
            .iter()
            .collect::<Vec<_>>(),
        vec!["Take"]
    );
    let second = items.get(1);
    assert_eq!(second.id(), 2202);
    assert_eq!(second.slot(), 4);
    assert!(second.ops().expect("item operations").is_empty());
    assert_eq!(view.puzzle_board_generation(), 4);
}

#[test]
fn wrong_size_is_posted_as_observed_not_filled() {
    // Nine slots holding two pieces: the link_obj_type length is the
    // observation. Not items.len(), and never filled to a panel size.
    let rows = [board_row(&[], 2201, 0, 6600), board_row(&[], 2202, 7, 6600)];
    let native = board_native(&rows, 9, 1);
    let (bytes, _) = encode_snapshot_delta_with_native(None, &empty_input(1), native, false);
    let view = decode_snapshot(&bytes).expect("keyframe");
    let board = view.puzzle_board().expect("present board");
    assert_eq!(board.size(), 9);
    let items = board.items().expect("board items");
    assert_eq!(items.len(), 2, "rows are the stored slots only");
    assert_eq!(items.get(1).slot(), 7, "the empty slot 6 is not a row");
}

#[test]
fn closed_puzzle_board_is_a_present_empty_observation() {
    let native = NativeFactsInput {
        puzzle_board: Some(PuzzleBoardInput {
            component_id: -1,
            size: 0,
            items: &[],
            generation: 9,
        }),
        ..NativeFactsInput::default()
    };
    let (bytes, _) = encode_snapshot_delta_with_native(None, &empty_input(1), native, false);
    let view = decode_snapshot(&bytes).expect("keyframe");
    let board = view.puzzle_board().expect("a close is a present object");
    assert_eq!(board.component_id(), -1);
    assert_eq!(board.size(), 0);
    assert!(board.items().expect("board items").is_empty());
    assert_eq!(view.puzzle_board_generation(), 9);
}

#[test]
fn unchanged_puzzle_board_omits_both_slots() {
    let rows = [board_row(&[], 2201, 0, 6600)];
    let native = board_native(&rows, 25, 1);
    let (keyframe, fp) = encode_snapshot_delta_with_native(None, &empty_input(1), native, false);
    assert!(decode_snapshot(&keyframe)
        .expect("keyframe")
        .has_puzzle_board());
    let (delta, _) = encode_snapshot_delta_with_native(Some(&fp), &empty_input(2), native, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(!view.has_puzzle_board(), "unchanged board omitted (keep)");
    assert!(
        !view.has_puzzle_board_generation(),
        "the generation never posts without the table"
    );
}

#[test]
fn board_or_generation_change_posts_both_slots_in_one_buffer() {
    let rows = [board_row(&[], 2201, 0, 6600)];
    let base = board_native(&rows, 25, 1);
    let (_, fp) = encode_snapshot_delta_with_native(None, &empty_input(1), base, false);

    // A piece move: the rows change, the session generation holds.
    let moved = [board_row(&[], 2202, 1, 6600)];
    let moved_native = board_native(&moved, 25, 1);
    let (delta, fp2) =
        encode_snapshot_delta_with_native(Some(&fp), &empty_input(2), moved_native, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(view.has_puzzle_board());
    assert!(
        view.has_puzzle_board_generation(),
        "a row change co-posts the generation"
    );
    assert_eq!(view.puzzle_board_generation(), 1);
    assert_eq!(
        view.puzzle_board()
            .expect("board")
            .items()
            .expect("board items")
            .get(0)
            .id(),
        2202
    );

    // A session edge: only the generation moves.
    let bumped = board_native(&moved, 25, 2);
    let (delta, _) = encode_snapshot_delta_with_native(Some(&fp2), &empty_input(3), bumped, false);
    let view = decode_snapshot(&delta).expect("delta");
    assert!(
        view.has_puzzle_board(),
        "a generation-only change still carries the table"
    );
    assert_eq!(view.puzzle_board_generation(), 2);
    assert_eq!(view.puzzle_board().expect("board").component_id(), 6600);
}

#[test]
fn generation_alone_flips_the_board_delta_bit() {
    // The fingerprint carries both halves, so a post that changes only
    // the session identity can never be mistaken for an unchanged board.
    let rows = [board_row(&[], 2201, 0, 6600)];
    let (_, fp) =
        encode_snapshot_delta_with_native(None, &empty_input(1), board_native(&rows, 25, 1), false);
    let same =
        SnapshotFingerprint::from_input_with_native(&empty_input(2), board_native(&rows, 25, 1));
    let bumped =
        SnapshotFingerprint::from_input_with_native(&empty_input(2), board_native(&rows, 25, 2));
    assert!(
        !DeltaMask::changed(&fp, &same, false).puzzle_board,
        "an unchanged board posts nothing"
    );
    assert!(
        DeltaMask::changed(&fp, &bumped, false).puzzle_board,
        "a session bump alone re-posts the whole family"
    );
    assert_eq!(bumped.puzzle_board.as_ref().expect("board").generation, 2);
}

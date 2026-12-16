//! A short walk payload must fail before allocating the claimed large plane.
//! A counting global allocator distinguishes checking the available bytes
//! first from allocating up to 256 MiB (grid) or 1 GiB (pack) and then
//! failing the read.

use api::test_support::CountingAllocator;

use nav_planner::pack::{
    decode, decode_grid, PackError, SectionId, ENTRY_BYTES, HEADER_BYTES, MAGIC, REQUIRED,
    REQUIRED_SECTIONS, VERSION,
};

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

/// Whole-world grid cap from `pack.rs` (`MAX_GRID`). Kept as a literal
/// because the constant is private and this test must not widen product
/// visibility.
const GRID_CAP: u32 = 16384;
/// No single allocation during a truncated-header decode may approach the
/// claimed payload (256 MiB grid walk bytes / 1 GiB pack walk bytes).
const SINGLE_ALLOC_LIMIT: usize = 8 << 20;

fn grid_header(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"274N");
    bytes.push(1);
    for value in [0i32, 0, 0] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&width.to_le_bytes());
    bytes.extend_from_slice(&height.to_le_bytes());
    bytes
}

fn pack_with_short_walk(width: u32, height: u32) -> Vec<u8> {
    let mut geometry = [0; 20];
    geometry[12..16].copy_from_slice(&width.to_le_bytes());
    geometry[16..20].copy_from_slice(&height.to_le_bytes());

    let mut bytes = vec![0; HEADER_BYTES + REQUIRED_SECTIONS.len() * ENTRY_BYTES];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = VERSION;
    bytes[8..12].copy_from_slice(&(REQUIRED_SECTIONS.len() as u32).to_le_bytes());
    for (index, section) in REQUIRED_SECTIONS.iter().enumerate() {
        let offset = bytes.len().next_multiple_of(8);
        bytes.resize(offset, 0);
        let body: &[u8] = if section.id == SectionId::GEOM {
            &geometry
        } else {
            &[0]
        };
        bytes.extend_from_slice(body);
        let at = HEADER_BYTES + index * ENTRY_BYTES;
        bytes[at..at + 4].copy_from_slice(&section.id.0);
        bytes[at + 4..at + 6].copy_from_slice(&section.version.to_le_bytes());
        bytes[at + 6..at + 8].copy_from_slice(&REQUIRED.to_le_bytes());
        bytes[at + 8..at + 16].copy_from_slice(&(offset as u64).to_le_bytes());
        bytes[at + 16..at + 24].copy_from_slice(&(body.len() as u64).to_le_bytes());
    }
    bytes
}

#[test]
fn short_walk_payloads_fail_before_large_allocation() {
    CountingAllocator::reset_max_single();
    let grid = grid_header(GRID_CAP, GRID_CAP);
    assert!(matches!(decode_grid(&grid), Err(PackError::Truncated)));
    assert!(
        CountingAllocator::max_single() < SINGLE_ALLOC_LIMIT,
        "truncated {GRID_CAP}x{GRID_CAP} grid allocated {} bytes in one block",
        CountingAllocator::max_single()
    );

    CountingAllocator::reset_max_single();
    let pack = pack_with_short_walk(GRID_CAP, GRID_CAP);
    assert!(matches!(
        decode(&pack),
        Err(PackError::SectionLength {
            id: SectionId::WALK
        })
    ));
    assert!(
        CountingAllocator::max_single() < SINGLE_ALLOC_LIMIT,
        "truncated {GRID_CAP}x{GRID_CAP} pack allocated {} bytes in one block",
        CountingAllocator::max_single()
    );
}

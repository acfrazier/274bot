//! Own test binary (it installs a counting global allocator): drawing the
//! open world picker costs a frame no allocation. Its rows are built when
//! the picker opens, from core's cached world list, never per frame.
use api::test_support::CountingAllocator;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tui::world_picker::WorldPicker;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn events() -> usize {
    CountingAllocator::events()
}

#[test]
fn a_drawn_world_picker_allocates_nothing() {
    for (w, h) in [(80, 24), (120, 40)] {
        let area = Rect::new(0, 0, w, h);
        for (profile, current) in [(Some("alice".to_string()), Some(2)), (None, None)] {
            let mut picker = WorldPicker::open(profile.clone(), current, 1..=30u16);
            let mut buf = Buffer::empty(area);
            let mut hits = Vec::new();
            picker.render(area, &mut buf, &mut hits);
            assert!(!hits.is_empty(), "{w}x{h}: {profile:?} draws its rows");
            for step in [0, 7, -3, 40] {
                picker.step(step);
                hits.clear();
                let before = events();
                picker.render(area, &mut buf, &mut hits);
                assert_eq!(
                    events() - before,
                    0,
                    "{w}x{h}: a frame of the picker for {profile:?} allocated"
                );
            }
            let screen: String = buf.content().iter().map(|cell| cell.symbol()).collect();
            assert!(screen.contains("World 30"), "{w}x{h}: {screen}");
        }
    }
}

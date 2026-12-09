//! Tests of [`super`]: thumbnails are built and sent once per model.

use std::cell::Cell;

use super::*;
use crate::vector::test_meshes::FakeSource;

fn source() -> FakeSource {
    let mut source = FakeSource::new(1.0);
    source.objs = vec![(995, 10), (1351, 11), (1352, 11), (379, 13)];
    source.missing = vec![13];
    source
}

fn slot(obj: i32, count: i32) -> Slot {
    Slot {
        obj,
        count,
        name: format!("item {obj}"),
    }
}

fn app() -> TuiApp {
    let mut app = TuiApp::new("test");
    app.model_source = Some(std::sync::Arc::new(source()));
    app
}

#[test]
fn a_model_shared_by_slots_and_frames_is_built_and_sent_once() {
    let mut app = app();
    let mut svgs = ItemSvgs::default();
    let sent = Cell::new(0);
    let mut upload = |svg: &str| {
        assert!(svg.starts_with("<svg ") && svg.len() < 32 * 1024);
        sent.set(sent.get() + 1);
        Some(format!("blob{}", sent.get()))
    };
    let slots = [slot(995, 1), slot(1351, 1), slot(1352, 1), slot(995, 9)];
    let first = blobs(&mut app, &mut svgs, &slots, &mut upload);
    let again = blobs(&mut app, &mut svgs, &slots, &mut upload);
    assert_eq!(first, again, "the same blob ids on every frame");
    assert_eq!(first[1], first[2], "two items on one model share its blob");
    assert_eq!(first[0], first[3], "so does one item at two stack sizes");
    assert_eq!(svgs.built(), 2, "two models, two documents");
    assert_eq!(sent.get(), 2, "and two uploads for the whole session");
}

#[test]
fn an_item_without_a_model_has_no_thumbnail_and_costs_no_upload() {
    let mut app = app();
    let mut svgs = ItemSvgs::default();
    let mut upload = |_: &str| panic!("nothing to send");
    let got = blobs(
        &mut app,
        &mut svgs,
        &[slot(379, 3), slot(7777, 1)],
        &mut upload,
    );
    assert_eq!(
        got,
        vec![None, None],
        "missing and unknown models fall back"
    );
    assert_eq!(svgs.built(), 0);
}

#[test]
fn without_a_published_cache_every_slot_falls_back_to_text() {
    let mut app = TuiApp::new("test");
    app.model_source = None;
    let mut svgs = ItemSvgs::default();
    let mut upload = |_: &str| panic!("nothing to send");
    let got = blobs(&mut app, &mut svgs, &[slot(995, 1)], &mut upload);
    assert_eq!(got.len(), 1);
}

#[test]
fn a_new_theme_redraws_the_thumbnails_in_its_colours() {
    let mut app = app();
    let mut svgs = ItemSvgs::default();
    let sent = std::cell::RefCell::new(Vec::new());
    let mut upload = |svg: &str| {
        sent.borrow_mut().push(svg.to_owned());
        Some(format!("blob{}", sent.borrow().len()))
    };
    let slots = [slot(995, 1)];
    blobs(&mut app, &mut svgs, &slots, &mut upload);
    app.look.theme = frontend_core::ThemePreset::Green;
    let green = blobs(&mut app, &mut svgs, &slots, &mut upload);
    let sent = sent.borrow();
    assert_eq!(sent.len(), 2, "one per theme");
    assert!(sent[0].contains(Palette::of(frontend_core::ThemePreset::Amber).backdrop));
    assert!(sent[1].contains(Palette::of(frontend_core::ThemePreset::Green).backdrop));
    assert_eq!(green, vec![Some("blob2".to_owned())]);
}

//! Pane rectangles at the five reference sizes, and the invariants every
//! size must keep: panes inside the area, never overlapping, tiling the
//! body.

use ratatui::layout::Rect;

use super::*;

fn area(width: u16, height: u16) -> Rect {
    Rect::new(0, 0, width, height)
}

fn rects(width: u16, height: u16, spec: &LayoutSpec) -> ShellRects {
    let area = area(width, height);
    shell_rects(area, SizeClass::of(area), spec)
}

fn widths(rects: &ShellRects) -> [u16; 3] {
    [rects.fleet.width, rects.view.width, rects.detail.width]
}

#[test]
fn the_full_layout_at_the_five_reference_sizes() {
    let spec = LayoutSpec::default();
    let compact = rects(80, 24, &spec);
    assert_eq!(compact.header, Rect::new(0, 0, 80, 2));
    assert_eq!(compact.detail, Rect::new(0, 2, 80, 18));
    assert_eq!(compact.drawer, Rect::new(0, 20, 80, 3));
    assert_eq!(compact.footer, Rect::new(0, 23, 80, 1));
    assert!(compact.fleet.is_empty() && compact.view.is_empty());

    let standard_small = rects(100, 30, &spec);
    assert_eq!(widths(&standard_small), [30, 70, 0]);
    assert_eq!(standard_small.drawer.height, 7);

    let standard = rects(120, 40, &spec);
    assert_eq!(widths(&standard), [34, 50, 36]);
    assert_eq!(standard.fleet.x, 0);
    assert_eq!(standard.view.x, 34);
    assert_eq!(standard.detail.x, 84);
    assert!(standard.minimap.is_empty());

    let large = rects(160, 45, &spec);
    assert_eq!(widths(&large), [40, 80, 40]);
    assert_eq!(large.minimap, Rect::new(120, 2, 40, MINIMAP_H));
    assert_eq!(
        large.detail,
        Rect::new(120, 2 + MINIMAP_H, 40, 32 - MINIMAP_H)
    );
    assert_eq!(large.drawer.height, 10);

    let wide = rects(200, 56, &spec);
    assert_eq!(widths(&wide), [48, 106, 46]);
}

#[test]
fn fleet_and_inspector_widths_stay_in_their_bands() {
    for width in 100..=260 {
        let class = if width >= 160 {
            SizeClass::Large
        } else {
            SizeClass::Standard
        };
        let fleet = fleet_width(class, width);
        let (low, high) = if class == SizeClass::Large {
            (40, 48)
        } else {
            (30, 36)
        };
        assert!((low..=high).contains(&fleet), "{width}: fleet {fleet}");
    }
    assert_eq!(inspector_width(SizeClass::Standard, 120), 36);
    assert!((40..=46).contains(&inspector_width(SizeClass::Large, 200)));
}

fn all_panes(rects: &ShellRects) -> [Rect; 7] {
    [
        rects.header,
        rects.fleet,
        rects.view,
        rects.detail,
        rects.minimap,
        rects.drawer,
        rects.footer,
    ]
}

fn specs() -> Vec<LayoutSpec> {
    let base = LayoutSpec::default();
    vec![
        base,
        LayoutSpec {
            simple: true,
            ..base
        },
        LayoutSpec {
            fleet_hidden: true,
            ..base
        },
        LayoutSpec {
            inspector: Some(false),
            ..base
        },
        LayoutSpec {
            inspector: Some(true),
            ..base
        },
        LayoutSpec {
            peek: true,
            inspector: Some(false),
            ..base
        },
        LayoutSpec {
            minimap: false,
            ..base
        },
        LayoutSpec {
            fleet_drawer: true,
            ..base
        },
        LayoutSpec {
            main_view: true,
            ..base
        },
        LayoutSpec {
            fleet_drawer: true,
            main_view: true,
            ..base
        },
        LayoutSpec {
            zoom: Some(Zoom::Fleet),
            ..base
        },
        LayoutSpec {
            zoom: Some(Zoom::View),
            ..base
        },
        LayoutSpec {
            zoom: Some(Zoom::Inspector),
            ..base
        },
        LayoutSpec {
            screen: Screen::Logs,
            ..base
        },
    ]
}

#[test]
fn panes_stay_inside_the_area_and_never_overlap_at_any_size() {
    for width in (80..=240).step_by(7) {
        for height in (24..=70).step_by(5) {
            for spec in specs() {
                let area = area(width, height);
                let found = shell_rects(area, SizeClass::of(area), &spec);
                let panes: Vec<Rect> = all_panes(&found)
                    .into_iter()
                    .filter(|rect| !rect.is_empty())
                    .collect();
                for (index, pane) in panes.iter().enumerate() {
                    assert!(
                        area.contains((pane.x, pane.y).into()),
                        "{width}x{height} {spec:?}"
                    );
                    assert!(
                        pane.right() <= area.right() && pane.bottom() <= area.bottom(),
                        "{width}x{height} {spec:?}: {pane:?} leaves the area"
                    );
                    for other in &panes[index + 1..] {
                        assert!(
                            !pane.intersects(*other),
                            "{width}x{height} {spec:?}: {pane:?} overlaps {other:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_columns_tile_the_body_width() {
    for width in (80..=240).step_by(3) {
        let area = area(width, 50);
        let class = SizeClass::of(area);
        if class == SizeClass::Compact {
            continue;
        }
        for spec in [
            LayoutSpec::default(),
            LayoutSpec {
                simple: true,
                ..LayoutSpec::default()
            },
        ] {
            let found = shell_rects(area, class, &spec);
            let total: u16 = widths(&found).iter().sum();
            assert_eq!(total, width, "{width}: {spec:?}");
        }
    }
}

#[test]
fn the_simple_layout_is_fleet_and_the_tab_with_no_view_and_no_minimap() {
    let simple = LayoutSpec {
        simple: true,
        ..LayoutSpec::default()
    };
    for (width, height) in [(100, 30), (120, 40), (160, 45), (200, 56)] {
        let found = rects(width, height, &simple);
        assert!(
            found.view.is_empty() && found.minimap.is_empty(),
            "{width}x{height}"
        );
        assert!(!found.fleet.is_empty() && !found.detail.is_empty());
    }
    assert_eq!(rects(160, 45, &simple).fleet.width, 40);
    assert_eq!(rects(120, 40, &simple).fleet.width, 34);
}

#[test]
fn a_zoomed_pane_fills_the_body_and_the_others_are_hidden() {
    let body = rects(120, 40, &LayoutSpec::default());
    let body = Rect::new(
        0,
        body.header.bottom(),
        120,
        body.drawer.y - body.header.bottom(),
    );
    for (zoom, pick) in [
        (
            Zoom::Fleet,
            (|r: &ShellRects| r.fleet) as fn(&ShellRects) -> Rect,
        ),
        (Zoom::View, |r| r.view),
        (Zoom::Inspector, |r| r.detail),
    ] {
        let found = rects(
            120,
            40,
            &LayoutSpec {
                zoom: Some(zoom),
                ..LayoutSpec::default()
            },
        );
        assert_eq!(pick(&found), body, "{zoom:?}");
        let shown = [found.fleet, found.view, found.detail]
            .iter()
            .filter(|rect| !rect.is_empty())
            .count();
        assert_eq!(shown, 1, "{zoom:?}");
    }
}

#[test]
fn a_hidden_inspector_peeks_beside_the_view_and_hiding_the_fleet_widens_it() {
    let hidden = LayoutSpec {
        inspector: Some(false),
        ..LayoutSpec::default()
    };
    assert_eq!(widths(&rects(120, 40, &hidden)), [34, 86, 0]);
    let peek = LayoutSpec {
        peek: true,
        ..hidden
    };
    assert_eq!(widths(&rects(120, 40, &peek)), [34, 50, 36]);
    assert_eq!(widths(&rects(100, 30, &peek)), [30, 34, 36]);
    let no_fleet = LayoutSpec {
        fleet_hidden: true,
        ..LayoutSpec::default()
    };
    assert_eq!(widths(&rects(120, 40, &no_fleet)), [0, 84, 36]);
}

#[test]
fn compact_puts_the_fleet_drawer_on_the_left_and_the_main_pane_takes_the_rest() {
    let drawer = LayoutSpec {
        fleet_drawer: true,
        ..LayoutSpec::default()
    };
    let found = rects(80, 24, &drawer);
    assert_eq!(found.fleet, Rect::new(0, 2, FLEET_DRAWER_W, 18));
    assert_eq!(
        found.detail,
        Rect::new(FLEET_DRAWER_W, 2, 80 - FLEET_DRAWER_W, 18)
    );
    let view = LayoutSpec {
        main_view: true,
        ..drawer
    };
    let found = rects(80, 24, &view);
    assert_eq!(
        found.view,
        Rect::new(FLEET_DRAWER_W, 2, 80 - FLEET_DRAWER_W, 18)
    );
    assert!(found.detail.is_empty());
    let zoomed = LayoutSpec {
        zoom: Some(Zoom::Fleet),
        ..drawer
    };
    assert_eq!(rects(80, 24, &zoomed).fleet, Rect::new(0, 2, 80, 18));
}

#[test]
fn the_minimap_needs_large_and_room_for_the_tab_under_it() {
    let spec = LayoutSpec::default();
    assert!(rects(159, 50, &spec).minimap.is_empty());
    assert!(rects(120, 50, &spec).minimap.is_empty());
    assert!(!rects(160, 45, &spec).minimap.is_empty());
    assert!(rects(
        160,
        45,
        &LayoutSpec {
            minimap: false,
            ..spec
        }
    )
    .minimap
    .is_empty());
    let tall_enough = rects(200, 56, &spec);
    assert!(tall_enough.detail.height >= 10);
}

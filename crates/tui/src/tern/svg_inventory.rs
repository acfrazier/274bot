//! The Bot tab's inventory as SVG thumbnails: the same item wireframes the
//! braille grid draws, as one compact `image/svg+xml` document per model.
//! A thumbnail is built once for its model ids and its theme and uploaded
//! once per session; every slot, and every later frame, reuses its blob id.

use std::collections::HashMap;

use frontend_core::ThemePreset;

use super::palette::Palette;
use super::svg_scene::{document, Marks};
use crate::app::TuiApp;
use crate::vector::inventory::{PITCH, THUMB_ENERGY, YAW};
use crate::vector::model::{draw_wireframe_in, Scratch};
use crate::vector::phosphor::Beam;
use crate::vector::scene::models::ModelFeed;
use crate::vector::scene::svg::SvgBeam;

/// A thumbnail's dot grid, square.
const DOTS: usize = 48;
const PATH_BUDGET: usize = 24_000;

/// One occupied inventory slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub obj: i32,
    pub count: i32,
    pub name: String,
}

/// An item's document and, once sent, its blob id.
#[derive(Debug)]
pub struct Thumb {
    pub svg: String,
    pub blob: Option<String>,
}

/// The thumbnails of a session, keyed by the item's model ids.
#[derive(Default)]
pub struct ItemSvgs {
    theme: Option<ThemePreset>,
    thumbs: HashMap<Box<[i32]>, Thumb>,
    scratch: Scratch,
    built: usize,
}

impl ItemSvgs {
    /// How many documents were generated (a model twice is one).
    pub fn built(&self) -> usize {
        self.built
    }

    /// Forget every thumbnail when the theme changed: its colours are baked
    /// into the document.
    fn follow(&mut self, theme: ThemePreset) {
        if self.theme.replace(theme) != Some(theme) {
            self.thumbs.clear();
        }
    }

    /// The thumbnail of `models`, built with the wireframe `wire` gives when
    /// there is none yet. `None` while the model is not available.
    fn thumb(
        &mut self,
        models: &[i32],
        palette: &Palette,
        wire: impl FnOnce() -> Option<std::sync::Arc<crate::vector::model::Wireframe>>,
    ) -> Option<&mut Thumb> {
        if !self.thumbs.contains_key(models) {
            let wire = wire()?;
            let mut beam = SvgBeam::new((DOTS, DOTS), false, PATH_BUDGET);
            draw_wireframe_in(&wire, &mut self.scratch, YAW, PITCH, &mut Flat(&mut beam));
            let size = beam.size();
            let svg = document(&beam.finish(), size, palette, &Marks::default());
            self.built += 1;
            self.thumbs.insert(models.into(), Thumb { svg, blob: None });
        }
        self.thumbs.get_mut(models)
    }
}

/// A thumbnail's beam: constant energy, so every edge is one weight.
struct Flat<'a>(&'a mut SvgBeam);

impl Beam for Flat<'_> {
    fn segment(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, _brightness: f32) {
        self.0.trace(x0, y0, x1, y1, THUMB_ENERGY);
    }

    fn trace(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, brightness: f32) {
        self.0.trace(x0, y0, x1, y1, brightness);
    }

    fn point(&mut self, x: f32, y: f32, brightness: f32) {
        self.0.point(x, y, brightness);
    }
}

/// Each slot's thumbnail as a blob id, `None` where the item has no model
/// (no cache published yet, or the model is missing). `upload` sends one
/// document and returns its blob id; it is called once per thumbnail for the
/// whole session, whichever slots show it.
pub fn blobs(
    app: &mut TuiApp,
    svgs: &mut ItemSvgs,
    slots: &[Slot],
    upload: &mut dyn FnMut(&str) -> Option<String>,
) -> Vec<Option<String>> {
    let Some(source) = app.wire_source() else {
        return vec![None; slots.len()];
    };
    let palette = Palette::of(app.look.theme);
    svgs.follow(app.look.theme);
    let now = std::time::Instant::now();
    app.wires.begin_frame();
    let mut feed = ModelFeed {
        cache: &mut app.wires,
        source: source.as_ref(),
    };
    slots
        .iter()
        .map(|slot| slot_blob(svgs, &mut feed, &palette, slot, now, upload))
        .collect()
}

/// The wireframe of `models` from the shared cache, building it within the
/// frame's allowance.
fn wire_of(
    feed: &mut ModelFeed<'_>,
    models: &[i32],
    now: std::time::Instant,
) -> Option<std::sync::Arc<crate::vector::model::Wireframe>> {
    feed.cache.get(models, now, |ids| feed.source.build(ids))
}

/// One slot's thumbnail, sent when it is new.
fn slot_blob(
    svgs: &mut ItemSvgs,
    feed: &mut ModelFeed<'_>,
    palette: &Palette,
    slot: &Slot,
    now: std::time::Instant,
    upload: &mut dyn FnMut(&str) -> Option<String>,
) -> Option<String> {
    let model = feed
        .source
        .obj(usize::try_from(slot.obj).ok()?, slot.count)?;
    let models = [model];
    let thumb = svgs.thumb(&models, palette, || wire_of(feed, &models, now))?;
    if thumb.blob.is_none() {
        thumb.blob = upload(&thumb.svg);
    }
    thumb.blob.clone()
}

#[cfg(test)]
#[path = "svg_inventory_tests.rs"]
mod tests;

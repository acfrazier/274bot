// Port of `~/experiments/Server/webclient/src/config/LocType.ts` (decode and
// init plus the `getModel`/`buildModel` loc-model pipeline that
// `REBUILD_NORMAL` loc placement consumes). The TS statics `mc1`/`mc2` are
// process-wide `Mutex<LruCache>`es so the port stays `Send`.
mod decode;
mod model;
mod render;

use crate::config::Cache;

#[cfg(feature = "render-test-hooks")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTestLocCacheLayout {
    pub raw_cache: super::RenderTestCacheLayout,
    pub transformed_cache: super::RenderTestCacheLayout,
    pub arc_header_bytes: usize,
    pub model_value_bytes: usize,
}

#[cfg(feature = "render-test-hooks")]
pub fn render_test_cache_layout() -> Option<RenderTestLocCacheLayout> {
    Some(RenderTestLocCacheLayout {
        raw_cache: super::render_test_cache_layout::<model::CachedLoc>(500)?,
        transformed_cache: super::render_test_cache_layout::<model::CachedLoc>(30)?,
        arc_header_bytes: 2 * std::mem::size_of::<usize>(),
        model_value_bytes: std::mem::size_of::<crate::dash3d::Model>(),
    })
}

const CENTREPIECE_STRAIGHT: i32 = 10;

/// A location morph selector shared by the legacy and revision-377 loaders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocMorph {
    pub varbit: i32,
    pub varp: i32,
    pub targets: Vec<i32>,
}

/// The ground heights at a loc tile's four corners (TS `heightSW`,
/// `heightSE`, `heightNE`, `heightNW`): the terrain a `hillskew` loc model
/// is skewed onto.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CornerHeights {
    pub sw: i32,
    pub se: i32,
    pub ne: i32,
    pub nw: i32,
}

impl Cache {
    /// Resolve the current location form selected by its varbit or varp.
    pub fn resolve_loc(&self, id: usize, varps: &[i32]) -> Option<&LocType> {
        let loc = self.locs.get(id)?;
        let Ok(index) = self
            .loc_morphs
            .binary_search_by_key(&id, |(loc_id, _)| *loc_id)
        else {
            return Some(loc);
        };
        let morph = &self.loc_morphs[index].1;
        let selector = if morph.varbit != -1 {
            let bit = self.varbits.get(usize::try_from(morph.varbit).ok()?)?;
            if bit.startbit < 0 || bit.endbit < bit.startbit || bit.endbit > 31 {
                return None;
            }
            let value = *varps.get(usize::try_from(bit.basevar).ok()?)?;
            let mask = (u32::MAX >> (31 - (bit.endbit - bit.startbit))) as i32;
            (value >> bit.startbit) & mask
        } else {
            *varps.get(usize::try_from(morph.varp).ok()?)?
        };
        let target = *morph.targets.get(usize::try_from(selector).ok()?)?;
        self.locs.get(usize::try_from(target).ok()?)
    }

    /// Opcode 77 makes even an unanimated root a dynamic model source.
    pub fn loc_has_morph(&self, id: usize) -> bool {
        self.loc_morphs
            .binary_search_by_key(&id, |(loc_id, _)| *loc_id)
            .is_ok()
    }
}

pub struct LocType {
    pub id: i32,
    pub model: Option<Vec<i32>>,
    pub shape: Option<Vec<i32>>,
    pub name: String,
    pub desc: String,
    pub recol_s: Option<Vec<u16>>,
    pub recol_d: Option<Vec<u16>>,
    pub width: i32,
    pub length: i32,
    pub blockwalk: bool,
    pub blockrange: bool,
    pub active: bool,
    pub hillskew: bool,
    pub sharelight: bool,
    pub occlude: bool,
    pub anim: i32,
    pub wallwidth: i32,
    pub ambient: i32,
    pub contrast: i32,
    pub op: Vec<Option<String>>,
    pub mapfunction: i32,
    pub mapscene: i32,
    pub mirror: bool,
    pub shadow: bool,
    pub resizex: i32,
    pub resizey: i32,
    pub resizez: i32,
    pub offsetx: i32,
    pub offsety: i32,
    pub offsetz: i32,
    pub forceapproach: i32,
    pub forcedecor: bool,
    pub breakroutefinding: bool,
    pub raiseobject: i32,
}

impl Default for LocType {
    fn default() -> Self {
        LocType {
            id: -1,
            model: None,
            shape: None,
            name: String::new(),
            desc: String::new(),
            recol_s: None,
            recol_d: None,
            width: 1,
            length: 1,
            blockwalk: true,
            blockrange: true,
            active: false,
            hillskew: false,
            sharelight: false,
            occlude: false,
            anim: -1,
            wallwidth: 16,
            ambient: 0,
            contrast: 0,
            op: Vec::new(),
            mapfunction: -1,
            mapscene: -1,
            mirror: false,
            shadow: true,
            resizex: 128,
            resizey: 128,
            resizez: 128,
            offsetx: 0,
            offsety: 0,
            offsetz: 0,
            forceapproach: 0,
            forcedecor: false,
            breakroutefinding: false,
            raiseobject: -1,
        }
    }
}

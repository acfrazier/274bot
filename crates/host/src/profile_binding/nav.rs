//! Navigation pack loading: the pack's collision world, the canlight and
//! paint-only reach sidecars, and their availability.

use super::*;
use api::query::SparseBitset;
use nav_planner::pack::{
    read_canlight_sidecar, read_reach_sidecar, PackError, ReachSidecarHeader, SectionEntry,
    SectionId,
};
use std::io::{BufReader, Read, Seek, Take};

fn open_nav_file(path: &Path) -> std::io::Result<(std::fs::File, usize)> {
    let file = std::fs::File::open(path)?;
    let length = usize::try_from(file.metadata()?.len())
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    Ok((file, length))
}

pub(super) struct LoadedNav {
    pub(super) availability: NavAvailability,
    pub(super) world: Option<Arc<NavWorld>>,
    pub(super) reach: Option<Arc<DeferredReach>>,
    pub(super) canlight: Option<Arc<SparseBitset>>,
    pub(super) counters: NavLoadCounters,
}

pub(super) fn load_nav(
    pack_path: &Path,
    observer: &ProfileProgressObserver,
) -> Result<LoadedNav, String> {
    if !pack_path.exists() {
        return Ok(LoadedNav {
            availability: NavAvailability::Unavailable(format!(
                "navigation unavailable: {} has not been prepared",
                pack_path.display()
            )),
            world: None,
            reach: None,
            canlight: None,
            counters: NavLoadCounters::default(),
        });
    }
    let (mut file, length) = open_nav_file(pack_path)
        .map_err(|error| format!("navigation {}: {error}", pack_path.display()))?;
    bind_nav_reader(&mut file, length, pack_path, observer)
}

/// Paint-only data, decoded once when a panel or TUI consumer requests it.
/// Routing never requests it.
#[derive(Debug)]
pub struct DeferredReach {
    path: PathBuf,
    section: Option<SectionEntry>,
    geometry: ReachSidecarHeader,
    bits: std::sync::OnceLock<Result<Arc<[u64]>, String>>,
    reads: std::sync::atomic::AtomicU32,
}

impl DeferredReach {
    fn prepare(pack_path: &Path, world: &NavWorld, geometry: ReachSidecarHeader) -> Option<Self> {
        let section = world.pack_section(SectionId::REAC).copied();
        let path = if section.is_some() {
            pack_path.to_owned()
        } else {
            let path = pack_path.with_extension("navreach");
            if !path.is_file() {
                return None;
            }
            path
        };
        Some(Self {
            path,
            section,
            geometry,
            bits: std::sync::OnceLock::new(),
            reads: std::sync::atomic::AtomicU32::new(0),
        })
    }

    fn load(&self) -> Result<Arc<[u64]>, String> {
        let (mut file, length) = open_nav_file(&self.path)
            .map_err(|error| format!("navigation {}: {error}", self.path.display()))?;
        let body = match self.section {
            Some(entry) => entry
                .reader(&mut file)
                .map_err(|error| format!("navigation {}: {error}", self.path.display()))?,
            None => (&mut file).take(length as u64),
        };
        self.reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let side = read_sidecar(body, &self.path, read_reach_sidecar)?;
        check_geometry(&side.header(), &self.geometry, &self.path)?;
        Ok(side.bits)
    }

    /// Decode once on paint demand, caching success or failure.
    pub fn get(&self) -> Option<Arc<[u64]>> {
        self.bits
            .get_or_init(|| self.load_logged())
            .as_ref()
            .ok()
            .cloned()
    }

    /// [`Self::load`], printing a failure once for the cached result.
    fn load_logged(&self) -> Result<Arc<[u64]>, String> {
        self.load().inspect_err(|error| {
            api::host_log!(
                stderr;
                api::hostlog::Category::Lifecycle,
                api::hostlog::Level::Error,
                "{error}"
            );
        })
    }

    pub(in crate::profile) fn load_count(&self) -> u32 {
        self.reads.load(std::sync::atomic::Ordering::Relaxed)
    }
}

fn read_sidecar<R: Read, T>(
    body: Take<R>,
    path: &Path,
    decode: impl FnOnce(&mut BufReader<Take<R>>, usize) -> Result<T, PackError>,
) -> Result<T, String> {
    let length =
        usize::try_from(body.limit()).map_err(|e| format!("navigation {}: {e}", path.display()))?;
    decode(&mut BufReader::with_capacity(64 * 1024, body), length)
        .map_err(|e| format!("navigation {}: {e}", path.display()))
}

fn check_geometry(
    found: &ReachSidecarHeader,
    geometry: &ReachSidecarHeader,
    path: &Path,
) -> Result<(), String> {
    if found != geometry {
        return Err(format!(
            "navigation {} geometry does not match pack",
            path.display()
        ));
    }
    Ok(())
}

fn read_canlight<R: Read>(
    body: Take<R>,
    geometry: &ReachSidecarHeader,
    path: &Path,
) -> Result<Arc<SparseBitset>, String> {
    let side = read_sidecar(body, path, read_canlight_sidecar)?;
    check_geometry(&side.header, geometry, path)?;
    Ok(Arc::new(side.bits))
}

fn bind_nav_reader(
    reader: &mut (impl Read + Seek),
    length: usize,
    pack_path: &Path,
    observer: &ProfileProgressObserver,
) -> Result<LoadedNav, String> {
    observer.report(ProfileProgress::steps(
        ProfileProgressStage::PreparingNavigation,
        0,
        1,
    ));
    let world = NavWorld::from_reader(reader, length)
        .map_err(|e| format!("navigation {}: {e}", pack_path.display()))?;
    let c = &world.collision;
    let geometry = ReachSidecarHeader {
        origin: c.origin,
        width: c.width,
        height: c.height,
        word_count: c.cells().div_ceil(64),
    };
    let canlight = if let Some(entry) = world.pack_section(SectionId::LITE) {
        let body = entry
            .reader(reader)
            .map_err(|error| format!("navigation {}: {error}", pack_path.display()))?;
        Some(read_canlight(body, &geometry, pack_path)?)
    } else {
        let path = pack_path.with_extension("navcanlight");
        if path.is_file() {
            let (file, length) = open_nav_file(&path)
                .map_err(|error| format!("navigation {}: {error}", path.display()))?;
            Some(read_canlight(file.take(length as u64), &geometry, &path)?)
        } else {
            None
        }
    };
    let reach = DeferredReach::prepare(pack_path, &world, geometry).map(Arc::new);
    observer.report(ProfileProgress::steps(
        ProfileProgressStage::PreparingNavigation,
        1,
        1,
    ));
    Ok(LoadedNav {
        availability: NavAvailability::Bound,
        world: Some(Arc::new(world)),
        reach,
        counters: NavLoadCounters {
            pack_reads: 1,
            pack_decodes: 1,
            reach_reads: 0,
            canlight_reads: u32::from(canlight.is_some()),
        },
        canlight,
    })
}

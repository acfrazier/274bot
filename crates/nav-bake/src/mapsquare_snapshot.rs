//! One immutable, deterministically ordered snapshot of the mapsquare files
//! used by the bake phases.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use nav_planner::pack::PackError;

use crate::pack::{
    mapsquare_coords, parse_loc_fields, parse_map_line, parse_npc_row, section, LocOnSquare,
};

pub(crate) type MapRow = (i32, usize, usize, u32);
pub(crate) type NpcRow = (u8, i32, i32, i32);

/// A mapsquare's source and the rows shared by collision, services and
/// transport. `text` retains raw lines for the permissive transport parsers.
pub(crate) struct ParsedMapSquare {
    pub(crate) path: PathBuf,
    pub(crate) x: i32,
    pub(crate) z: i32,
    pub(crate) text: String,
    pub(crate) map_rows: Vec<MapRow>,
    pub(crate) locs: Vec<LocOnSquare>,
    pub(crate) npc_rows: Vec<NpcRow>,
    pub(crate) loc_lines: Vec<String>,
    pub(crate) npc_lines: Vec<String>,
    pub(crate) link_below: HashSet<(usize, usize)>,
    pub(crate) service_link_below: [u64; 64],
    pub(crate) saw_map: bool,
}

impl ParsedMapSquare {
    pub(crate) fn load(maps_dir: &Path) -> Result<Vec<Self>, PackError> {
        let files = Self::files(maps_dir, true)?;
        files
            .into_iter()
            .map(|(x, z, path)| Self::from_path(path, x, z))
            .collect()
    }

    /// Lenient snapshot used by transport and service readers that historically
    /// skipped unreadable files and unrecognizable names.
    pub(crate) fn load_lenient(maps_dir: &Path) -> Vec<Self> {
        let Ok(files) = Self::files(maps_dir, false) else {
            return Vec::new();
        };
        files
            .into_iter()
            .filter_map(|(x, z, path)| Self::from_path(path, x, z).ok())
            .collect()
    }

    fn files(maps_dir: &Path, strict: bool) -> Result<Vec<(i32, i32, PathBuf)>, PackError> {
        let mut files = Vec::new();
        for entry in std::fs::read_dir(maps_dir).map_err(PackError::Io)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) if strict => return Err(PackError::Io(error)),
                Err(_) => continue,
            };
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) != Some("jm2") {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let coords = mapsquare_coords(name);
            if coords.is_none() && strict {
                return Err(PackError::BadLength(format!(
                    "{}: not an m<x>_<z> mapsquare",
                    path.display()
                )));
            }
            if let Some((x, z)) = coords {
                files.push((x, z, path));
            }
        }
        files.sort_by(|a, b| a.2.cmp(&b.2));
        Ok(files)
    }

    /// Services historically fail on an unreadable map, unlike transport's
    /// best-effort position readers.
    pub(crate) fn load_services(maps_dir: &Path) -> Result<Vec<Self>, String> {
        let entries = std::fs::read_dir(maps_dir)
            .map_err(|error| format!("maps {}: {error}", maps_dir.display()))?;
        let mut squares = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some((x, z)) = mapsquare_coords(name) else {
                continue;
            };
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("map {}: {error}", path.display()))?;
            squares.push(Self::from_text(path, x, z, text));
        }
        squares.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(squares)
    }

    pub(crate) fn from_path(path: PathBuf, x: i32, z: i32) -> Result<Self, PackError> {
        let text = std::fs::read_to_string(&path).map_err(PackError::Io)?;
        Ok(Self::from_text(path, x, z, text))
    }

    fn from_text(path: PathBuf, x: i32, z: i32, text: String) -> Self {
        let mut square = Self {
            path,
            x,
            z,
            text: String::new(),
            map_rows: Vec::new(),
            locs: Vec::new(),
            npc_rows: Vec::new(),
            loc_lines: Vec::new(),
            npc_lines: Vec::new(),
            link_below: HashSet::new(),
            service_link_below: [0; 64],
            saw_map: false,
        };
        square.parse_rows(&text);
        square.text = text;
        square
    }

    fn parse_rows(&mut self, text: &str) {
        let mut in_map = false;
        let mut in_loc = false;
        let mut in_npc = false;
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = section(line) {
                self.saw_map |= name == "MAP";
                in_map = name == "MAP";
                in_loc = name == "LOC";
                in_npc = name == "NPC";
                continue;
            }
            if in_map {
                self.push_map_row(line);
            } else if in_loc {
                self.push_loc_row(line);
            } else if in_npc {
                self.push_npc_row(line);
            }
        }
    }

    fn push_map_row(&mut self, line: &str) {
        let Some(row) = parse_map_line(line) else {
            return;
        };
        if row.0 == 1 && row.3 & 2 != 0 {
            self.link_below.insert((row.1, row.2));
            if line.as_bytes().first() == Some(&b'1') {
                self.service_link_below[row.2] |= 1u64 << row.1;
            }
        }
        self.map_rows.push(row);
    }

    fn push_loc_row(&mut self, line: &str) {
        self.loc_lines.push(line.to_owned());
        if let Some(loc) = parse_loc_fields(line) {
            self.locs.push(loc);
        }
    }

    fn push_npc_row(&mut self, line: &str) {
        self.npc_lines.push(line.to_owned());
        if let Some(row) = parse_npc_row(line) {
            self.npc_rows.push(row);
        }
    }
}

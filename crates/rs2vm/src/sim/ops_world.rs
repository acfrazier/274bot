//! Coord, loc, npc, and object commands for `rs2vm::sim`.

use crate::program::ConfigValue;
use crate::{Coord, LocTypeId};

use super::exec::Runner;
use super::trace::SimStop;

impl Runner<'_> {
    pub(super) fn exec_world_loc_npc(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_world(name)? {
            return Ok(true);
        }
        if self.exec_loc(name)? {
            return Ok(true);
        }
        self.exec_npc(name)
    }

    fn exec_world(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_world_coord(name)? {
            return Ok(true);
        }
        if self.exec_world_map(name)? {
            return Ok(true);
        }
        Ok(false)
    }

    fn exec_world_coord(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "coord" => self.push_int(self.state.player_pos.0),
            "coordx" => self.cmd_coord_axis(0)?,
            "coordy" => self.cmd_coord_axis(1)?,
            "coordz" => self.cmd_coord_axis(2)?,
            "movecoord" => self.cmd_movecoord()?,
            "distance" => self.cmd_distance()?,
            "inzone" => self.cmd_inzone()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_coord_axis(&mut self, axis: usize) -> Result<(), SimStop> {
        let c = Coord(self.pop_int()?);
        let v = match axis {
            0 => c.x(),
            1 => c.level(),
            _ => c.z(),
        };
        self.push_int(v);
        Ok(())
    }

    fn cmd_movecoord(&mut self) -> Result<(), SimStop> {
        let [c, dx, dl, dz] = self.pop_ints::<4>()?;
        self.push_int(Coord(c).offset(dx, dl, dz).0);
        Ok(())
    }

    fn cmd_distance(&mut self) -> Result<(), SimStop> {
        let [a, b] = self.pop_ints::<2>()?;
        let (ca, cb) = (Coord(a), Coord(b));
        let d = (ca.x() - cb.x()).abs().max((ca.z() - cb.z()).abs());
        self.push_int(d);
        Ok(())
    }

    fn cmd_inzone(&mut self) -> Result<(), SimStop> {
        let [from, to, pos] = self.pop_ints::<3>()?;
        let (a, b, p) = (Coord(from), Coord(to), Coord(pos));
        let inside = p.level() >= a.level()
            && p.level() <= b.level()
            && p.x() >= a.x()
            && p.x() <= b.x()
            && p.z() >= a.z()
            && p.z() <= b.z();
        self.push_int(i32::from(inside));
        Ok(())
    }

    fn exec_world_map(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "map_findsquare" => {
                let [c, _min_r, _max_r, _line] = self.pop_ints::<4>()?;
                self.push_int(c);
            }
            "map_blocked" => {
                let c = Coord(self.pop_int()?);
                self.push_int(i32::from(self.world.map_blocked(c)));
            }
            "lineofwalk" => {
                let [_a, _b] = self.pop_ints::<2>()?;
                self.push_int(1);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_loc(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "loc_coord" => {
                self.push_int(self.active_loc.map_or(self.state.player_pos.0, |l| l.1 .0))
            }
            "loc_type" => self.push_int(self.active_loc.map_or(-1, |l| l.0)),
            "loc_shape" => self.push_int(self.active_loc.map_or(10, |l| i32::from(l.2))),
            "loc_angle" => self.push_int(self.active_loc.map_or(0, |l| i32::from(l.3))),
            "loc_category" => {
                let id = self.active_loc.map_or(-1, |l| l.0);
                let cat = self
                    .program
                    .packs
                    .locs
                    .get(&LocTypeId(id))
                    .and_then(|c| c.category)
                    .unwrap_or(-1);
                self.push_int(cat);
            }
            "loc_name" => {
                let id = self.active_loc.map_or(-1, |l| l.0);
                self.strings
                    .push(self.world.loc_name(id).unwrap_or("").to_owned());
            }
            "loc_param" => self.cmd_loc_param()?,
            "lc_param" => {
                let [id, param] = self.pop_ints::<2>()?;
                self.push_loc_param(id, param);
            }
            "loc_find" => self.cmd_loc_find()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_loc_param(&mut self) -> Result<(), SimStop> {
        let param = self.pop_int()?;
        let id = self.active_loc.map_or(-1, |l| l.0);
        self.push_loc_param(id, param);
        Ok(())
    }

    fn cmd_loc_find(&mut self) -> Result<(), SimStop> {
        let [coord, loc_id] = self.pop_ints::<2>()?;
        let found = self.world.loc_exists(Coord(coord), loc_id);
        if found {
            self.active_loc = Some((loc_id, Coord(coord), 10, 0));
        }
        self.push_int(i32::from(found));
        Ok(())
    }

    fn exec_npc(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_npc_lookup(name)? {
            return Ok(true);
        }
        self.exec_npc_actions(name)
    }

    fn exec_npc_lookup(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "npc_coord" => {
                self.push_int(self.active_npc.map_or(self.state.player_pos.0, |n| n.1 .0))
            }
            "npc_type" => self.push_int(self.active_npc.map_or(-1, |n| n.0)),
            "npc_category" => {
                let id = self.active_npc.map_or(-1, |n| n.0);
                let cat = self
                    .program
                    .packs
                    .npcs
                    .get(&id)
                    .and_then(|c| c.category)
                    .unwrap_or(-1);
                self.push_int(cat);
            }
            "npc_name" => {
                let id = self.active_npc.map_or(-1, |n| n.0);
                self.strings
                    .push(self.world.npc_name(id).unwrap_or("").to_owned());
            }
            "nc_name" => {
                let id = self.pop_int()?;
                self.strings
                    .push(self.world.npc_name(id).unwrap_or("").to_owned());
            }
            "npc_param" => self.cmd_npc_param()?,
            "nc_param" => {
                let [id, param] = self.pop_ints::<2>()?;
                self.push_npc_param(id, param);
            }
            "npc_find" => self.cmd_npc_find()?,
            "npc_findexact" => self.cmd_npc_findexact()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_npc_actions(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "npc_changetype" | "npc_changetype_keepall" => self.cmd_npc_changetype()?,
            "npc_tele" => self.cmd_npc_tele()?,
            "npc_range" => self.cmd_npc_range()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_npc_param(&mut self) -> Result<(), SimStop> {
        let param = self.pop_int()?;
        let id = self.active_npc.map_or(-1, |n| n.0);
        self.push_npc_param(id, param);
        Ok(())
    }

    fn cmd_npc_find(&mut self) -> Result<(), SimStop> {
        let [coord, npc_id, dist, _vis] = self.pop_ints::<4>()?;
        self.set_npc_found(coord, npc_id, dist);
        Ok(())
    }

    fn cmd_npc_findexact(&mut self) -> Result<(), SimStop> {
        let [coord, npc_id] = self.pop_ints::<2>()?;
        self.set_npc_found(coord, npc_id, 0);
        Ok(())
    }

    fn set_npc_found(&mut self, coord: i32, npc_id: i32, dist: i32) {
        if let Some(pos) = self.world.npc_find(Coord(coord), npc_id, dist) {
            self.active_npc = Some((npc_id, pos));
            self.push_int(1);
        } else {
            self.push_int(0);
        }
    }

    fn cmd_npc_changetype(&mut self) -> Result<(), SimStop> {
        let [new_id, _dur] = self.pop_ints::<2>()?;
        let old_id = self.active_npc.map_or(-1, |n| n.0);
        self.trace.npc_morphs.push((old_id, new_id));
        if let Some(n) = &mut self.active_npc {
            n.0 = new_id;
        }
        Ok(())
    }

    fn cmd_npc_tele(&mut self) -> Result<(), SimStop> {
        let c = Coord(self.pop_int()?);
        if let Some(n) = &mut self.active_npc {
            n.1 = c;
        }
        Ok(())
    }

    fn cmd_npc_range(&mut self) -> Result<(), SimStop> {
        let target = Coord(self.pop_int()?);
        let nc = self.active_npc.map_or(self.state.player_pos, |n| n.1);
        let d = (nc.x() - target.x()).abs().max((nc.z() - target.z()).abs());
        self.push_int(d);
        Ok(())
    }

    fn push_loc_param(&mut self, id: i32, param: i32) {
        let found = self
            .program
            .packs
            .locs
            .get(&LocTypeId(id))
            .and_then(|c| c.params.get(&param));
        self.push_param_value(param, found);
    }

    fn push_npc_param(&mut self, id: i32, param: i32) {
        let found = self
            .program
            .packs
            .npcs
            .get(&id)
            .and_then(|c| c.params.get(&param));
        self.push_param_value(param, found);
    }

    pub(super) fn push_param_value(&mut self, param: i32, found: Option<&ConfigValue>) {
        let is_str = self
            .program
            .packs
            .params
            .get(&param)
            .is_some_and(|p| p.string);
        if is_str {
            let s = match found {
                Some(ConfigValue::Text(t)) => t.to_string(),
                _ => self
                    .program
                    .packs
                    .params
                    .get(&param)
                    .map(|p| p.string_default.to_string())
                    .unwrap_or_else(|| "null".to_owned()),
            };
            self.strings.push(s);
        } else {
            let v = match found {
                Some(ConfigValue::Int(v)) => *v,
                _ => self
                    .program
                    .packs
                    .params
                    .get(&param)
                    .map_or(-1, |p| p.int_default),
            };
            self.push_int(v);
        }
    }
}

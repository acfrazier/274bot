//! Concrete inventory (`inv_*`) and object config (`oc_*`) commands for `rs2vm::sim`.

use crate::program::ConfigValue;

use super::exec::Runner;
use super::trace::{InvDelta, Origin, SimStop};

impl Runner<'_> {
    pub(super) fn exec_inv_or_obj(&mut self, name: &str) -> Result<bool, SimStop> {
        if name.starts_with("inv_") {
            return self.exec_inv(name);
        }
        if name.starts_with("oc_") {
            return self.exec_oc(name);
        }
        Ok(false)
    }

    fn exec_inv(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_inv_totals(name)? {
            return Ok(true);
        }
        if self.exec_inv_slots(name)? {
            return Ok(true);
        }
        if self.exec_inv_add_del(name)? {
            return Ok(true);
        }
        if self.exec_inv_move(name)? {
            return Ok(true);
        }
        self.exec_inv_drop(name)
    }

    fn exec_inv_totals(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "inv_total" => self.cmd_inv_total()?,
            "inv_totalcat" => self.cmd_inv_totalcat()?,
            "inv_freespace" => self.cmd_inv_freespace()?,
            "inv_size" => self.cmd_inv_size()?,
            "inv_debugname" => self.cmd_inv_debugname()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_inv_slots(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "inv_getobj" => self.cmd_inv_getobj()?,
            "inv_getnum" => self.cmd_inv_getnum()?,
            "inv_itemspace" => self.cmd_inv_itemspace(false)?,
            "inv_itemspace2" => self.cmd_inv_itemspace(true)?,
            "inv_totalparam" => self.cmd_inv_totalparam(false)?,
            "inv_totalparam_stack" => self.cmd_inv_totalparam(true)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_inv_add_del(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "inv_add" => self.cmd_inv_add()?,
            "inv_del" => self.cmd_inv_del()?,
            "inv_setslot" => self.cmd_inv_setslot()?,
            "inv_delslot" => self.cmd_inv_delslot()?,
            "inv_clear" => self.cmd_inv_clear()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_inv_move(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "inv_moveitem" | "inv_moveitem_cert" | "inv_moveitem_uncert" => {
                self.cmd_inv_moveitem()?;
            }
            "inv_movefromslot" => self.cmd_inv_movefromslot()?,
            "inv_movetoslot" => self.cmd_inv_movetoslot()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_inv_drop(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "inv_dropitem" => self.cmd_inv_dropitem(false)?,
            "inv_dropitem_delayed" => self.cmd_inv_dropitem(true)?,
            "inv_dropslot" => self.cmd_inv_dropslot()?,
            "inv_dropall" => self.cmd_inv_dropall()?,
            "inv_changeslot" => self.cmd_inv_changeslot()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_inv_debugname(&mut self) -> Result<(), SimStop> {
        let inv = self.pop_int()?;
        let s = self
            .program
            .packs
            .invs
            .get(&inv)
            .map(|b| b.to_string())
            .unwrap_or_default();
        self.strings.push(s);
        Ok(())
    }

    fn cmd_inv_total(&mut self) -> Result<(), SimStop> {
        let [inv, obj] = self.pop_ints::<2>()?;
        let count = self.state.inv(inv).map_or(0, |i| i.total(obj));
        self.push_origin(count, Origin::InvTotal { inv, obj });
        Ok(())
    }

    fn cmd_inv_totalcat(&mut self) -> Result<(), SimStop> {
        let [inv, category] = self.pop_ints::<2>()?;
        let count = self
            .state
            .inv(inv)
            .map_or(0, |i| i.total_cat(&self.program.packs, category));
        self.push_origin(count, Origin::InvCat { inv, category });
        Ok(())
    }

    fn cmd_inv_freespace(&mut self) -> Result<(), SimStop> {
        let inv = self.pop_int()?;
        let free = self.state.inv(inv).map_or(0, |i| i.free_space());
        self.push_origin(free, Origin::InvFree { inv });
        Ok(())
    }

    fn cmd_inv_size(&mut self) -> Result<(), SimStop> {
        let inv = self.pop_int()?;
        let sz = self.state.inv(inv).map_or(28, |i| i.slots.len() as i32);
        self.push_int(sz);
        Ok(())
    }

    fn cmd_inv_getobj(&mut self) -> Result<(), SimStop> {
        let [inv, slot] = self.pop_ints::<2>()?;
        let obj = self
            .state
            .inv(inv)
            .and_then(|i| i.slots.get(slot as usize))
            .and_then(slot_obj)
            .unwrap_or(-1);
        self.push_int(obj);
        Ok(())
    }

    fn cmd_inv_getnum(&mut self) -> Result<(), SimStop> {
        let [inv, slot] = self.pop_ints::<2>()?;
        let num = self
            .state
            .inv(inv)
            .and_then(|i| i.slots.get(slot as usize))
            .and_then(slot_count)
            .unwrap_or(0);
        self.push_int(num);
        Ok(())
    }

    fn cmd_inv_add(&mut self) -> Result<(), SimStop> {
        let [inv, obj, count] = self.pop_ints::<3>()?;
        let stackable = self.world.obj_stackable(obj);
        let added = self.state.inv_mut(inv).add(obj, count, stackable);
        let overflow = (count - added).max(0);
        self.state.track_peak_inv();
        self.trace.inv_deltas.push(InvDelta {
            site: self.at,
            inv,
            obj,
            delta: added,
            overflow,
        });
        Ok(())
    }

    fn cmd_inv_del(&mut self) -> Result<(), SimStop> {
        let [inv, obj, count] = self.pop_ints::<3>()?;
        let removed = self.state.inv_mut(inv).del(obj, count);
        self.trace.inv_deltas.push(InvDelta {
            site: self.at,
            inv,
            obj,
            delta: -removed,
            overflow: 0,
        });
        Ok(())
    }

    fn cmd_inv_setslot(&mut self) -> Result<(), SimStop> {
        let [inv, slot, obj, count] = self.pop_ints::<4>()?;
        let container = self.state.inv_mut(inv);
        if let Some(cell) = container.slots.get_mut(slot as usize) {
            let prev = *cell;
            *cell = (obj >= 0 && count > 0).then_some((obj, count));
            if let Some((old_id, old_c)) = prev {
                self.trace.inv_deltas.push(InvDelta {
                    site: self.at,
                    inv,
                    obj: old_id,
                    delta: -old_c,
                    overflow: 0,
                });
            }
            if obj >= 0 && count > 0 {
                self.trace.inv_deltas.push(InvDelta {
                    site: self.at,
                    inv,
                    obj,
                    delta: count,
                    overflow: 0,
                });
            }
        }
        self.state.track_peak_inv();
        Ok(())
    }

    fn cmd_inv_delslot(&mut self) -> Result<(), SimStop> {
        let [inv, slot] = self.pop_ints::<2>()?;
        let prev = self
            .state
            .inv_mut(inv)
            .slots
            .get_mut(slot as usize)
            .and_then(Option::take);
        if let Some((obj, count)) = prev {
            self.trace.inv_deltas.push(InvDelta {
                site: self.at,
                inv,
                obj,
                delta: -count,
                overflow: 0,
            });
        }
        Ok(())
    }

    fn cmd_inv_itemspace(&mut self, return_overflow: bool) -> Result<(), SimStop> {
        let [inv, obj, count, size] = self.pop_ints::<4>()?;
        let stackable = self.world.obj_stackable(obj);
        let overflow = self.state.inv(inv).map_or(count, |i| {
            i.item_space_overflow(obj, count, size, stackable)
        });
        let val = if return_overflow {
            overflow
        } else {
            i32::from(overflow == 0)
        };
        self.push_int(val);
        Ok(())
    }

    fn cmd_inv_clear(&mut self) -> Result<(), SimStop> {
        let inv = self.pop_int()?;
        self.state.inv_mut(inv).slots.fill(None);
        Ok(())
    }

    fn cmd_inv_moveitem(&mut self) -> Result<(), SimStop> {
        let [from_inv, to_inv, obj, count] = self.pop_ints::<4>()?;
        let removed = self.state.inv_mut(from_inv).del(obj, count);
        let stackable = self.world.obj_stackable(obj);
        let added = self.state.inv_mut(to_inv).add(obj, removed, stackable);
        self.state.track_peak_inv();
        self.trace.inv_deltas.push(InvDelta {
            site: self.at,
            inv: from_inv,
            obj,
            delta: -removed,
            overflow: 0,
        });
        self.trace.inv_deltas.push(InvDelta {
            site: self.at,
            inv: to_inv,
            obj,
            delta: added,
            overflow: (removed - added).max(0),
        });
        Ok(())
    }

    fn cmd_inv_movefromslot(&mut self) -> Result<(), SimStop> {
        let [from_inv, to_inv, slot] = self.pop_ints::<3>()?;
        let taken = self
            .state
            .inv_mut(from_inv)
            .slots
            .get_mut(slot as usize)
            .and_then(Option::take);
        if let Some((obj, count)) = taken {
            let stackable = self.world.obj_stackable(obj);
            self.state.inv_mut(to_inv).add(obj, count, stackable);
            self.state.track_peak_inv();
        }
        Ok(())
    }

    fn cmd_inv_movetoslot(&mut self) -> Result<(), SimStop> {
        let [from_inv, to_inv, from_slot, to_slot] = self.pop_ints::<4>()?;
        let taken = self
            .state
            .inv_mut(from_inv)
            .slots
            .get_mut(from_slot as usize)
            .and_then(Option::take);
        if let Some(cell) = self.state.inv_mut(to_inv).slots.get_mut(to_slot as usize) {
            *cell = taken;
        }
        self.state.track_peak_inv();
        Ok(())
    }

    fn cmd_inv_dropitem(&mut self, delayed: bool) -> Result<(), SimStop> {
        let (inv, obj, count) = if delayed {
            let [inv, _coord, obj, count, _dur, _delay] = self.pop_ints::<6>()?;
            (inv, obj, count)
        } else {
            let [inv, _coord, obj, count, _dur] = self.pop_ints::<5>()?;
            (inv, obj, count)
        };
        let removed = self.state.inv_mut(inv).del(obj, count);
        self.trace.inv_deltas.push(InvDelta {
            site: self.at,
            inv,
            obj,
            delta: -removed,
            overflow: 0,
        });
        Ok(())
    }

    fn cmd_inv_dropslot(&mut self) -> Result<(), SimStop> {
        let [inv, _coord, slot, _dur] = self.pop_ints::<4>()?;
        let prev = self
            .state
            .inv_mut(inv)
            .slots
            .get_mut(slot as usize)
            .and_then(Option::take);
        if let Some((obj, count)) = prev {
            self.trace.inv_deltas.push(InvDelta {
                site: self.at,
                inv,
                obj,
                delta: -count,
                overflow: 0,
            });
        }
        Ok(())
    }

    fn cmd_inv_dropall(&mut self) -> Result<(), SimStop> {
        let [inv, _coord, _dur] = self.pop_ints::<3>()?;
        self.state.inv_mut(inv).slots.fill(None);
        Ok(())
    }

    fn cmd_inv_changeslot(&mut self) -> Result<(), SimStop> {
        let [inv, find, replace, replace_count] = self.pop_ints::<4>()?;
        let container = self.state.inv_mut(inv);
        if let Some(slot) = container.find_slot(find) {
            container.slots[slot] = Some((replace, replace_count));
        }
        Ok(())
    }

    fn cmd_inv_totalparam(&mut self, multiply_stack: bool) -> Result<(), SimStop> {
        let [inv, param] = self.pop_ints::<2>()?;
        let mut total = 0i32;
        if let Some(container) = self.state.inv(inv) {
            for (obj, count) in container.slots.iter().flatten() {
                let p = self.obj_int_param(*obj, param);
                let add = if multiply_stack {
                    p.saturating_mul(*count)
                } else {
                    p
                };
                total = total.saturating_add(add);
            }
        }
        self.push_int(total);
        Ok(())
    }

    pub(super) fn obj_int_param(&self, obj: i32, param: i32) -> i32 {
        match self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .and_then(|m| m.params.get(&param))
        {
            Some(ConfigValue::Int(v)) => *v,
            _ => self
                .program
                .packs
                .params
                .get(&param)
                .map_or(-1, |p| p.int_default),
        }
    }
}

fn slot_obj(slot: &Option<(i32, i32)>) -> Option<i32> {
    slot.map(|(id, _)| id)
}

fn slot_count(slot: &Option<(i32, i32)>) -> Option<i32> {
    slot.map(|(_, c)| c)
}

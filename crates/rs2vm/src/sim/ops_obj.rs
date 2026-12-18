//! Object config (`oc_*`) commands for `rs2vm::sim`.

use crate::program::ConfigValue;

use super::exec::Runner;
use super::trace::SimStop;

impl Runner<'_> {
    pub(super) fn exec_oc(&mut self, name: &str) -> Result<bool, SimStop> {
        if self.exec_oc_meta(name)? {
            return Ok(true);
        }
        self.exec_oc_wear(name)
    }

    fn exec_oc_meta(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "oc_category" => self.cmd_oc_category()?,
            "oc_param" => self.cmd_oc_param()?,
            "oc_name" => self.cmd_oc_name()?,
            "oc_stackable" => self.cmd_oc_stackable()?,
            "oc_cost" => self.cmd_oc_cost()?,
            "oc_members" => self.cmd_oc_members()?,
            "oc_weight" => self.cmd_oc_weight()?,
            "oc_tradeable" => self.cmd_oc_tradeable()?,
            "oc_cert" | "oc_uncert" => self.cmd_oc_cert()?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn exec_oc_wear(&mut self, name: &str) -> Result<bool, SimStop> {
        match name {
            "oc_wearpos" => self.push_wearpos(0)?,
            "oc_wearpos2" => self.push_wearpos(1)?,
            "oc_wearpos3" => self.push_wearpos(2)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn cmd_oc_category(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        let cat = self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .and_then(|m| m.category)
            .unwrap_or(-1);
        self.push_int(cat);
        Ok(())
    }

    fn cmd_oc_name(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        let s = self
            .world
            .obj_name(obj)
            .map(str::to_owned)
            .or_else(|| self.obj_meta_name(obj))
            .unwrap_or_default();
        self.strings.push(s);
        Ok(())
    }

    fn obj_meta_name(&self, obj: i32) -> Option<String> {
        self.program
            .packs
            .obj_meta
            .get(&obj)
            .map(|m| m.name.to_string())
    }

    fn cmd_oc_stackable(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        self.push_int(i32::from(self.world.obj_stackable(obj)));
        Ok(())
    }

    fn cmd_oc_cost(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        self.push_int(self.world.obj_cost(obj));
        Ok(())
    }

    fn cmd_oc_members(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        self.push_int(i32::from(self.world.obj_members(obj)));
        Ok(())
    }

    fn cmd_oc_weight(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        let w = self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .map_or(0, |m| i32::from(m.weight));
        self.push_int(w);
        Ok(())
    }

    fn cmd_oc_tradeable(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        let t = self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .is_none_or(|m| m.tradeable);
        self.push_int(i32::from(t));
        Ok(())
    }

    fn cmd_oc_cert(&mut self) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        let linked = self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .and_then(|m| m.certlink)
            .unwrap_or(obj);
        self.push_int(linked);
        Ok(())
    }

    fn push_wearpos(&mut self, idx: u8) -> Result<(), SimStop> {
        let obj = self.pop_int()?;
        let wp = self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .and_then(|m| match idx {
                0 => m.wearpos,
                1 => m.wearpos2,
                _ => m.wearpos3,
            })
            .map_or(-1, i32::from);
        self.push_int(wp);
        Ok(())
    }

    fn cmd_oc_param(&mut self) -> Result<(), SimStop> {
        let [obj, param] = self.pop_ints::<2>()?;
        let is_str = self
            .program
            .packs
            .params
            .get(&param)
            .is_some_and(|p| p.string);
        let found = self
            .program
            .packs
            .obj_meta
            .get(&obj)
            .and_then(|m| m.params.get(&param));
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
            self.push_int(self.obj_int_param(obj, param));
        }
        Ok(())
    }
}

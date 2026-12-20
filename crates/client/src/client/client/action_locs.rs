// Focused Client implementation slice.
use super::*;

impl Client {
    pub(crate) fn do_action_locs(&mut self, action: i32, a: i32, b: i32, c: i32) {
        match action {
            x if LOC_OP_ACTIONS.contains(&x) => {
                self.do_action_loc_operation(action, a, b, c);
            }
            MiniMenuAction::OP_LOC6 => self.do_action_loc_examine(a),
            MiniMenuAction::TGT_LOC => self.do_action_loc_target(a, b, c),
            MiniMenuAction::USEHELD_ONLOC => self.do_action_loc_use(a, b, c),
            _ => {}
        }
    }

    fn do_action_loc_operation(&mut self, action: i32, a: i32, b: i32, c: i32) {
        self.emit_loc_operation(action, a, b, c);
    }

    fn do_action_loc_examine(&mut self, a: i32) {
        let loc_id = (a >> 14) & 0x7fff;
        let examine = self.cache.locs.get(loc_id as usize).map(|loc| {
            if loc.desc.is_empty() {
                format!("It's a {}.", loc.name)
            } else {
                loc.desc.clone()
            }
        });
        if let Some(examine) = examine {
            self.add_chat(0, &examine, "");
        }
    }

    fn do_action_loc_target(&mut self, a: i32, b: i32, c: i32) {
        self.emit_loc_target(a, b, c);
    }

    fn do_action_loc_use(&mut self, a: i32, b: i32, c: i32) {
        self.emit_loc_use(a, b, c);
    }
}

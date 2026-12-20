// Focused Client implementation slice.
use super::*;

mod component;

impl Client {
    pub(crate) fn validate_idk_design(&mut self) {
        self.idk_design_redraw = true;
        for i in 0..7 {
            self.idk_design_part[i] = -1;
            for (j, idk) in self.cache.idks.iter().enumerate() {
                if !idk.disable && idk.part == i as i32 + if self.idk_design_gender { 0 } else { 7 }
                {
                    self.idk_design_part[i] = j as i32;
                    break;
                }
            }
        }
    }

    pub fn reset_idk_design(&mut self) {
        self.idk_design_gender = true;
        self.validate_idk_design();
        self.idk_design_colour = [0; 5];
    }

    pub(crate) fn design_preview_model(&mut self) -> Option<Model> {
        if !self.idk_design_redraw {
            return None;
        }
        for i in 0..7 {
            let kit = self.idk_design_part[i];
            if kit >= 0 && !self.cache.idks[kit as usize].check_model() {
                return None;
            }
        }
        self.idk_design_redraw = false;

        let mut models: [Option<Model>; 7] = Default::default();
        let mut model_count = 0;
        for part in 0..7 {
            let kit = self.idk_design_part[part];
            if kit >= 0 {
                models[model_count] = self.cache.idks[kit as usize].get_model_no_check();
                model_count += 1;
            }
        }
        let mut model = Model::combine_for_anim(&models, model_count);
        for part in 0..5 {
            let colour = self.idk_design_colour[part];
            if colour != 0 {
                model.recolour(recol1d()[part][0], recol1d()[part][colour as usize]);
                if part == 1 {
                    model.recolour(recol2d()[0], recol2d()[colour as usize]);
                }
            }
        }
        model.prepare_anim();
        model.calculate_normals(64, 850, -30, -50, -30, true);
        if let Some(local) = &self.local_player {
            if let Some(frame) = self
                .cache
                .seqs
                .get(local.readyanim as usize)
                .and_then(|seq| seq.frames.as_ref())
                .and_then(|frames| frames.first().copied())
            {
                model.animate(frame);
            }
        }
        Some(model)
    }

    pub fn client_component(&mut self, com_id: i32) {
        // The CC_DESIGN_PREVIEW build needs the idk/seq tables while `com`
        // is read, so it runs before the overlay borrow (TS 10777-10819;
        // `com.model_xan/yan` are set after). `height` (decode) and the
        // client code are read before the borrow too.
        let preview_model = match self.if_(com_id as usize).map(|com| com.client_code) {
            Some(CC_DESIGN_PREVIEW) => self.design_preview_model(),
            _ => None,
        };
        let Some(client_code) = self.if_(com_id as usize).map(|com| com.client_code) else {
            return;
        };
        let height = self.if_(com_id as usize).map(|com| com.height).unwrap_or(0);
        if self.overlay_mut(com_id as usize).is_none() {
            return;
        }
        if !self.component_social(com_id, client_code, height) {
            self.component_special(com_id, client_code, preview_model);
        }
    }

    fn component_social(&mut self, com_id: i32, client_code: i32, height: i32) -> bool {
        match client_code {
            _ if (CC_FRIENDS_START..=CC_FRIENDS_END).contains(&client_code)
                || (CC_FRIENDS2_START..=CC_FRIENDS2_END).contains(&client_code) =>
            {
                self.component_friends(com_id, client_code);
            }
            _ if (CC_FRIENDS_UPDATE_START..=CC_FRIENDS_UPDATE_END).contains(&client_code)
                || (CC_FRIENDS2_UPDATE_START..=CC_FRIENDS2_UPDATE_END).contains(&client_code) =>
            {
                self.component_friend_updates(com_id, client_code);
            }
            CC_FRIENDS_SIZE => self.component_friend_size(com_id, height),
            _ if (CC_IGNORES_START..=CC_IGNORES_END).contains(&client_code) => {
                self.component_ignores(com_id, client_code);
            }
            CC_IGNORES_SIZE => self.component_ignore_size(com_id, height),
            _ => return false,
        }
        true
    }

    fn component_special(&mut self, com_id: i32, client_code: i32, preview_model: Option<Model>) {
        match client_code {
            CC_REPORT_INPUT => {
                // J274 Client.java:2485-2491.
                self.component_report_input(com_id);
            }
            CC_DESIGN_PREVIEW => {
                // TS 10773-10820: spin the preview model around the y axis
                // every frame; the combined kit model (built above) is cached
                // under `getModel(5, 0)` when the design changed.
                self.component_design_preview(com_id, preview_model);
            }
            CC_SWITCH_TO_MALE | CC_SWITCH_TO_FEMALE => {
                // TS 10821-10831 and 10832-10842: snapshot the graphics once.
                let graphic2_name = self
                    .if_(com_id as usize)
                    .map(|com| com.graphic2_name.clone())
                    .unwrap_or_default();
                self.component_switch(com_id, client_code, graphic2_name);
            }
            _ if self.revision.spec().uses_legacy_wire => {
                // Java 274 Client.java:2493-2579 / 289 client.java:4733-4818.
                self.component_legacy_login(com_id, client_code);
            }
            _ => {
                // Java 377 Client.java:11831-11904.
                self.component_login_377(com_id, client_code);
            }
        }
    }

    pub(crate) fn write_login_date_377(text: &mut String, day: i32, current_day: i32) {
        // Java 377 Client.java:12905-12916: day zero is Unix day 11745.
        if day > current_day + 10 {
            text.push_str("Unknown");
            return;
        }
        // Gregorian civil date from an epoch-day, without a calendar allocation.
        let z = day + 11745 + 719468;
        let era = z / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let mut year = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let date = doy - (153 * mp + 2) / 5 + 1;
        let month = mp + if mp < 10 { 3 } else { -9 };
        year += i32::from(month <= 2);
        let month_name = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ][(month - 1) as usize];
        write!(text, "{date}-{month_name}-{year}").expect("writing to String");
    }

    pub fn handle_side_if_clicks(&mut self) {}

    pub fn handle_main_if_clicks(&mut self) {}

    pub fn handle_chat_if_clicks(&mut self) {
        // J274 Client.java:9567-9571 and J289 6042-6046 acknowledge only a
        // left click while a tutorial message is pending.
        if self.revision.spec().has_legacy_tutorial_overlay
            && self.shell.mouse_click_button == 1
            && self.tut_com_message.is_some()
        {
            self.tut_com_message = None;
            self.redraw_chat = true;
            self.shell.mouse_click_button = 0;
        }
    }

    pub(crate) fn close_modal(&mut self) {
        if self.revision.spec().has_fullscreen_interfaces {
            self.close_interfaces_377();
            return;
        }
        self.out.p1_enc(self.client_opcode(ClientProt::CLOSE_MODAL));
        if self.side_modal_id != -1 {
            self.side_modal_id = -1;
            self.redraw_side = true;
            self.redraw_icons = true;
            self.resumed_pause_button = false;
        }
        if self.chat_modal_id != -1 {
            self.chat_modal_id = -1;
            self.redraw_chat = true;
            self.resumed_pause_button = false;
        }
        self.main_modal_id = -1;
    }
}

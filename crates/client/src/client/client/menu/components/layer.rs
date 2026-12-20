use super::super::super::*;
use super::ComponentContext;

impl Client {
    pub(super) fn add_layer_options(
        &mut self,
        child_id: i32,
        scroll_pos: i32,
        child_x: i32,
        child_y: i32,
        context: &ComponentContext,
    ) {
        self.add_component_options(
            child_id,
            context.mouse_x,
            context.mouse_y,
            child_x,
            child_y,
            scroll_pos,
        );
        let (child_w, child_h, child_sh) = self
            .if_(child_id as usize)
            .map(|c| (c.width, c.height, c.scroll_height))
            .unwrap_or((0, 0, 0));
        if child_sh > child_h {
            self.do_scrollbar(
                context.mouse_x,
                context.mouse_y,
                Scrollbar {
                    left: child_x + child_w,
                    top: child_y,
                    height: child_h,
                    scrollable_height: child_sh,
                },
                true,
                child_id,
            );
        }
    }
}

//! Ground objects: order the tile's stack (most valuable object first) and,
//! with a 3D world, place its pile model. `showObject` from client-ts.
use super::*;
use crate::dash3d::ObjStack;

impl Client {
    /// `showObject` from client-ts: order the tile's stack (the most
    /// valuable object first) and, with a 3D world, place its pile model.
    pub(crate) fn show_object(&mut self, x: i32, z: i32) {
        let revision = self.revision();
        let level = self.minusedlevel;
        if self.ground_obj.get(level, x, z).is_none() {
            if let Some(world) = self.world.as_deref_mut() {
                world.del_obj(level, x, z);
            }
            return;
        }

        let Some((top, middle, bottom)) = self.order_ground_stack(level, x, z, revision) else {
            return; // custom: TS 7591
        };

        let Some(world) = self.world.as_deref_mut() else {
            return;
        };
        let typecode = x.wrapping_add(z << 7).wrapping_add(0x6000_0000);
        let h = get_av_h(&self.groundh, &self.mapl, x * 128 + 64, z * 128 + 64, level);
        world.set_obj(
            x,
            z,
            h,
            level,
            typecode,
            ObjStack {
                top: Some((top.id, top.count)),
                middle: middle.map(|o| (o.id, o.count)),
                bottom: bottom.map(|o| (o.id, o.count)),
            },
        );
    }

    /// Walk the tile's object stack three times: find the highest-cost
    /// object as top, re-insert it as head, then identify bottom and middle.
    /// Returns `(top, middle, bottom)`; `None` middle/bottom when the stack
    /// has fewer distinct objects.
    fn order_ground_stack(
        &mut self,
        level: i32,
        x: i32,
        z: i32,
        revision: ClientRevision,
    ) -> Option<(ClientObj, Option<ClientObj>, Option<ClientObj>)> {
        let objs = self
            .ground_obj
            .get_mut(level, x, z)
            .expect("cell checked by caller");

        // First walk: the highest-cost object is the stack top; stackable
        // costs scale with the stack size (`count + 1`).
        let Some((top_id, top_count)) = Self::find_stack_top(objs, &self.cache, revision) else {
            return None; // custom: TS 7591
        };

        // Second walk: re-insert the top node as the head (TS
        // `objs.pushFront(topObj)` of the in-list node — never a
        // duplicate).
        Self::move_top_to_front(objs, top_id, top_count);

        // Third walk from the head: the first other id is the bottom of
        // the stack, the first third id the middle.
        let top = ClientObj::new(top_id, top_count);
        let (middle, bottom) = Self::find_stack_middle_bottom(objs, &top);
        Some((top, middle, bottom))
    }

    /// Find the highest-cost object in the stack. Stackable costs scale
    /// with `count + 1`; R289 uses Java int wrapping arithmetic.
    fn find_stack_top(
        objs: &mut LinkList<ClientObj>,
        cache: &Cache,
        revision: ClientRevision,
    ) -> Option<(i32, i32)> {
        let mut top_cost = -99_999_999;
        let mut top_id = 0;
        let mut top_count = 0;
        let mut has_top = false;
        let mut node = objs.head();
        while let Some(o) = node {
            let id = o.id;
            let count = o.count;
            let typ = cache.obj(id as usize);
            let mut cost = typ.cost;
            if typ.stackable {
                if revision.spec().wrapping_stack_cost {
                    // Java int arithmetic; valid piles must not panic after
                    // a staged zone frame has begun applying.
                    cost = cost.wrapping_mul(count.wrapping_add(1));
                } else {
                    cost *= count + 1;
                }
            }
            if cost > top_cost {
                top_cost = cost;
                top_id = id;
                top_count = count;
                has_top = true;
            }
            node = objs.next_node();
        }
        if !has_top {
            return None; // custom: TS 7591
        }
        Some((top_id, top_count))
    }

    /// Re-insert the node matching `(id, count)` as the list head.
    fn move_top_to_front(objs: &mut LinkList<ClientObj>, top_id: i32, top_count: i32) {
        let mut node = objs.head();
        while let Some(o) = node {
            if o.id == top_id && o.count == top_count {
                objs.move_last_to_front();
                break;
            }
            node = objs.next_node();
        }
    }

    /// From the head, find the first object with a different id (bottom)
    /// and the first object with a third distinct id (middle).
    fn find_stack_middle_bottom(
        objs: &mut LinkList<ClientObj>,
        top: &ClientObj,
    ) -> (Option<ClientObj>, Option<ClientObj>) {
        let mut bottom: Option<ClientObj> = None;
        let mut middle: Option<ClientObj> = None;
        let mut node = objs.head();
        while let Some(o) = node {
            if o.id != top.id && bottom.is_none() {
                bottom = Some(o.clone());
            }
            if o.id != top.id && middle.is_none() && matches!(&bottom, Some(b) if o.id != b.id) {
                middle = Some(o.clone());
            }
            node = objs.next_node();
        }
        (middle, bottom)
    }
}

use std::cell::{Cell, RefCell};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillKind {
    Visit,
    Wall,
    Buffered,
    Sprite,
}

#[derive(Clone, Copy, Debug)]
pub struct FillEvent {
    pub visit: u32,
    pub tile_x: i32,
    pub tile_z: i32,
    pub kind: FillKind,
    pub typecode: i32,
}

thread_local! {
    static ON: Cell<bool> = const { Cell::new(false) };
    static VISIT: Cell<u32> = const { Cell::new(0) };
    static EVENTS: RefCell<Vec<FillEvent>> = const { RefCell::new(Vec::new()) };
}

pub fn start() {
    VISIT.set(0);
    EVENTS.with(|e| e.borrow_mut().clear());
    ON.set(true);
}

pub fn take() -> Vec<FillEvent> {
    ON.set(false);
    EVENTS.with(|e| std::mem::take(&mut *e.borrow_mut()))
}

pub fn begin_tile(tile_x: i32, tile_z: i32) {
    if !ON.get() {
        return;
    }
    VISIT.set(VISIT.get().saturating_add(1));
    let visit = VISIT.get();
    EVENTS.with(|e| {
        e.borrow_mut().push(FillEvent {
            visit,
            tile_x,
            tile_z,
            kind: FillKind::Visit,
            typecode: 0,
        });
    });
}

pub fn record(tile_x: i32, tile_z: i32, kind: FillKind, typecode: i32) {
    if !ON.get() || typecode == 0 {
        return;
    }
    let visit = VISIT.get();
    EVENTS.with(|e| {
        e.borrow_mut().push(FillEvent {
            visit,
            tile_x,
            tile_z,
            kind,
            typecode,
        });
    });
}

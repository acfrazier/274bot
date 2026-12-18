//! Runtime tokens for hunt steppers. One counter feeds the non-bank
//! families' runtime maps, so their tokens stay unique within an isolate
//! thread; surfaces treat tokens as opaque keys and never read their values.

use std::cell::RefCell;

thread_local! {
    static NEXT_TOKEN: RefCell<u64> = const { RefCell::new(1) };
}

/// The next runtime token, wrapping at `u64::MAX` and never 0.
pub(super) fn alloc_token() -> u64 {
    NEXT_TOKEN.with(|n| {
        let mut n = n.borrow_mut();
        let t = *n;
        *n = t.wrapping_add(1).max(1);
        t
    })
}

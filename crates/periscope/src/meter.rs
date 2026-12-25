//! Counts what each thread has allocated and not freed, so that `script` can stop a script that holds too much. The
//! interpreter's own size limits look at one finished value, not at the values waiting to be passed to a function.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Metered;

thread_local! {
    // `const` and without a destructor: the allocator may be called at any point of a thread's life.
    static HELD: Cell<isize> = const { Cell::new(0) };
}

/// Adds `bytes` to what this thread holds: for memory another thread allocated and this one will free.
pub fn adopt(bytes: isize) {
    let _ = HELD.try_with(|held| held.set(held.get().wrapping_add(bytes)));
}

pub fn held() -> isize {
    HELD.try_with(Cell::get).unwrap_or(0)
}

// SAFETY: every method hands its arguments to `System` unchanged; the count beside it allocates nothing.
unsafe impl GlobalAlloc for Metered {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        adopt(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        adopt(layout.size() as isize);
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        adopt(-(layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        adopt(size as isize - layout.size() as isize);
        unsafe { System.realloc(ptr, layout, size) }
    }
}

#[global_allocator]
static METERED: Metered = Metered;

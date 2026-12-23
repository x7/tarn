use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

const HEADER: usize = 8;
const GRAIN: usize = 16;
const SMALLEST: usize = 32;

thread_local! {
    static BALANCE: Cell<isize> = const { Cell::new(0) };
}

pub struct Counting;

pub fn footprint(size: usize) -> isize {
    ((size + HEADER).next_multiple_of(GRAIN)).max(SMALLEST) as isize
}

pub fn record(change: isize) {
    let _ = BALANCE.try_with(|balance| balance.set(balance.get() + change));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(footprint(layout.size()));

        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(-footprint(layout.size()));
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(footprint(layout.size()));

        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        record(footprint(size) - footprint(layout.size()));

        unsafe { System.realloc(ptr, layout, size) }
    }
}

pub fn measured<R>(total: &Cell<isize>, run: impl FnOnce() -> R) -> R {
    let before = BALANCE.get();
    let result = run();
    total.set(total.get() + BALANCE.get() - before);

    result
}

fn tune(pools: i32, mapped: i32, kept: i32) {
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, pools);
        libc::mallopt(libc::M_MMAP_THRESHOLD, mapped);
        libc::mallopt(libc::M_TRIM_THRESHOLD, kept);
    }
}

pub fn configure() {
    tune(2, 128 * 1024, 256 * 1024);
}

pub fn favour_speed(threads: usize) {
    tune(threads as i32 + 1, 16 * 1024 * 1024, 256 * 1024 * 1024);
}

pub fn give_back() {
    unsafe { libc::malloc_trim(0) };
}

pub fn process_bytes(process: Option<i32>) -> usize {
    let name = process.map_or("self".to_string(), |pid| pid.to_string());
    let rollup = std::fs::read_to_string(format!("/proc/{name}/smaps_rollup")).unwrap_or_default();
    let line = rollup.lines().find(|line| line.starts_with("Pss:")).unwrap_or("");

    line.split_whitespace().nth(1).and_then(|value| value.parse::<usize>().ok()).unwrap_or(0) * 1024
}

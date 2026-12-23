//! Hooks added for the Tarn browser: a module's functions can be linked in
//! several images. Calls that leave an image are left open and reported.

use core::cell::RefCell;
use core::ops::Range;
use wasmtime_environ::{MemoryInit, ModuleTranslation};

/// Code that is copied into an image as it is, in place of a function.
pub struct Stub(pub [u8; Stub::SIZE]);

impl Stub {
    /// How much room every stub takes, which is also its alignment.
    pub const SIZE: usize = 16;
}

/// A resolved index from here on means "not in this image", plus where it is in the other.
pub const OUTSIDE: usize = 1 << 40;

/// Four bytes in the text section that need the distance to code in another image.
pub struct OpenCall {
    /// Where the distance goes, which is counted from there.
    pub place: u64,
    /// What to add to the distance.
    pub addend: i64,
    /// What was passed on top of `OUTSIDE`.
    pub target: usize,
}

std::thread_local! {
    static OPEN: RefCell<Vec<OpenCall>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn leave_open(call: OpenCall) {
    OPEN.with_borrow_mut(|open| open.push(call));
}

/// The open calls of what this thread linked since the last time.
pub fn take_open_calls() -> Vec<OpenCall> {
    OPEN.take()
}

/// What a module's startup function does. Setting up globals and memories can be a lot of
/// code, which compiles faster in parts.
#[derive(Clone, Copy, PartialEq)]
pub enum Startup {
    /// Everything.
    Whole,
    /// Only one part of the globals or memory segments.
    Part(usize),
    /// Calls the parts, which are functions behind the module's own, and does the rest.
    Rest,
}

const ITEMS_PER_PART: usize = 128;

std::thread_local! {
    static STARTUP: core::cell::Cell<Startup> = const { core::cell::Cell::new(Startup::Whole) };
}

/// Compiles a startup function on this thread that does only some of the work.
pub fn with_startup<T>(startup: Startup, compile: impl FnOnce() -> T) -> T {
    STARTUP.set(startup);
    let compiled = compile();
    STARTUP.set(Startup::Whole);

    compiled
}

fn startup_items(translation: &ModuleTranslation<'_>) -> (usize, usize) {
    let segments = match &translation.memory_init {
        MemoryInit::Unprocessed(segments) => segments.len(),
        MemoryInit::Processed(segments) => segments.len(),
    };

    (translation.global_initializers.len(), segments)
}

/// How many parts the startup function of a module has.
pub fn startup_parts(translation: &ModuleTranslation<'_>) -> usize {
    let (globals, segments) = startup_items(translation);

    globals.div_ceil(ITEMS_PER_PART) + segments.div_ceil(ITEMS_PER_PART)
}

/// Which globals and memory segments a startup function sets up, and which parts it calls instead.
#[derive(Default)]
pub(crate) struct StartupPlan {
    pub is_part: bool,
    pub globals: Range<usize>,
    pub segments: Range<usize>,
    pub global_parts: Range<usize>,
    pub segment_parts: Range<usize>,
}

impl StartupPlan {
    pub fn new(translation: &ModuleTranslation<'_>) -> StartupPlan {
        let (globals, segments) = startup_items(translation);
        let first = globals.div_ceil(ITEMS_PER_PART);
        let slice = |part: usize, count: usize| {
            let start = part * ITEMS_PER_PART;

            start..(start + ITEMS_PER_PART).min(count)
        };
        let none = StartupPlan::default();

        match STARTUP.get() {
            Startup::Whole => StartupPlan { globals: 0..globals, segments: 0..segments, ..none },
            Startup::Rest => StartupPlan { global_parts: 0..first, segment_parts: first..startup_parts(translation), ..none },
            Startup::Part(part) if part < first => StartupPlan { is_part: true, globals: slice(part, globals), ..none },
            Startup::Part(part) => StartupPlan { is_part: true, segments: slice(part - first, segments), ..none },
        }
    }
}

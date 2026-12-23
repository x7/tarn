use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};
use std::thread::Thread;
use std::time::{Duration, Instant};

use rquickjs::{Ctx, Object, TypedArray, Value, qjs};
use wasmtime::tarn::{Parking, set_parking};
use wasmtime::{SharedMemory, Trap, WaitResult};

use crate::natives::define;
use crate::wasm::Halt;
use crate::workers;

const SHARED_LIMIT: usize = 2048 * 1024 * 1024;
const BLOCK_LIMIT: usize = 512 * 1024 * 1024;
const ALIGNMENT: usize = 64;
const FOREVER: f64 = 1e15;

unsafe extern "C" {
    fn JS_SetAtomicsHooks(wait: WaitHook, notify: NotifyHook);
}

type WaitHook = unsafe extern "C" fn(place: *mut c_void, size: c_int, expected: i64, timeout: f64) -> c_int;
type NotifyHook = unsafe extern "C" fn(place: *mut c_void, count: c_int) -> c_int;
pub type Call = Box<dyn Fn() + Send + Sync>;

enum Sleeper {
    Thread(Thread),
    Later { owner: (u64, u32), id: u32, call: Call },
}

struct Bed {
    sleeper: Sleeper,
    is_woken: AtomicBool,
}

struct Block {
    uses: usize,
    size: usize,
    memory: Option<SharedMemory>,
}

struct Lot;

static LOT: Lot = Lot;
static BEDS: Mutex<Option<HashMap<usize, VecDeque<Arc<Bed>>>>> = Mutex::new(None);
static BLOCKS: Mutex<Option<HashMap<usize, Block>>> = Mutex::new(None);
static SHARED: AtomicUsize = AtomicUsize::new(0);
static READY: Once = Once::new();

thread_local! {
    static HALT: RefCell<Option<Halt>> = const { RefCell::new(None) };
    static MAY_BLOCK: Cell<bool> = const { Cell::new(false) };
}

fn enter<T: Default>(room: &'static Mutex<Option<T>>) -> MutexGuard<'static, Option<T>> {
    let mut room = room.lock().unwrap_or_else(|room| room.into_inner());
    room.get_or_insert_default();

    room
}

fn with_beds<R>(run: impl FnOnce(&mut HashMap<usize, VecDeque<Arc<Bed>>>) -> R) -> R {
    run(enter(&BEDS).get_or_insert_default())
}

fn with_blocks<R>(run: impl FnOnce(&mut HashMap<usize, Block>) -> R) -> R {
    run(enter(&BLOCKS).get_or_insert_default())
}

fn lie_down(address: usize, holds: &dyn Fn() -> bool, sleeper: Sleeper) -> Option<Arc<Bed>> {
    with_beds(|beds| {
        if !holds() {
            return None;
        }

        let bed = Arc::new(Bed { sleeper, is_woken: AtomicBool::new(false) });
        beds.entry(address).or_default().push_back(bed.clone());

        Some(bed)
    })
}

fn get_up(address: usize, leaves: impl Fn(&Arc<Bed>) -> bool) -> bool {
    with_beds(|beds| {
        let Some(row) = beds.get_mut(&address) else {
            return false;
        };

        let before = row.len();
        row.retain(|bed| !leaves(bed));
        let has_left = row.len() < before;
        if row.is_empty() {
            beds.remove(&address);
        }

        has_left
    })
}

fn is_halted() -> bool {
    HALT.with_borrow(|halt| halt.as_ref().is_some_and(|halt| halt()))
}

impl Lot {
    fn sleep(&self, address: usize, holds: &dyn Fn() -> bool, timeout: Option<Duration>) -> Result<WaitResult, Trap> {
        let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        let Some(bed) = lie_down(address, holds, Sleeper::Thread(std::thread::current())) else {
            return Ok(WaitResult::Mismatch);
        };

        let leave = || get_up(address, |other| Arc::ptr_eq(other, &bed));
        while !bed.is_woken.load(Ordering::Acquire) {
            if is_halted() && leave() {
                return Err(Trap::Interrupt);
            }

            let rest = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if rest.is_some_and(|rest| rest.is_zero()) && leave() {
                return Ok(WaitResult::TimedOut);
            }

            match rest {
                Some(rest) => std::thread::park_timeout(rest),
                None => std::thread::park(),
            }
        }

        Ok(WaitResult::Ok)
    }
}

impl Parking for Lot {
    fn wait(&self, address: usize, holds: &dyn Fn() -> bool, timeout: Option<Duration>) -> Result<WaitResult, Trap> {
        if !MAY_BLOCK.get() {
            return Err(Trap::AtomicWaitNonSharedMemory);
        }

        self.sleep(address, holds, timeout)
    }

    fn notify(&self, address: usize, count: u32) -> u32 {
        let woken: Vec<Arc<Bed>> = with_beds(|beds| {
            let Some(row) = beds.get_mut(&address) else {
                return Vec::new();
            };

            let woken = row.drain(..row.len().min(count as usize)).collect();
            if row.is_empty() {
                beds.remove(&address);
            }

            woken
        });
        for bed in &woken {
            bed.is_woken.store(true, Ordering::Release);
            match &bed.sleeper {
                Sleeper::Thread(thread) => thread.unpark(),
                Sleeper::Later { call, .. } => call(),
            }
        }

        woken.len() as u32
    }

    fn reserve(&self, bytes: usize) -> bool {
        reserve(bytes, SHARED_LIMIT)
    }

    fn release(&self, bytes: usize) {
        SHARED.fetch_sub(bytes, Ordering::Relaxed);
    }
}

fn reserve(more: usize, limit: usize) -> bool {
    let step = |now: usize| now.checked_add(more).filter(|total| *total <= limit);

    SHARED.try_update(Ordering::Relaxed, Ordering::Relaxed, step).is_ok()
}

pub fn shared_bytes() -> usize {
    SHARED.load(Ordering::Relaxed)
}

fn holds_value(place: usize, size: c_int, expected: i64) -> impl Fn() -> bool {
    move || match size {
        8 => unsafe { &*(place as *const AtomicI64) }.load(Ordering::SeqCst) == expected,
        _ => unsafe { &*(place as *const AtomicI32) }.load(Ordering::SeqCst) as i64 == expected,
    }
}

fn duration(timeout: f64) -> Option<Duration> {
    (timeout < FOREVER).then(|| Duration::from_secs_f64(timeout.max(0.0) / 1000.0))
}

unsafe extern "C" fn wait(place: *mut c_void, size: c_int, expected: i64, timeout: f64) -> c_int {
    let place = place as usize;

    match LOT.wait(place, &holds_value(place, size, expected), duration(timeout)) {
        Ok(result) => result as c_int,
        Err(_) => -1,
    }
}

unsafe extern "C" fn notify(place: *mut c_void, count: c_int) -> c_int {
    LOT.notify(place as usize, count.max(0) as u32) as c_int
}

fn layout(size: usize) -> std::alloc::Layout {
    std::alloc::Layout::from_size_align(size.max(1), ALIGNMENT).expect("a small enough block")
}

unsafe extern "C" fn take_block(_: *mut c_void, size: qjs::size_t) -> *mut c_void {
    let size = size as usize;
    if !reserve(size, BLOCK_LIMIT) {
        return std::ptr::null_mut();
    }

    let start = unsafe { std::alloc::alloc_zeroed(layout(size)) };
    if start.is_null() {
        SHARED.fetch_sub(size, Ordering::Relaxed);
        return std::ptr::null_mut();
    }

    with_blocks(|blocks| blocks.insert(start as usize, Block { uses: 1, size, memory: None }));

    start.cast()
}

unsafe extern "C" fn share_block(_: *mut c_void, start: *mut c_void) {
    with_blocks(|blocks| blocks.get_mut(&(start as usize)).map(|block| block.uses += 1));
}

unsafe extern "C" fn drop_block(_: *mut c_void, start: *mut c_void) {
    let last = with_blocks(|blocks| {
        let block = blocks.get_mut(&(start as usize))?;
        block.uses -= 1;

        (block.uses == 0).then(|| blocks.remove(&(start as usize))).flatten()
    });
    let Some(block) = last else {
        return;
    };

    if block.memory.is_none() {
        SHARED.fetch_sub(block.size, Ordering::Relaxed);
        unsafe { std::alloc::dealloc(start.cast(), layout(block.size)) };
    }
}

pub struct Hold(usize);

impl Hold {
    pub fn on(start: usize) -> Option<Hold> {
        with_blocks(|blocks| {
            blocks.get_mut(&start)?.uses += 1;

            Some(Hold(start))
        })
    }

    pub fn start(&self) -> usize {
        self.0
    }

    pub fn size(&self) -> usize {
        with_blocks(|blocks| {
            let block = blocks.get(&self.0)?;

            Some(block.memory.as_ref().map_or(block.size, SharedMemory::data_size))
        })
        .unwrap_or(0)
    }

    pub fn memory(&self) -> Option<SharedMemory> {
        with_blocks(|blocks| blocks.get(&self.0)?.memory.clone())
    }
}

impl Clone for Hold {
    fn clone(&self) -> Hold {
        unsafe { share_block(std::ptr::null_mut(), self.0 as *mut c_void) };

        Hold(self.0)
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        unsafe { drop_block(std::ptr::null_mut(), self.0 as *mut c_void) };
    }
}

pub fn hold_memory(memory: &SharedMemory) -> Hold {
    let start = memory.data().as_ptr() as usize;
    with_blocks(|blocks| {
        let block = blocks.entry(start).or_insert_with(|| Block { uses: 0, size: 0, memory: Some(memory.clone()) });
        block.uses += 1;
    });

    Hold(start)
}

pub fn each_shared(look: &mut dyn FnMut(&[u8])) {
    let blocks: Vec<Hold> = with_blocks(|blocks| blocks.keys().copied().collect::<Vec<_>>()).into_iter().filter_map(Hold::on).collect();
    for block in blocks {
        look(unsafe { std::slice::from_raw_parts(block.start() as *const u8, block.size()) });
    }
}

pub fn start_thread(ctx: &Ctx, halt: Halt, may_block: bool) {
    READY.call_once(|| {
        set_parking(&LOT);
        unsafe { JS_SetAtomicsHooks(wait, notify) };
    });
    HALT.set(Some(halt));
    MAY_BLOCK.set(may_block);
    let functions = qjs::JSSharedArrayBufferFunctions {
        sab_alloc: Some(take_block),
        sab_free: Some(drop_block),
        sab_dup: Some(share_block),
        sab_opaque: std::ptr::null_mut(),
    };
    unsafe {
        let runtime = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        qjs::JS_SetSharedArrayBufferFunctions(runtime, &functions);
        qjs::JS_SetCanBlock(runtime, may_block);
    }
}

pub fn leave(own: (u64, u32)) {
    with_beds(|beds| {
        beds.values_mut().for_each(|row| row.retain(|bed| !matches!(bed.sleeper, Sleeper::Later { owner, .. } if owner == own)));
        beds.retain(|_, row| !row.is_empty());
    });
}

fn place_of(array: &Value, at: usize, size: usize) -> usize {
    let start = match size {
        8 => TypedArray::<i64>::from_value(array.clone()).ok().and_then(|array| array.as_raw()).map(|raw| raw.cast::<u8>()),
        _ => TypedArray::<i32>::from_value(array.clone()).ok().and_then(|array| array.as_raw()).map(|raw| raw.cast::<u8>()),
    };

    start.map_or(0, |start| start.as_ptr() as usize + at * size)
}

pub fn define_parking(native: &Object) {
    define(native, "waitLater", |array: Value, at: usize, size: usize, expected: String, id: u32| {
        let place = place_of(&array, at, size);
        let expected = expected.parse().unwrap_or(0);
        let (page, worker) = workers::place();
        let sleeper = Sleeper::Later { owner: (page, worker), id, call: workers::wake_call(page, worker, id) };

        place != 0 && lie_down(place, &holds_value(place, size as c_int, expected), sleeper).is_some()
    });
    define(native, "waitOver", |array: Value, at: usize, size: usize, own: u32| {
        let place = workers::place();
        let is_own = |bed: &Arc<Bed>| matches!(bed.sleeper, Sleeper::Later { owner, id, .. } if owner == place && id == own);

        get_up(place_of(&array, at, size), is_own)
    });
    define(native, "mayShare", workers::may_share);
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    #[test]
    fn sleepers_wake_time_out_and_stop() {
        let word = Arc::new(AtomicI32::new(5));
        let place = word.as_ptr() as usize;
        let sleep = move |timeout: Option<u64>| LOT.sleep(place, &holds_value(place, 4, 5), timeout.map(Duration::from_millis));
        assert_eq!(LOT.sleep(place, &holds_value(place, 4, 6), None), Ok(WaitResult::Mismatch));
        assert_eq!(sleep(Some(1)), Ok(WaitResult::TimedOut));
        assert_eq!(LOT.notify(place, 1), 0);

        let sleepers: Vec<_> = (0..3).map(|_| std::thread::spawn(move || sleep(None))).collect();
        let mut woken = 0;
        while woken < 3 {
            woken += LOT.notify(place, 1);
        }

        assert!(sleepers.into_iter().all(|sleeper| sleeper.join().unwrap() == Ok(WaitResult::Ok)));
        let is_over = Arc::new(AtomicBool::new(false));
        let sign = is_over.clone();
        let stopped = std::thread::spawn(move || {
            HALT.set(Some(Rc::new(move || sign.load(Ordering::Relaxed))));

            sleep(None)
        });
        is_over.store(true, Ordering::Relaxed);
        stopped.thread().unpark();
        assert_eq!(stopped.join().unwrap(), Err(Trap::Interrupt));
        with_beds(|beds| assert!(!beds.contains_key(&place)));
    }
}

use std::cell::Cell;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wasmtime::tarn::compile_late;
use wasmtime::{Collector, Config, CustomCodeMemory, Engine, Module};

use crate::late::{self, Anvil};
use crate::legacy;
use crate::memory::favour_speed;
use crate::sandbox::{CODE_START, code_file};
use crate::wire::Wire;

const STACK_LIMIT: usize = 1024 * 1024;
const STRAND_STACK: usize = 8 * 1024 * 1024;
pub const PAGE: usize = 4096;
const THREADS: usize = 16;
const TICK: Duration = Duration::from_millis(100);
const SECTION_SIZE: usize = 64;
const PARALLEL: usize = 64 * 1024;
const LATE: usize = 1024 * 1024;
const CHUNK: usize = 8 * 1024;
const SPARE: usize = 2;
const CLOCK_STACK: usize = 64 * 1024;
const EXECUTABLE: u64 = 4;
const MOST_MEMORY: i64 = 2048 * 1024;

static ENGINE: OnceLock<Engine> = OnceLock::new();
static CLOCK: OnceLock<Thread> = OnceLock::new();
static WAS_BUSY: AtomicBool = AtomicBool::new(true);
static IS_RESTING: AtomicBool = AtomicBool::new(false);

thread_local! {
    static LOADING: Cell<Option<(RawFd, usize)>> = const { Cell::new(None) };
}

#[derive(Serialize, Deserialize)]
pub struct Work(pub Vec<u8>);

pub type Outcome = Result<usize, String>;

pub struct Handed {
    pub file: OwnedFd,
    pub size: usize,
    pub board: Option<OwnedFd>,
}

struct CodePages;

fn check(is_done: bool) -> wasmtime::Result<()> {
    match is_done {
        true => Ok(()),
        false => Err(io::Error::last_os_error().into()),
    }
}

impl CustomCodeMemory for CodePages {
    fn required_alignment(&self) -> usize {
        PAGE
    }

    fn publish_executable(&self, start: *const u8, length: usize) -> wasmtime::Result<()> {
        let Some((file, at)) = LOADING.get() else {
            return Err(wasmtime::Error::msg("this code didn't come from the compiler"));
        };

        let place = start.cast_mut().cast();
        let (access, kind) = (libc::PROT_READ | libc::PROT_EXEC, libc::MAP_PRIVATE | libc::MAP_FIXED);
        let offset = CODE_START as usize + at;

        check(unsafe { libc::mmap(place, length, access, kind, file, offset as libc::off_t) } == place)
    }

    fn unpublish_executable(&self, start: *const u8, length: usize) -> wasmtime::Result<()> {
        check(unsafe { libc::mprotect(start.cast_mut().cast(), length.next_multiple_of(PAGE), libc::PROT_READ) } == 0)
    }
}

fn configure() -> Config {
    let mut config = Config::new();
    config
        .epoch_interruption(true)
        .wasm_gc(true)
        .wasm_function_references(true)
        .wasm_exceptions(true)
        .wasm_threads(true)
        .shared_memory(true)
        .wasm_tail_call(true)
        .wasm_memory64(true)
        .wasm_multi_memory(true)
        .wasm_relaxed_simd(true)
        .wasm_extended_const(true)
        .collector(Collector::Copying)
        .max_wasm_stack(STACK_LIMIT)
        .async_stack_size(STRAND_STACK)
        .memory_init_cow(false)
        .memory_may_move(false)
        .generate_address_map(false)
        .native_unwind_info(false)
        .wasm_backtrace_max_frames(None)
        .with_custom_code_memory(Some(Arc::new(CodePages)));

    config
}

pub fn engine() -> &'static Engine {
    ENGINE.get_or_init(|| {
        let engine = Engine::new(&configure()).expect("a WebAssembly engine");
        start_clock(engine.clone());

        engine
    })
}

fn peak_memory() -> i64 {
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };

    usage.ru_maxrss
}

fn start_clock(engine: Engine) {
    let tick = move || {
        loop {
            std::thread::sleep(TICK);
            engine.increment_epoch();
            if peak_memory() > MOST_MEMORY {
                unsafe { libc::_exit(1) };
            }

            if WAS_BUSY.swap(false, Ordering::SeqCst) {
                continue;
            }

            IS_RESTING.store(true, Ordering::SeqCst);
            while !WAS_BUSY.load(Ordering::SeqCst) {
                std::thread::park();
            }

            IS_RESTING.store(false, Ordering::SeqCst);
        }
    };
    let clock = std::thread::Builder::new().stack_size(CLOCK_STACK).spawn(tick);
    let _ = clock.map(|clock| CLOCK.set(clock.thread().clone()));
}

pub fn keep_time() {
    if WAS_BUSY.load(Ordering::Relaxed) {
        return;
    }

    WAS_BUSY.store(true, Ordering::SeqCst);
    if IS_RESTING.load(Ordering::SeqCst) {
        CLOCK.get().into_iter().for_each(Thread::unpark);
    }
}

pub fn compile(bytes: &[u8]) -> Result<(OwnedFd, usize), String> {
    let modern = legacy::modernise(bytes)?;

    compile_whole(modern.as_deref().unwrap_or(bytes))
}

fn make_engine(is_parallel: bool) -> Result<Engine, String> {
    Engine::new(configure().parallel_compilation(is_parallel)).map_err(|error| error.to_string())
}

fn compile_whole(bytes: &[u8]) -> Result<(OwnedFd, usize), String> {
    let engine = make_engine(bytes.len() >= PARALLEL)?;
    let image = engine.precompile_module(bytes).map_err(|error| tell(&error))?;

    seal(&image)
}

pub fn compile_in_parts(bytes: &[u8], announce: impl FnOnce(&OwnedFd, &OwnedFd, usize) + Send) -> Result<Option<Vec<u8>>, String> {
    let (engine, serial) = (make_engine(true)?, make_engine(false)?);
    Module::validate(&engine, bytes).map_err(|error| tell(&error))?;
    let anvil = Anvil::new(bytes, announce).map_err(|error| error.to_string())?;

    compile_late(&engine, &serial, bytes, CHUNK, threads().saturating_sub(SPARE).max(1), &anvil).map_err(|error| tell(&error))
}

pub fn seal(image: &[u8]) -> Result<(OwnedFd, usize), String> {
    code_file(image).map(|file| (file, image.len())).map_err(|error| error.to_string())
}

fn tell(error: &wasmtime::Error) -> String {
    let words = error.chain().map(|cause| cause.to_string()).filter(|cause| cause != "WebAssembly translation error");

    words.last().unwrap_or_default()
}

fn leave_with(wire: Wire) {
    let watch = move || {
        let _ = wire.receive::<Work>();
        unsafe { libc::_exit(0) };
    };
    let _ = std::thread::Builder::new().stack_size(CLOCK_STACK).spawn(watch);
}

pub fn run(wire: Wire) {
    favour_speed(threads());
    let Ok(work) = wire.receive::<Work>() else {
        return;
    };

    if let Ok(copy) = wire.try_clone() {
        leave_with(copy);
    }

    if work.message.0.len() >= PARALLEL {
        let _ = rayon::ThreadPoolBuilder::new().num_threads(threads()).build_global();
    }

    if let Err(reason) = answer(&wire, &work.message.0) {
        let _ = wire.send(&Outcome::Err(reason), &[]);
    }
}

fn answer(wire: &Wire, bytes: &[u8]) -> Result<(), String> {
    let modern = legacy::modernise(bytes)?;
    let bytes = modern.as_deref().unwrap_or(bytes);
    let hand_over = |size: usize, files: &[&OwnedFd]| {
        let files: Vec<RawFd> = files.iter().map(|file| file.as_raw_fd()).collect();
        let _ = wire.send(&Outcome::Ok(size), &files);
    };
    let is_big = bytes.len() >= LATE && cfg!(target_arch = "x86_64");
    let whole = match is_big {
        true => compile_in_parts(bytes, |file, board, size| hand_over(size, &[file, board]))?.map(|image| seal(&image)).transpose()?,
        false => Some(compile_whole(bytes)?),
    };
    if let Some((file, size)) = whole {
        hand_over(size, &[&file]);
    }

    Ok(())
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get().min(THREADS))
}

fn number(image: &[u8], at: usize, size: usize) -> Option<usize> {
    let bytes = image.get(at..at + size)?;

    Some(bytes.iter().rev().fold(0, |sum, byte| sum << 8 | *byte as usize))
}

pub fn code_offset(image: &[u8]) -> Option<usize> {
    let (start, count) = (number(image, 40, 8)?, number(image, 60, 2)?);
    let headers = (0..count).map(|index| start + index * SECTION_SIZE);
    let mut code = headers.filter(|header| number(image, header + 8, 8).is_some_and(|flags| flags as u64 & EXECUTABLE != 0));

    number(image, code.next()? + 24, 8)
}

struct Mapped {
    start: *mut libc::c_void,
    size: usize,
}

impl Mapped {
    fn open(file: &OwnedFd, size: usize) -> io::Result<Mapped> {
        let start = unsafe { libc::mmap(ptr::null_mut(), size, libc::PROT_READ, libc::MAP_PRIVATE, file.as_raw_fd(), CODE_START as libc::off_t) };

        match start == libc::MAP_FAILED {
            true => Err(io::Error::last_os_error()),
            false => Ok(Mapped { start, size }),
        }
    }

    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.start.cast(), self.size) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.start, self.size) };
    }
}

pub fn loading<T>(file: &OwnedFd, at: usize, image: &[u8], load: impl FnOnce() -> T) -> T {
    LOADING.set(Some((file.as_raw_fd(), at + code_offset(image).unwrap_or(0))));
    let loaded = load();
    LOADING.set(None);

    loaded
}

pub fn load(code: Handed) -> Result<Module, String> {
    let Handed { file, size, board } = code;
    if let Some(board) = board {
        return late::load(engine(), file, size, &board).map_err(|error| error.to_string());
    }

    let image = Mapped::open(&file, size).map_err(|error| error.to_string())?;
    let module = loading(&file, 0, image.bytes(), || unsafe { Module::deserialize(engine(), image.bytes()) });

    module.map_err(|error| error.to_string())
}

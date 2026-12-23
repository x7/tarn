use std::collections::{HashSet, VecDeque};
use std::io;
use std::ops::Range;
use std::os::fd::{AsRawFd, OwnedFd};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use wasmtime::tarn::{Chunk, Collector, LateCode, OpenCall, load_late};
use wasmtime::{Engine, Module};

use crate::calls::Calls;
use crate::compiler::{PAGE, code_offset, loading};
use crate::sandbox::{CODE_START, Shared, growing_code_file, shared_memory};

const HEAD: usize = 4;
const STUB: usize = 16;
const SLOT: usize = 8;
const ROOM: usize = 64 * 1024 * 1024;
const GROWTH: usize = 64;
const MOST_ROOM: usize = 1536 * 1024 * 1024;
const PATIENCE: Duration = Duration::from_millis(100);

const READY: u32 = 1;
const FAILED: u32 = 2;
const WANTED: u32 = 3;
const AHEAD: usize = 400;
const GIANT: usize = 32 * 1024;

pub struct Board {
    shared: Shared,
}

unsafe impl Sync for Board {}

impl Board {
    fn create(chunks: usize) -> io::Result<(OwnedFd, Board)> {
        let size = (chunks + 2) * 4;
        let file = shared_memory(size)?;
        let shared = Shared::map(&file, size)?;

        Ok((file, Board { shared }))
    }

    fn open(file: &OwnedFd, chunks: usize) -> io::Result<Board> {
        Shared::map(file, (chunks + 2) * 4).map(|shared| Board { shared })
    }

    fn word(&self, index: usize) -> &AtomicU32 {
        assert!(index < self.shared.words().len());

        unsafe { &*self.shared.bytes().cast::<AtomicU32>().add(index) }
    }

    fn chunk(&self, index: usize) -> &AtomicU32 {
        self.word(index + 2)
    }

    fn ring(&self) {
        self.word(0).fetch_add(1, Ordering::SeqCst);
        unsafe { libc::syscall(libc::SYS_futex, self.word(0).as_ptr(), libc::FUTEX_WAKE, i32::MAX) };
    }

    fn doze(&self, seen: u32) {
        let time = libc::timespec { tv_sec: 0, tv_nsec: PATIENCE.subsec_nanos() as libc::c_long };
        unsafe { libc::syscall(libc::SYS_futex, self.word(0).as_ptr(), libc::FUTEX_WAIT, seen, &time) };
    }

    pub fn bury(file: &OwnedFd) {
        let Ok(board) = Board::open(file, 0) else {
            return;
        };

        board.word(1).store(1, Ordering::SeqCst);
        board.ring();
    }

    fn await_chunk(&self, index: usize, function: usize) -> bool {
        let chunk = self.chunk(index);
        let _ = chunk.compare_exchange(0, WANTED + function as u32, Ordering::SeqCst, Ordering::SeqCst);
        loop {
            let seen = self.word(0).load(Ordering::SeqCst);
            match chunk.load(Ordering::SeqCst) {
                READY => return true,
                FAILED => return false,
                _ if self.word(1).load(Ordering::SeqCst) != 0 => return false,
                _ => self.doze(seen),
            }
        }
    }
}

fn whole_pages(size: usize) -> usize {
    size.next_multiple_of(PAGE)
}

struct Outline {
    functions: usize,
    chunks: usize,
    text: usize,
    board: Board,
    starts: Vec<u32>,
    queue: Mutex<Queue>,
}

struct Queue {
    taken: Vec<bool>,
    asked: Vec<bool>,
    soon: VecDeque<usize>,
    rest: usize,
}

pub struct Anvil<'a, F> {
    calls: Calls<'a>,
    file: OwnedFd,
    ground: Shared,
    room: usize,
    used: AtomicUsize,
    outline: OnceLock<Option<Outline>>,
    announce: Mutex<Option<F>>,
}

unsafe impl<F: Send> Sync for Anvil<'_, F> {}

impl<'a, F: FnOnce(&OwnedFd, &OwnedFd, usize) + Send> Anvil<'a, F> {
    pub fn new(wasm: &'a [u8], announce: F) -> io::Result<Anvil<'a, F>> {
        let room = whole_pages((wasm.len() * GROWTH + ROOM).min(MOST_ROOM));
        let (file, ground) = growing_code_file(room)?;

        Ok(Anvil {
            calls: Calls::of(wasm),
            file,
            ground,
            room,
            used: AtomicUsize::new(0),
            outline: OnceLock::new(),
            announce: Mutex::new(Some(announce)),
        })
    }

    fn write(&self, at: usize, bytes: &[u8]) {
        assert!(at + bytes.len() <= self.room);
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.ground.bytes().add(at), bytes.len()) };
    }

    fn write_words(&self, at: usize, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|word| word.to_le_bytes()).collect();
        self.write(at, &bytes);
    }

    fn claim(&self, size: usize) -> Option<usize> {
        let at = self.used.fetch_add(whole_pages(size), Ordering::SeqCst);

        (at + size <= self.room).then_some(at)
    }

    fn lay_outline(&self, mut image: Vec<u8>, starts: Vec<u32>) -> Option<Outline> {
        let (functions, chunks) = (*starts.last()? as usize, starts.len() - 1);
        let head = whole_pages((HEAD + starts.len() + chunks * 2) * 4);
        let at = self.claim(head + image.len())? + head;
        let code = code_offset(&image)?;
        for (index, stub) in image[code..].chunks_exact_mut(STUB).take(functions).enumerate() {
            let next = at + code + index * STUB + 7;
            let slot = index * SLOT;
            let distance = slot as i64 - (next + slots_size(functions)) as i64;
            stub[..3].copy_from_slice(&[0x4c, 0x8d, 0x1d]);
            stub[3..7].copy_from_slice(&(distance as i32).to_le_bytes());
            stub[7..10].copy_from_slice(&[0x41, 0xff, 0x23]);
        }

        self.write(at, &image);
        self.write_words(0, &[functions as u32, chunks as u32, at as u32, image.len() as u32]);
        self.write_words(HEAD * 4, &starts);
        let (file, board) = Board::create(chunks).ok()?;
        if let Some(announce) = self.announce.lock().unwrap().take() {
            announce(&self.file, &file, self.room);
        }

        let mut soon: VecDeque<usize> = self.calls.giants(GIANT).into_iter().map(|function| chunk_of(&starts, function)).collect();
        soon.extend(self.chunks_around(&self.calls.entrances, &starts));
        let queue = Mutex::new(Queue { taken: vec![false; chunks], asked: vec![false; chunks], soon, rest: 0 });

        Some(Outline { functions, chunks, text: at + code, board, starts, queue })
    }

    fn chunks_around(&self, functions: &[usize], starts: &[u32]) -> Vec<usize> {
        let mut chunks: Vec<usize> = self.calls.reach(functions, AHEAD).into_iter().map(|function| chunk_of(starts, function)).collect();
        let mut seen = HashSet::new();
        chunks.retain(|chunk| seen.insert(*chunk));

        chunks
    }

    fn note_wishes(&self, outline: &Outline, queue: &mut Queue) {
        for index in 0..outline.chunks {
            let state = outline.board.chunk(index).load(Ordering::Relaxed);
            let Some(function) = state.checked_sub(WANTED).filter(|_| !queue.asked[index]) else {
                continue;
            };

            queue.asked[index] = true;
            let around = self.chunks_around(&[(function as usize).min(outline.functions - 1)], &outline.starts);
            around.into_iter().rev().for_each(|chunk| queue.soon.push_front(chunk));
        }
    }

    fn lay_chunk(&self, outline: &Outline, index: usize, chunk: Chunk) -> Option<()> {
        let Chunk { mut image, entries, calls } = chunk;
        let code = code_offset(&image)?;
        let size = image.len().next_multiple_of(4);
        let at = self.claim(size + entries.len() * 4)?;
        for OpenCall { place, addend, target } in calls {
            let place = code + place as usize;
            let distance = (outline.text + target) as i64 - (at + place) as i64 + addend;
            image[place..place + 4].copy_from_slice(&(distance as i32).to_le_bytes());
        }

        self.write(at, &image);
        self.write_words(at + size, &entries);
        self.write_words(directory(outline.chunks, index), &[at as u32, image.len() as u32]);

        Some(())
    }
}

impl<F: FnOnce(&OwnedFd, &OwnedFd, usize) + Send> Collector for Anvil<'_, F> {
    fn open(&self, image: Vec<u8>, starts: Vec<u32>) {
        let _ = self.outline.set(self.lay_outline(image, starts));
    }

    fn next(&self) -> Option<usize> {
        let outline = self.outline.get()?.as_ref()?;
        let mut queue = outline.queue.lock().unwrap();
        self.note_wishes(outline, &mut queue);
        loop {
            let next = queue.soon.pop_front().or_else(|| {
                queue.rest += 1;

                Some(queue.rest - 1).filter(|index| *index < outline.chunks)
            })?;
            if !std::mem::replace(&mut queue.taken[next], true) {
                return Some(next);
            }
        }
    }

    fn add(&self, index: usize, chunk: wasmtime::Result<Chunk>) {
        let Some(outline) = self.outline.get().and_then(Option::as_ref) else {
            return;
        };

        let laid = chunk.ok().filter(|chunk| chunk.entries.len() <= outline.functions).and_then(|chunk| self.lay_chunk(outline, index, chunk));
        let state = match laid {
            Some(()) => READY,
            None => FAILED,
        };
        outline.board.chunk(index).store(state, Ordering::SeqCst);
        outline.board.ring();
    }
}

fn chunk_of(starts: &[u32], function: usize) -> usize {
    starts.partition_point(|start| *start as usize <= function) - 1
}

fn slots_size(functions: usize) -> usize {
    whole_pages(functions.max(1) * SLOT)
}

fn directory(chunks: usize, index: usize) -> usize {
    (HEAD + chunks + 1 + index * 2) * 4
}

struct Ground {
    start: *mut u8,
    size: usize,
    slots: usize,
    file: OwnedFd,
    board: Board,
    starts: Vec<u32>,
    late: OnceLock<Weak<LateCode>>,
    gate: Mutex<()>,
}

unsafe impl Send for Ground {}
unsafe impl Sync for Ground {}

static GROUNDS: RwLock<Vec<Weak<Ground>>> = RwLock::new(Vec::new());

impl Drop for Ground {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.start.cast(), self.size) };
    }
}

fn map(place: *mut u8, size: usize, access: i32, kind: i32, file: Option<(&OwnedFd, usize)>) -> io::Result<*mut u8> {
    let (file, offset) = file.map_or((-1, 0), |(file, at)| (file.as_raw_fd(), CODE_START as usize + at));
    let start = unsafe { libc::mmap(place.cast(), size, access, libc::MAP_PRIVATE | kind, file, offset as libc::off_t) };

    match start == libc::MAP_FAILED {
        true => Err(io::Error::last_os_error()),
        false => Ok(start.cast()),
    }
}

fn read_words(file: &OwnedFd, at: usize, count: usize) -> io::Result<Vec<u32>> {
    let page = at / PAGE * PAGE;
    let size = at - page + count * 4;
    let start = map(ptr::null_mut(), size, libc::PROT_READ, 0, Some((file, page)))?;
    let bytes = unsafe { std::slice::from_raw_parts(start.add(at - page), count * 4) };
    let words = bytes.chunks_exact(4).map(|word| u32::from_le_bytes([word[0], word[1], word[2], word[3]])).collect();
    unsafe { libc::munmap(start.cast(), size) };

    Ok(words)
}

impl Ground {
    fn slot(&self, index: usize) -> &AtomicU64 {
        assert!(index * SLOT < self.slots);

        unsafe { &*self.start.cast::<AtomicU64>().add(index) }
    }

    fn show(&self, at: usize, size: usize) -> io::Result<NonNull<[u8]>> {
        if at + size > self.size - self.slots {
            return Err(io::ErrorKind::InvalidData.into());
        }

        let place = map(unsafe { self.start.add(self.slots + at) }, size, libc::PROT_READ, libc::MAP_FIXED, Some((&self.file, at)))?;

        NonNull::new(ptr::slice_from_raw_parts_mut(place, size)).ok_or(io::ErrorKind::InvalidData.into())
    }

    fn fetch(&self, engine: &Engine, chunk: usize) -> Option<()> {
        let late = self.late.get()?.upgrade()?;
        let place = read_words(&self.file, directory(self.starts.len() - 1, chunk), 2).ok()?;
        let (at, size) = (place[0] as usize, place[1] as usize);
        let functions = self.starts[chunk] as usize..self.starts[chunk + 1] as usize;
        let entries = read_words(&self.file, at + size.next_multiple_of(4), functions.len()).ok()?;
        let image = self.show(at, size).ok()?;
        let text = loading(&self.file, at, unsafe { image.as_ref() }, || unsafe { late.add(engine, chunk, image) }).ok()?;
        for (index, entry) in functions.zip(entries) {
            self.slot(index).store((text + entry as usize) as u64, Ordering::Release);
        }

        Some(())
    }

    fn need(&self, function: usize) -> Option<u64> {
        let chunk = chunk_of(&self.starts, function);
        if !self.board.await_chunk(chunk, function) {
            return None;
        }

        let _gate = self.gate.lock().unwrap();
        let entry = self.slot(function);
        if entry.load(Ordering::Acquire) == resolver() {
            self.fetch(crate::compiler::engine(), chunk)?;
        }

        Some(entry.load(Ordering::Acquire))
    }
}

#[cfg(target_arch = "x86_64")]
std::arch::global_asm!(
    ".globl tarn_resolve",
    ".hidden tarn_resolve",
    ".type tarn_resolve, @function",
    "tarn_resolve:",
    "push rbp",
    "mov rbp, rsp",
    "push rdi",
    "push rsi",
    "push rdx",
    "push rcx",
    "push r8",
    "push r9",
    "push rax",
    "push r10",
    "sub rsp, 128",
    "movups [rsp], xmm0",
    "movups [rsp + 16], xmm1",
    "movups [rsp + 32], xmm2",
    "movups [rsp + 48], xmm3",
    "movups [rsp + 64], xmm4",
    "movups [rsp + 80], xmm5",
    "movups [rsp + 96], xmm6",
    "movups [rsp + 112], xmm7",
    "mov rdi, r11",
    "call {need}",
    "mov r11, rax",
    "movups xmm0, [rsp]",
    "movups xmm1, [rsp + 16]",
    "movups xmm2, [rsp + 32]",
    "movups xmm3, [rsp + 48]",
    "movups xmm4, [rsp + 64]",
    "movups xmm5, [rsp + 80]",
    "movups xmm6, [rsp + 96]",
    "movups xmm7, [rsp + 112]",
    "add rsp, 128",
    "pop r10",
    "pop rax",
    "pop r9",
    "pop r8",
    "pop rcx",
    "pop rdx",
    "pop rsi",
    "pop rdi",
    "pop rbp",
    "jmp r11",
    ".size tarn_resolve, . - tarn_resolve",
    need = sym need,
);

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn tarn_resolve();
}

#[cfg(target_arch = "x86_64")]
fn resolver() -> u64 {
    tarn_resolve as *const () as u64
}

#[cfg(not(target_arch = "x86_64"))]
fn resolver() -> u64 {
    0
}

extern "C" fn need(slot: usize) -> u64 {
    let find = |ground: Arc<Ground>| {
        let distance = slot.checked_sub(ground.start as usize).filter(|distance| *distance < ground.slots)?;

        Some((ground, distance / SLOT))
    };
    let found = GROUNDS.read().unwrap().iter().filter_map(Weak::upgrade).find_map(find);
    let entry = found.and_then(|(ground, function)| ground.need(function));

    entry.unwrap_or_else(|| {
        eprintln!("a part of this page's code could not be compiled");
        unsafe { libc::_exit(1) }
    })
}

pub fn load(engine: &Engine, file: OwnedFd, size: usize, board: &OwnedFd) -> wasmtime::Result<Module> {
    let head = read_words(&file, 0, HEAD)?;
    let [functions, chunks, at, length] = [0, 1, 2, 3].map(|index| head[index] as usize);
    let starts = read_words(&file, HEAD * 4, chunks + 1)?;
    let board = Board::open(board, chunks)?;
    let slots = slots_size(functions);
    let size = slots + whole_pages(size);
    let hidden = libc::MAP_ANONYMOUS | libc::MAP_NORESERVE;
    let start = map(ptr::null_mut(), size, libc::PROT_NONE, hidden, None)?;
    let ground = Arc::new(Ground { start, size, slots, file, board, starts, late: OnceLock::new(), gate: Mutex::new(()) });
    map(start, slots, libc::PROT_READ | libc::PROT_WRITE, hidden | libc::MAP_FIXED, None)?;
    (0..functions).for_each(|index| ground.slot(index).store(resolver(), Ordering::Relaxed));

    let image = ground.show(at, length)?;
    let range: Range<usize> = start as usize + slots..start as usize + size;
    let loaded = loading(&ground.file, at, unsafe { image.as_ref() }, || unsafe { load_late(engine, image, range, chunks, ground.clone()) });
    let (module, late) = loaded?;
    let _ = ground.late.set(Arc::downgrade(&late));
    let mut grounds = GROUNDS.write().unwrap();
    grounds.retain(|ground| ground.strong_count() > 0);
    grounds.push(Arc::downgrade(&ground));

    Ok(module)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::sync::mpsc::channel;

    use wasmtime::{Global, GlobalType, Instance, Mutability, Store, Val, ValType};

    use super::*;
    use crate::compiler::{Handed, compile_in_parts, engine, load as load_code, seal};

    const LINKS: usize = 400;
    const PIECES: usize = 300;

    fn chain() -> Vec<u8> {
        let mut text = "(module (import \"\" \"\" (global $place i32)) (memory 1) (tag $oops (param i32)) (type $pair (struct (field i32) (field anyref)))
            (type $link (func (param i32 v128 f64 (ref null $pair)) (result i32)))
            (table funcref (elem $f0 $f200 $trap))
            (global $made (ref $pair) (struct.new $pair (i32.const 7) (ref.null any)))
            (func $trap (param i32 v128 f64 (ref null $pair)) (result i32) (i32.div_u (local.get 0) (i32.const 0)))
            (func (export \"run\") (param i32 i32) (result i32)
              (block $caught (result i32)
                (try_table (result i32) (catch $oops $caught)
                  (call_indirect (type $link) (local.get 1) (v128.const i32x4 1 2 3 4) (f64.const 0.5)
                    (struct.new $pair (i32.const 5) (global.get $made)) (local.get 0))))
              (i32.add (i32.load8_u (global.get $place))))"
            .to_string();
        for index in 0..PIECES {
            let _ = write!(text, "(data (global.get $place) \"\\{:02x}\") (global (ref $pair) (struct.new $pair (i32.const {index}) (global.get $made)))", index % 256);
        }

        for index in 0..LINKS {
            let work = "(local.set 0 (i32.add (local.get 0) (i32x4.extract_lane 3 (local.get 1))))".repeat(30);
            let trash = "(drop (struct.new $pair (i32.const 1) (ref.null any)))".repeat(4);
            let next = match index + 1 == LINKS {
                true => "(throw $oops (i32.add (local.get 0) (struct.get $pair 0 (local.get 3))))".to_string(),
                false => format!("(call $f{} (local.get 0) (local.get 1) (f64.add (local.get 2) (f64.const 1)) (local.get 3))", index + 1),
            };
            let _ = write!(text, "(func $f{index} (type $link) {work} {trash} {next})");
        }

        wat::parse_str(text + ")").unwrap()
    }

    fn call(module: &Module, place: i32) -> wasmtime::Result<i32> {
        let mut store = Store::new(engine(), ());
        store.set_epoch_deadline(1 << 40);
        let place_of_data = Global::new(&mut store, GlobalType::new(ValType::I32, Mutability::Const), Val::I32(9))?;
        let instance = Instance::new(&mut store, module, &[place_of_data.into()])?;
        let run = instance.get_typed_func::<(i32, i32), i32>(&mut store, "run")?;

        run.call(&mut store, (place, 100))
    }

    #[test]
    fn functions_arrive_while_a_module_runs() {
        let wasm = chain();
        let (sender, receiver) = channel();
        let work = std::thread::spawn(move || {
            let announce = |file: &OwnedFd, board: &OwnedFd, size: usize| {
                let _ = sender.send(Handed { file: file.try_clone().unwrap(), size, board: Some(board.try_clone().unwrap()) });
            };

            seal(&compile_in_parts(&wasm, announce).unwrap().unwrap()).unwrap()
        });
        let code = receiver.recv().unwrap();
        let module = load_code(code).unwrap();
        let expected = |links: usize| 100 + 120 * links as i32 + 5 + (PIECES as i32 - 1) % 256;
        assert_eq!(call(&module, 0).unwrap(), expected(LINKS));
        assert_eq!(call(&module, 1).unwrap(), expected(LINKS - 200));
        assert!(call(&module, 2).unwrap_err().to_string().contains("divide by zero"));

        let (file, size) = work.join().unwrap();
        let whole = load_code(Handed { file, size, board: None }).unwrap();
        drop(module);
        assert_eq!(call(&whole, 0).unwrap(), expected(LINKS));
    }

    #[test]
    fn nobody_waits_for_a_lost_compiler() {
        let (file, board) = Board::create(3).unwrap();
        board.chunk(1).store(READY, Ordering::SeqCst);
        std::thread::scope(|scope| {
            let waiter = scope.spawn(|| board.await_chunk(2, 40));
            while board.chunk(2).load(Ordering::SeqCst) != WANTED + 40 {
                std::thread::yield_now();
            }

            Board::bury(&file);
            assert!(!waiter.join().unwrap());
        });
        assert!(board.await_chunk(1, 0));
    }

    #[test]
    fn invalid_modules_are_never_announced() {
        let wasm = wat::parse_str("(module (func (result i32) (i32.const 1)) (func (i32.const 1)))").unwrap();
        let answer = compile_in_parts(&wasm, |_, _, _| panic!("this module isn't valid"));

        assert!(answer.is_err());
    }
}

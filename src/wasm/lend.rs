use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ring::rand::{SecureRandom, SystemRandom};
use rquickjs::{Class, Ctx, Object, Value, qjs};

use super::code::Compiled;
use super::{Room, Shared};
use crate::natives::define;
use crate::parking::Hold;

const SHELF_LENGTH: usize = 1024;
const PATIENCE: Duration = Duration::from_secs(300);

#[derive(Clone)]
enum Part {
    Code(Compiled),
    Block(Hold),
}

struct Loan {
    name: String,
    part: Part,
    since: Instant,
}

static SHELF: Mutex<VecDeque<Loan>> = Mutex::new(VecDeque::new());

fn shelf() -> MutexGuard<'static, VecDeque<Loan>> {
    SHELF.lock().unwrap_or_else(|shelf| shelf.into_inner())
}

fn is_same(one: &Part, other: &Part) -> bool {
    matches!((one, other), (Part::Code(one), Part::Code(other)) if Arc::ptr_eq(&one.0, &other.0))
}

fn put(part: Part) -> String {
    if let Some(loan) = shelf().iter().find(|loan| is_same(&loan.part, &part)) {
        return loan.name.clone();
    }

    let mut seed = [0; 16];
    let _ = SystemRandom::new().fill(&mut seed);
    let name = u128::from_ne_bytes(seed).to_string();
    let mut shelf = shelf();
    shelf.retain(|loan| matches!(loan.part, Part::Code(_)) || loan.since.elapsed() < PATIENCE);
    shelf.push_back(Loan { name: name.clone(), part, since: Instant::now() });
    if shelf.len() > SHELF_LENGTH {
        shelf.pop_front();
    }

    name
}

fn take(name: &str) -> Option<Part> {
    let mut shelf = shelf();
    let at = shelf.iter().position(|loan| loan.name == name)?;
    let part = shelf[at].part.clone();
    if matches!(part, Part::Block(_)) {
        shelf.remove(at);
    }

    Some(part)
}

fn lend_code(code: Class<Compiled>) -> String {
    put(Part::Code(code.borrow().clone()))
}

fn borrow_code<'js>(ctx: Ctx<'js>, name: String) -> rquickjs::Result<Option<Class<'js, Compiled>>> {
    match take(&name) {
        Some(Part::Code(code)) => Class::instance(ctx, code).map(Some),
        _ => Ok(None),
    }
}

fn lend_memory(shared: Shared, at: usize) -> Option<String> {
    let room = shared.borrow();
    let hold = room.memories.borrow().items.get(at)?.hold()?;

    Some(put(Part::Block(hold)))
}

fn borrow_memory(shared: Shared, name: String) -> Option<usize> {
    let Some(Part::Block(hold)) = take(&name) else {
        return None;
    };

    let room: &Room = &shared.borrow();

    hold.memory().map(|memory| room.hold_shared(memory))
}

fn lend_buffer(buffer: Value) -> Option<String> {
    let mut size = 0;
    let start = unsafe { qjs::JS_GetArrayBuffer(buffer.ctx().as_raw().as_ptr(), &mut size, buffer.as_raw()) };

    Hold::on(start as usize).map(|hold| put(Part::Block(hold)))
}

fn borrow_buffer<'js>(ctx: Ctx<'js>, name: String, size: u32) -> rquickjs::Result<Option<Value<'js>>> {
    let Some(Part::Block(hold)) = take(&name).filter(|part| matches!(part, Part::Block(hold) if hold.size() >= size as usize)) else {
        return Ok(None);
    };

    let start = hold.start() as *mut u8;
    let made = unsafe { qjs::JS_NewArrayBuffer(ctx.as_raw().as_ptr(), start, size as _, 0, None, std::ptr::null_mut(), true) };

    match unsafe { qjs::JS_IsException(made) } {
        true => Err(rquickjs::Error::Exception),
        false => Ok(Some(unsafe { Value::from_raw(ctx, made) })),
    }
}

pub fn define_lend(native: &Object) {
    define(native, "wasmLend", lend_code);
    define(native, "wasmBorrow", borrow_code);
    define(native, "wasmLendMemory", lend_memory);
    define(native, "wasmBorrowMemory", borrow_memory);
    define(native, "lendBuffer", lend_buffer);
    define(native, "borrowBuffer", borrow_buffer);
}

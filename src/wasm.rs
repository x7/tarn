use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::ffi::{CString, c_int, c_void};
use std::mem::MaybeUninit;
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::class::{JsClass, Readable, Trace, Tracer};
use rquickjs::function::Constructor;
use rquickjs::{Class, Ctx, Function, IntoJs, JsLifetime, Object, Value, qjs};
use smallvec::SmallVec;
use wasmtime::tarn::{address, growths};
use wasmtime::{
    AsContextMut, Caller, Error, Extern, ExternType, Func, FuncType, Global, GlobalType, Instance, ResourceLimiter, RootScope,
    Store, StoreContextMut, Table, Tag, ThrownException, Trap, UpdateDeadline, Val, ValRaw, ValType,
};

use crate::compiler::{engine, keep_time};
use crate::natives::define;
use crate::parking;

mod code;
mod items;
mod lend;
mod refs;
mod strand;

use code::Compiled;
pub use code::Delivery;
use items::Span;
use refs::Refs;
use strand::Strands;

const MEMORY_LIMIT: usize = 1024 * 1024 * 1024;
const MEMORY_STEP: usize = 32 * 1024 * 1024;
const PAGE: usize = 4096;
const FEW: usize = 8;
const MOST_SAMPLES: usize = 1024;
const GUESS_AGE: Duration = Duration::from_secs(1);
const TABLE_LIMIT: usize = 10_000_000;
const ITEM_LIMIT: usize = 100_000;

thread_local! {
    static ROUTINES: RefCell<HashMap<usize, (usize, usize)>> = RefCell::default();
}

pub type Halt = Rc<dyn Fn() -> bool>;
type Place = (usize, usize);
type Desktop<'a> = StoreContextMut<'a, Desk>;
type Slots = SmallVec<[ValRaw; 8]>;

unsafe extern "C" {
    fn JS_PinArrayBuffer(buffer: qjs::JSValue);
    fn JS_CallOwnArgs(ctx: *mut qjs::JSContext, run: qjs::JSValue, count: c_int, args: *mut qjs::JSValue) -> qjs::JSValue;
}

#[derive(Debug)]
struct Thrown;

impl std::fmt::Display for Thrown {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("a script error")
    }
}

impl std::error::Error for Thrown {}

#[derive(Default)]
pub struct Budget {
    spent: Cell<usize>,
    tidied: Cell<usize>,
    rooms: RefCell<Vec<*const c_void>>,
    guess: Cell<Option<(Instant, usize)>>,
    owns_shared: bool,
}

impl Budget {
    pub fn for_page() -> Budget {
        Budget { owns_shared: true, ..Budget::default() }
    }

    pub fn end(&self) {
        let rooms = self.rooms.borrow().clone();
        rooms.into_iter().for_each(|room| unsafe { &*room.cast::<Room>() }.end_strands());
    }

    pub fn spent(&self) -> usize {
        let shared = match self.owns_shared {
            true => parking::shared_bytes(),
            false => 0,
        };

        self.spent.get() + shared
    }

    pub fn in_use(&self) -> usize {
        let spent = self.spent();
        if spent == 0 {
            return 0;
        }

        if let Some((_, guess)) = self.guess.get().filter(|(at, _)| at.elapsed() < GUESS_AGE) {
            return guess;
        }

        let (mut seen, mut used) = (0, 0);
        let mut look = |bytes: &[u8]| {
            seen += bytes.len();
            used += used_bytes(bytes);
        };
        for room in self.rooms.borrow().iter() {
            unsafe { &*room.cast::<Room>() }.spans().into_iter().for_each(&mut look);
        }

        if self.owns_shared {
            parking::each_shared(&mut look);
        }

        let guess = used + spent.saturating_sub(seen);
        self.guess.set(Some((Instant::now(), guess)));

        guess
    }
}

fn used_bytes(bytes: &[u8]) -> usize {
    let pages = bytes.len() / PAGE;
    let step = pages.div_ceil(MOST_SAMPLES).max(1);
    let is_used = |at: &usize| bytes[at * PAGE..][..PAGE].iter().any(|byte| *byte != 0);
    let samples = (0..pages).step_by(step);

    samples.filter(is_used).count() * step * PAGE
}

pub struct Desk {
    room: *const c_void,
    bytes: usize,
    budget: Rc<Budget>,
    halt: Halt,
}

unsafe impl Send for Desk {}

impl Drop for Desk {
    fn drop(&mut self) {
        self.budget.spent.set(self.budget.spent.get() - self.bytes);
    }
}

impl ResourceLimiter for Desk {
    fn memory_growing(&mut self, current: usize, desired: usize, maximum: Option<usize>) -> wasmtime::Result<bool> {
        if maximum.is_some_and(|maximum| desired > maximum) {
            return Ok(false);
        }

        let more = desired - current;
        let total = self.budget.spent.get() + more;
        if total > MEMORY_LIMIT {
            return Ok(false);
        }

        self.bytes += more;
        self.budget.spent.set(total);

        Ok(true)
    }

    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> wasmtime::Result<bool> {
        Ok(desired <= TABLE_LIMIT)
    }

    fn instances(&self) -> usize {
        ITEM_LIMIT
    }

    fn tables(&self) -> usize {
        ITEM_LIMIT
    }

    fn memories(&self) -> usize {
        ITEM_LIMIT
    }
}

struct Shop {
    store: UnsafeCell<Store<Desk>>,
    callers: RefCell<Vec<*mut c_void>>,
}

impl Shop {
    fn new(budget: Rc<Budget>, halt: Halt) -> Shop {
        let mut store = Store::new(engine(), Desk { room: ptr::null(), bytes: 0, budget, halt });
        store.limiter(|desk| desk);
        store.set_epoch_deadline(1);
        store.epoch_deadline_callback(|hook| {
            keep_time();

            Ok(match (hook.data().halt)() {
                true => UpdateDeadline::Interrupt,
                false => UpdateDeadline::Continue(1),
            })
        });

        Shop { store: UnsafeCell::new(store), callers: RefCell::default() }
    }

    fn store(&self) -> Desktop<'_> {
        let caller = self.callers.borrow().last().copied();

        match caller {
            Some(caller) => unsafe { &mut *caller.cast::<Caller<'_, Desk>>() }.as_context_mut(),
            None => unsafe { &mut *self.store.get() }.as_context_mut(),
        }
    }

    fn is_idle(&self) -> bool {
        self.callers.borrow().is_empty()
    }
}

struct Shelf<T> {
    items: Vec<T>,
    places: HashMap<Place, usize>,
}

impl<T> Default for Shelf<T> {
    fn default() -> Self {
        Shelf { items: Vec::new(), places: HashMap::new() }
    }
}

impl<T> Shelf<T> {
    fn place(&mut self, place: Place, item: impl FnOnce() -> T) -> usize {
        *self.places.entry(place).or_insert_with(|| {
            self.items.push(item());

            self.items.len() - 1
        })
    }
}

#[derive(Clone, Copy)]
enum Number {
    Whole,
    Long,
    Single,
    Double,
}

impl Number {
    fn of(ty: &ValType) -> Option<Number> {
        Some(match ty {
            ValType::I32 => Number::Whole,
            ValType::I64 => Number::Long,
            ValType::F32 => Number::Single,
            ValType::F64 => Number::Double,
            _ => return None,
        })
    }
}

struct Signature {
    ty: FuncType,
    takes: SmallVec<[Number; 8]>,
    gives: SmallVec<[Number; 2]>,
    params: Vec<ValType>,
    results: Vec<ValType>,
    is_plain: bool,
    is_small: bool,
    is_barred: bool,
}

impl Signature {
    fn of(ty: FuncType) -> Rc<Signature> {
        let (params, results): (Vec<_>, Vec<_>) = (ty.params().collect(), ty.results().collect());
        let is_barred = |ty: &ValType| matches!(ty, ValType::V128) || ty.as_ref().is_some_and(|ty| refs::is_exception(ty.heap_type()));
        let (takes, gives): (SmallVec<_>, SmallVec<_>) = (params.iter().filter_map(Number::of).collect(), results.iter().filter_map(Number::of).collect());
        let is_plain = takes.len() == params.len() && gives.len() == results.len();
        let is_barred = params.iter().chain(&results).any(is_barred);
        let is_small = is_plain && params.len() <= FEW && results.len() < 2;

        Rc::new(Signature { ty, takes, gives, params, results, is_plain, is_small, is_barred })
    }

    fn slots(&self) -> Slots {
        SmallVec::from_elem(ValRaw::i64(0), self.params.len().max(self.results.len()))
    }

    fn blanks(&self) -> Vec<Val> {
        self.results.iter().map(|_| Val::I32(0)).collect()
    }
}

struct Door {
    room: *const c_void,
    at: usize,
    func: Func,
    ty: Rc<Signature>,
}

struct Routine<'js> {
    func: Func,
    ty: Rc<Signature>,
    _door: Option<Box<Door>>,
    value: Value<'js>,
}

struct Import<'js> {
    run: Value<'js>,
    is_awaited: bool,
}

#[derive(Clone)]
struct Tools<'js> {
    raise: Function<'js>,
    list: Function<'js>,
    wrap: Function<'js>,
    open: Function<'js>,
}

pub struct Room<'js> {
    shop: Rc<Shop>,
    context: NonNull<qjs::JSContext>,
    me: Cell<qjs::JSValue>,
    budget: Rc<Budget>,
    tools: Tools<'js>,
    imported: RefCell<Vec<Import<'js>>>,
    strands: Strands<'js>,
    growths: Cell<u64>,
    routines: RefCell<Shelf<Routine<'js>>>,
    routine_objects: RefCell<HashMap<usize, usize>>,
    memories: RefCell<Shelf<Span<'js>>>,
    tables: RefCell<Shelf<Table>>,
    globals: RefCell<Shelf<Global>>,
    tags: RefCell<Shelf<Tag>>,
    refs: Refs<'js>,
}

impl Drop for Room<'_> {
    fn drop(&mut self) {
        self.end_strands();
        let own = ptr::from_ref(self) as usize;
        self.budget.rooms.borrow_mut().retain(|room| *room as usize != own);
        let objects = self.routine_objects.borrow();
        let _ = ROUTINES.try_with(|routines| {
            let mut routines = routines.borrow_mut();
            for address in objects.keys().filter(|address| routines.get(address).is_some_and(|(room, _)| *room == own)).copied().collect::<Vec<_>>() {
                routines.remove(&address);
            }
        });
    }
}

unsafe impl<'js> JsLifetime<'js> for Room<'js> {
    type Changed<'to> = Room<'to>;
}

impl<'js> Trace<'js> for Room<'js> {
    fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        [&self.tools.raise, &self.tools.list, &self.tools.wrap, &self.tools.open].into_iter().for_each(|tool| tool.trace(tracer));
        self.imported.try_borrow().iter().for_each(|list| list.iter().for_each(|import| import.run.trace(tracer)));
        self.routines.try_borrow().iter().for_each(|shelf| shelf.items.iter().for_each(|item| item.value.trace(tracer)));
        self.refs.trace(tracer);
        self.memories.try_borrow().iter().for_each(|shelf| shelf.items.iter().for_each(|span| span.trace(tracer)));
    }
}

impl<'js> JsClass<'js> for Room<'js> {
    const NAME: &'static str = "WebAssemblyRoom";
    type Mutable = Readable;

    fn constructor(_ctx: &Ctx<'js>) -> rquickjs::Result<Option<Constructor<'js>>> {
        Ok(None)
    }
}

fn trap_text(trap: Trap) -> &'static str {
    match trap {
        Trap::UnreachableCodeReached => "unreachable",
        Trap::MemoryOutOfBounds => "memory access out of bounds",
        Trap::HeapMisaligned => "operation does not support unaligned accesses",
        Trap::TableOutOfBounds => "table index is out of bounds",
        Trap::IndirectCallToNull | Trap::BadSignature => "null function or function signature mismatch",
        Trap::IntegerDivisionByZero => "divide by zero",
        Trap::IntegerOverflow => "divide result unrepresentable",
        Trap::BadConversionToInteger => "float unrepresentable in integer range",
        Trap::StackOverflow => "Maximum call stack size exceeded",
        Trap::AtomicWaitNonSharedMemory => "Atomics.wait cannot be called in this context",
        Trap::NullReference => "dereferencing a null pointer",
        Trap::ArrayOutOfBounds => "array element access out of bounds",
        Trap::AllocationTooLarge => "requested new array is too large",
        Trap::CastFailure => "illegal cast",
        _ => "out of memory",
    }
}

unsafe extern "C" fn call_routine(
    ctx: *mut qjs::JSContext,
    _this: qjs::JSValue,
    count: c_int,
    args: *mut qjs::JSValue,
    _magic: c_int,
    data: *mut qjs::JSValue,
) -> qjs::JSValue {
    let args = match count {
        0 => &[],
        _ => unsafe { std::slice::from_raw_parts(args, count as usize) },
    };
    let door = unsafe { &*(qjs::JS_VALUE_GET_FLOAT64(*data.add(1)).to_bits() as *const Door) };
    let room = unsafe { &*door.room.cast::<Room>() };
    keep_time();
    if door.ty.is_small {
        return room.call_small(ctx, door, args);
    }

    let ctx = unsafe { Ctx::from_raw(NonNull::new_unchecked(ctx)) };
    let answer = match door.ty.is_plain {
        true => room.call_plain(&ctx, door.func, &door.ty, args),
        false => room.call(&ctx, door.at, args),
    };

    answer.unwrap_or(qjs::JS_EXCEPTION)
}

fn hand_over<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> qjs::JSValue {
    unsafe { qjs::JS_DupValue(ctx.as_raw().as_ptr(), value.as_raw()) }
}

fn free_value(ctx: *mut qjs::JSContext, value: qjs::JSValue) {
    if unsafe { qjs::JS_VALUE_GET_TAG(value) } < 0 {
        unsafe { qjs::JS_FreeValue(ctx, value) };
    }
}

fn number_to_wasm(ctx: &Ctx, kind: Number, value: qjs::JSValue) -> rquickjs::Result<ValRaw> {
    let bits = number_bits(ctx.as_raw().as_ptr(), kind, value).ok_or(rquickjs::Error::Exception)?;

    Ok(ValRaw::i64(bits as i64))
}

#[inline(always)]
fn number_bits(ctx: *mut qjs::JSContext, kind: Number, value: qjs::JSValue) -> Option<u64> {
    let tag = unsafe { qjs::JS_VALUE_GET_NORM_TAG(value) };
    if tag == qjs::JS_TAG_INT {
        let whole = unsafe { qjs::JS_VALUE_GET_INT(value) };
        match kind {
            Number::Whole => return Some(whole as u32 as u64),
            Number::Single => return Some((whole as f32).to_bits() as u64),
            Number::Double => return Some((whole as f64).to_bits()),
            Number::Long => {}
        }
    }

    if tag == qjs::JS_TAG_FLOAT64 {
        let real = unsafe { qjs::JS_VALUE_GET_FLOAT64(value) };
        match kind {
            Number::Single => return Some((real as f32).to_bits() as u64),
            Number::Double => return Some(real.to_bits()),
            Number::Whole | Number::Long => {}
        }
    }

    convert_number(ctx, kind, value)
}

#[inline(never)]
fn convert_number(raw: *mut qjs::JSContext, kind: Number, value: qjs::JSValue) -> Option<u64> {
    let (mut whole, mut long, mut real) = (0, 0, 0.0);
    let code = unsafe {
        match kind {
            Number::Whole => qjs::JS_ToInt32(raw, &mut whole, value),
            Number::Long => qjs::JS_ToBigInt64(raw, &mut long, value),
            _ => qjs::JS_ToFloat64(raw, &mut real, value),
        }
    };
    if code < 0 {
        return None;
    }

    Some(match kind {
        Number::Whole => whole as u32 as u64,
        Number::Long => long as u64,
        Number::Single => (real as f32).to_bits() as u64,
        Number::Double => real.to_bits(),
    })
}

#[inline(always)]
fn number_from(ctx: *mut qjs::JSContext, kind: Number, value: &ValRaw) -> qjs::JSValue {
    match kind {
        Number::Whole => qjs::JS_MKVAL(qjs::JS_TAG_INT, value.get_i32()),
        Number::Long => unsafe { qjs::JS_NewBigInt64(ctx, value.get_i64()) },
        Number::Single => qjs::JS_NewFloat64(f32::from_bits(value.get_f32()) as f64),
        Number::Double => qjs::JS_NewFloat64(f64::from_bits(value.get_f64())),
    }
}

fn number_from_wasm(ctx: &Ctx, kind: Number, value: ValRaw) -> qjs::JSValue {
    number_from(ctx.as_raw().as_ptr(), kind, &value)
}

impl<'js> Room<'js> {
    fn open(ctx: Ctx<'js>, halt: Halt, budget: Rc<Budget>, tools: Tools<'js>) -> rquickjs::Result<Class<'js, Room<'js>>> {
        let room = Room {
            shop: Rc::new(Shop::new(budget.clone(), halt)),
            context: ctx.as_raw(),
            me: Cell::new(qjs::JS_UNDEFINED),
            budget,
            tools,
            imported: RefCell::default(),
            strands: Strands::default(),
            growths: Cell::new(0),
            routines: RefCell::default(),
            routine_objects: RefCell::default(),
            memories: RefCell::default(),
            tables: RefCell::default(),
            globals: RefCell::default(),
            tags: RefCell::default(),
            refs: Refs::default(),
        };
        let object = Class::instance(ctx, room)?;
        let held = object.borrow();
        held.me.set(object.as_raw());
        let address: *const Room = &*held;
        held.shop.store().data_mut().room = address.cast();
        held.budget.rooms.borrow_mut().push(address.cast());
        held.keep_faces();
        drop(held);

        Ok(object)
    }

    fn my_value(&self, ctx: &Ctx<'js>) -> Value<'js> {
        unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), self.me.get())) }
    }

    fn scope(&self) -> RootScope<Desktop<'_>> {
        RootScope::new(self.shop.store())
    }

    fn throw<T>(&self, ctx: &Ctx<'js>, kind: &str, text: &str) -> rquickjs::Result<T> {
        let error: Value = self.tools.raise.call((kind, text))?;

        Err(ctx.throw(error))
    }

    fn fail<T>(&self, ctx: &Ctx<'js>, error: Error) -> rquickjs::Result<T> {
        if error.is::<Thrown>() || self.is_ending() {
            return Err(rquickjs::Error::Exception);
        }

        if error.is::<ThrownException>() {
            return self.throw_caught(ctx);
        }

        match error.downcast_ref::<Trap>().copied() {
            Some(Trap::Interrupt) => self.stop(ctx),
            Some(Trap::StackOverflow) => self.throw(ctx, "RangeError", trap_text(Trap::StackOverflow)),
            Some(trap) => self.throw(ctx, "RuntimeError", trap_text(trap)),
            None => self.throw(ctx, "RuntimeError", &error.to_string()),
        }
    }

    fn stop<T>(&self, ctx: &Ctx<'js>) -> rquickjs::Result<T> {
        let raw = ctx.as_raw().as_ptr();
        unsafe {
            qjs::JS_ThrowInternalError(raw, c"interrupted".as_ptr());
            let error = qjs::JS_GetException(raw);
            qjs::JS_SetUncatchableError(raw, error);
            qjs::JS_Throw(raw, error);
        }

        Err(rquickjs::Error::Exception)
    }

    fn into_wasm(&self, ctx: &Ctx<'js>, ty: &ValType, value: &Value<'js>) -> rquickjs::Result<Val> {
        match ty {
            ValType::V128 => self.throw(ctx, "TypeError", "a v128 value can't be passed to or from a script"),
            ValType::Ref(ty) => self.ref_into_wasm(ctx, ty, value),
            ValType::I32 => Ok(Val::I32(number_to_wasm(ctx, Number::Whole, value.as_raw())?.get_i32())),
            ValType::I64 => Ok(Val::I64(number_to_wasm(ctx, Number::Long, value.as_raw())?.get_i64())),
            ValType::F32 => Ok(Val::F32(number_to_wasm(ctx, Number::Single, value.as_raw())?.get_f32())),
            ValType::F64 => Ok(Val::F64(number_to_wasm(ctx, Number::Double, value.as_raw())?.get_f64())),
        }
    }

    fn from_wasm(&self, ctx: &Ctx<'js>, value: &Val) -> rquickjs::Result<Value<'js>> {
        let raw = match value {
            Val::I32(number) => qjs::JS_MKVAL(qjs::JS_TAG_INT, *number),
            Val::I64(number) => unsafe { qjs::JS_NewBigInt64(ctx.as_raw().as_ptr(), *number) },
            Val::F32(bits) => qjs::JS_NewFloat64(f32::from_bits(*bits) as f64),
            Val::F64(bits) => qjs::JS_NewFloat64(f64::from_bits(*bits)),
            Val::FuncRef(func) => return self.routine_value(ctx, *func),
            Val::ExternRef(None) | Val::AnyRef(None) => qjs::JS_NULL,
            Val::ExternRef(Some(reference)) => return self.extern_value(ctx, reference),
            Val::AnyRef(Some(reference)) => return self.any_value(ctx, reference),
            _ => return self.throw(ctx, "TypeError", "this value can't be passed to or from a script"),
        };

        Ok(unsafe { Value::from_raw(ctx.clone(), raw) })
    }

    fn routine_at(&self, value: &Value<'js>) -> Option<usize> {
        let address = object_address(value)?;

        self.routine_objects.borrow().get(&address).copied()
    }

    fn known_function(&self, value: &Value<'js>) -> Option<Func> {
        if let Some(at) = self.routine_at(value) {
            return Some(self.routines.borrow().items[at].func);
        }

        let object = object_address(value)?;
        let (room, at) = ROUTINES.with_borrow(|routines| routines.get(&object).copied())?;
        let ty = unsafe { &*(room as *const Room) }.routines.borrow().items[at].ty.clone();
        let func = self.host_function(&ty.ty, value.clone(), false);
        let place = address(&func.into(), self.shop.store());
        let at = self.routines.borrow_mut().place(place, || Routine { func, ty, _door: None, value: value.clone() });
        self.routine_objects.borrow_mut().insert(object, at);

        Some(func)
    }

    fn routine_value(&self, ctx: &Ctx<'js>, func: Option<Func>) -> rquickjs::Result<Value<'js>> {
        match func {
            Some(func) => self.routine(ctx, func, None),
            None => Ok(Value::new_null(ctx.clone())),
        }
    }

    fn routine(&self, ctx: &Ctx<'js>, func: Func, name: Option<u32>) -> rquickjs::Result<Value<'js>> {
        let place = address(&func.into(), self.shop.store());
        let shelf = self.routines.borrow();
        if let Some(at) = shelf.places.get(&place) {
            return Ok(shelf.items[*at].value.clone());
        }

        let at = shelf.items.len();
        drop(shelf);
        let ty = Signature::of(func.ty(self.shop.store()));
        let label = CString::new(name.unwrap_or(at as u32).to_string()).unwrap_or_default();
        let door = Box::new(Door { room: ptr::from_ref(self).cast(), at, func, ty: ty.clone() });
        let mut data = [self.me.get(), qjs::JS_NewFloat64(f64::from_bits(ptr::from_ref(&*door) as u64))];
        let length = ty.params.len() as c_int;
        let value = unsafe {
            let raw = ctx.as_raw().as_ptr();
            let made = qjs::JS_NewCFunctionData2(raw, Some(call_routine), label.as_ptr(), length, 0, 2, data.as_mut_ptr());

            Value::from_raw(ctx.clone(), made)
        };
        let Some(object) = object_address(&value) else {
            return Err(rquickjs::Error::Exception);
        };

        self.routine_objects.borrow_mut().insert(object, at);
        ROUTINES.with_borrow_mut(|routines| routines.insert(object, (ptr::from_ref(self) as usize, at)));
        self.routines.borrow_mut().place(place, || Routine { func, ty, _door: Some(door), value: value.clone() });

        Ok(value)
    }

    fn call(&self, ctx: &Ctx<'js>, at: usize, args: &[qjs::JSValue]) -> rquickjs::Result<qjs::JSValue> {
        let (func, ty) = {
            let shelf = self.routines.borrow();
            let routine = shelf.items.get(at).ok_or(rquickjs::Error::Unknown)?;

            (routine.func, routine.ty.clone())
        };
        if ty.is_plain {
            return self.call_plain(ctx, func, &ty, args);
        }

        if ty.is_barred {
            return self.throw(ctx, "TypeError", "type incompatibility when transforming from/to JS");
        }

        let scope = self.scope();
        let answer = self.call_any(ctx, func, &ty, args);
        drop(scope);
        self.sweep();

        answer.map(|value| hand_over(ctx, value))
    }

    #[inline]
    fn call_small(&self, ctx: *mut qjs::JSContext, door: &Door, args: &[qjs::JSValue]) -> qjs::JSValue {
        let mut slots = [const { MaybeUninit::<ValRaw>::uninit() }; FEW];
        for (at, kind) in door.ty.takes.iter().enumerate() {
            let value = args.get(at).copied().unwrap_or(qjs::JS_UNDEFINED);
            let Some(bits) = number_bits(ctx, *kind, value) else {
                return qjs::JS_EXCEPTION;
            };

            unsafe { slots[at].as_mut_ptr().cast::<u64>().write(bits) };
        }

        let span = ptr::slice_from_raw_parts_mut(slots.as_mut_ptr().cast::<ValRaw>(), FEW);
        let done = unsafe { door.func.call_unchecked(self.shop.store(), span) };
        self.check_growth();
        if let Err(error) = done {
            let ctx = unsafe { Ctx::from_raw(self.context) };
            return self.fail(&ctx, error).unwrap_or(qjs::JS_EXCEPTION);
        }

        match door.ty.gives.first() {
            Some(kind) => number_from(ctx, *kind, unsafe { slots[0].assume_init_ref() }),
            None => qjs::JS_UNDEFINED,
        }
    }

    #[inline]
    fn check_growth(&self) {
        let now = growths();
        if now != self.growths.replace(now) {
            self.settle_buffers(&unsafe { Ctx::from_raw(self.context) });
        }
    }

    #[inline]
    fn ask_small(&self, ctx: *mut qjs::JSContext, at: usize, ty: &Signature, slots: &mut [MaybeUninit<ValRaw>]) -> bool {
        let mut args = [qjs::JS_UNDEFINED; FEW];
        for (at, kind) in ty.takes.iter().enumerate() {
            args[at] = number_from(ctx, *kind, unsafe { slots[at].assume_init_ref() });
        }

        let run = self.imported.borrow()[at].run.as_raw();
        let answer = unsafe { JS_CallOwnArgs(ctx, run, ty.takes.len() as c_int, args.as_mut_ptr()) };
        args.iter().take(ty.takes.len()).for_each(|arg| free_value(ctx, *arg));
        if unsafe { qjs::JS_IsException(answer) } {
            return false;
        }

        let bits = ty.gives.first().map(|kind| number_bits(ctx, *kind, answer));
        free_value(ctx, answer);
        match bits {
            Some(Some(bits)) => unsafe { slots[0].as_mut_ptr().cast::<u64>().write(bits) },
            Some(None) => return false,
            None => {}
        }

        true
    }

    fn answer_small(&self, caller: &mut Caller<'_, Desk>, at: usize, ty: &Signature, slots: &mut [MaybeUninit<ValRaw>]) -> wasmtime::Result<()> {
        self.shop.callers.borrow_mut().push(ptr::from_mut(caller).cast());
        self.check_growth();
        let is_good = self.ask_small(self.context.as_ptr(), at, ty, slots);
        let thrown = match is_good {
            true => Ok(()),
            false => Err(self.why_failed()),
        };
        self.shop.callers.borrow_mut().pop();
        keep_time();

        thrown
    }

    #[cold]
    fn why_failed(&self) -> Error {
        match self.is_ending() {
            true => Thrown.into(),
            false => self.pass_on(&unsafe { Ctx::from_raw(self.context) }),
        }
    }

    fn call_plain(&self, ctx: &Ctx<'js>, func: Func, ty: &Signature, args: &[qjs::JSValue]) -> rquickjs::Result<qjs::JSValue> {
        let mut slots = ty.slots();
        for (at, kind) in ty.takes.iter().enumerate() {
            slots[at] = number_to_wasm(ctx, *kind, args.get(at).copied().unwrap_or(qjs::JS_UNDEFINED))?;
        }

        let done = unsafe { func.call_unchecked(self.shop.store(), slots.as_mut_slice()) };
        self.settle_buffers(ctx);
        if let Err(error) = done {
            return self.fail(ctx, error);
        }

        let value = |at: usize| number_from_wasm(ctx, ty.gives[at], slots[at]);
        match ty.results.len() {
            0 => Ok(qjs::JS_UNDEFINED),
            1 => Ok(value(0)),
            count => {
                let list: Vec<Value> = (0..count).map(|at| unsafe { Value::from_raw(ctx.clone(), value(at)) }).collect();

                list.into_js(ctx).map(|list| hand_over(ctx, list))
            }
        }
    }

    fn call_any(&self, ctx: &Ctx<'js>, func: Func, ty: &Signature, args: &[qjs::JSValue]) -> rquickjs::Result<Value<'js>> {
        let mut params = Vec::with_capacity(ty.params.len());
        for (at, ty) in ty.params.iter().enumerate() {
            let raw = args.get(at).copied().unwrap_or(qjs::JS_UNDEFINED);
            let value = unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), raw)) };
            params.push(self.into_wasm(ctx, ty, &value)?);
        }

        let mut results = ty.blanks();
        let done = func.call(self.shop.store(), &params, &mut results);
        self.settle_buffers(ctx);
        if let Err(error) = done {
            return self.fail(ctx, error);
        }

        match results.as_slice() {
            [] => Ok(Value::new_undefined(ctx.clone())),
            [result] => self.from_wasm(ctx, result),
            many => {
                let list: Vec<_> = many.iter().map(|result| self.from_wasm(ctx, result)).collect::<rquickjs::Result<_>>()?;

                list.into_js(ctx)
            }
        }
    }

    fn answer(&self, caller: &mut Caller<'_, Desk>, run: impl FnOnce(&Ctx<'js>) -> rquickjs::Result<()>) -> wasmtime::Result<()> {
        let ctx = unsafe { Ctx::from_raw(self.context) };
        let caller: *mut Caller<'_, Desk> = caller;
        self.shop.callers.borrow_mut().push(caller.cast());
        self.settle_buffers(&ctx);
        let done = run(&ctx);
        let thrown = done.map_err(|_| self.why_failed());
        self.shop.callers.borrow_mut().pop();
        keep_time();

        thrown
    }

    fn ask(&self, ctx: &Ctx<'js>, at: usize, args: &mut [qjs::JSValue]) -> rquickjs::Result<Value<'js>> {
        let (run, is_awaited) = {
            let import = &self.imported.borrow()[at];

            (import.run.as_raw(), import.is_awaited)
        };
        let raw = ctx.as_raw().as_ptr();
        let answer = unsafe { JS_CallOwnArgs(raw, run, args.len() as c_int, args.as_mut_ptr()) };
        args.iter().for_each(|arg| unsafe { qjs::JS_FreeValue(raw, *arg) });

        if unsafe { qjs::JS_IsException(answer) } {
            return Err(rquickjs::Error::Exception);
        }

        let answer = unsafe { Value::from_raw(ctx.clone(), answer) };

        match is_awaited {
            true => self.await_script(ctx, answer),
            false => Ok(answer),
        }
    }

    fn ask_plain(&self, ctx: &Ctx<'js>, at: usize, ty: &Signature, slots: &mut [MaybeUninit<ValRaw>]) -> rquickjs::Result<()> {
        let param = |(at, kind): (usize, &Number)| number_from_wasm(ctx, *kind, unsafe { slots[at].assume_init() });
        let mut args: SmallVec<[qjs::JSValue; 8]> = ty.takes.iter().enumerate().map(param).collect();
        let answer = self.ask(ctx, at, &mut args)?;
        if let [kind] = ty.gives.as_slice() {
            slots[0].write(number_to_wasm(ctx, *kind, answer.as_raw())?);
        }

        if ty.results.len() < 2 {
            return Ok(());
        }

        let answers = self.spread(ctx, answer, ty)?;
        for ((slot, kind), value) in slots.iter_mut().zip(&ty.gives).zip(&answers) {
            slot.write(number_to_wasm(ctx, *kind, value.as_raw())?);
        }

        Ok(())
    }

    fn ask_any(&self, ctx: &Ctx<'js>, at: usize, ty: &Signature, params: &[Val], results: &mut [Val]) -> rquickjs::Result<()> {
        if ty.is_barred {
            return self.throw(ctx, "TypeError", "type incompatibility when transforming from/to JS");
        }

        let args: Vec<Value> = params.iter().map(|param| self.from_wasm(ctx, param)).collect::<rquickjs::Result<_>>()?;
        let mut raw: Vec<_> = args.into_iter().map(|arg| hand_over(ctx, arg)).collect();
        let answer = self.ask(ctx, at, &mut raw)?;
        let answers = self.spread(ctx, answer, ty)?;
        for ((result, ty), value) in results.iter_mut().zip(&ty.results).zip(&answers) {
            *result = self.into_wasm(ctx, ty, value)?;
        }

        Ok(())
    }

    fn spread(&self, ctx: &Ctx<'js>, answer: Value<'js>, ty: &Signature) -> rquickjs::Result<SmallVec<[Value<'js>; 1]>> {
        if ty.results.len() < 2 {
            return Ok(SmallVec::from_iter([answer]));
        }

        let list: Vec<Value> = self.tools.list.call((answer,))?;
        if list.len() != ty.results.len() {
            return self.throw(ctx, "TypeError", "the function returned the wrong number of values");
        }

        Ok(list.into())
    }

    fn host_function(&self, ty: &FuncType, value: Value<'js>, is_awaited: bool) -> Func {
        let at = self.imported.borrow().len();
        self.imported.borrow_mut().push(Import { run: value, is_awaited });
        let shape = Hidden(Signature::of(ty.clone()));
        let room_of = |caller: &Caller<'_, Desk>| unsafe { &*caller.data().room.cast::<Room>() };
        if !shape.0.is_plain {
            let run = move |mut caller: Caller<'_, Desk>, params: &[Val], results: &mut [Val]| {
                let (room, shape) = (room_of(&caller), shape.get());

                room.answer(&mut caller, |ctx| room.ask_any(ctx, at, shape, params, results))
            };

            return Func::new(self.shop.store(), ty.clone(), run);
        }

        let run = move |mut caller: Caller<'_, Desk>, slots: &mut [MaybeUninit<ValRaw>]| {
            let (room, shape) = (room_of(&caller), shape.get());
            if shape.is_small && !is_awaited {
                return room.answer_small(&mut caller, at, shape, slots);
            }

            room.answer(&mut caller, |ctx| room.ask_plain(ctx, at, shape, slots))
        };

        unsafe { Func::new_unchecked(self.shop.store(), ty.clone(), run) }
    }

    fn import(&self, ctx: &Ctx<'js>, ty: &ExternType, value: Value<'js>, is_place: bool) -> rquickjs::Result<Extern> {
        let at = value.as_number().unwrap_or(-1.0) as usize;
        let lost = rquickjs::Error::Unknown;

        match ty {
            ExternType::Func(ty) if is_place => Ok(self.host_function(ty, value, true).into()),
            ExternType::Func(ty) => Ok(self.known_function(&value).unwrap_or_else(|| self.host_function(ty, value, false)).into()),
            ExternType::Table(_) => self.tables.borrow().items.get(at).map(|table| (*table).into()).ok_or(lost),
            ExternType::Memory(_) => self.memories.borrow().items.get(at).map(Span::item).ok_or(lost),
            ExternType::Tag(_) => self.tags.borrow().items.get(at).map(|tag| (*tag).into()).ok_or(lost),
            ExternType::Global(_) if is_place => self.globals.borrow().items.get(at).map(|global| (*global).into()).ok_or(lost),
            ExternType::Global(ty) => self.constant(ctx, ty, &value).map(Extern::Global),
        }
    }

    fn constant(&self, ctx: &Ctx<'js>, ty: &GlobalType, value: &Value<'js>) -> rquickjs::Result<Global> {
        let Ok(value) = self.into_wasm(ctx, ty.content(), value) else {
            let _ = ctx.catch();
            return self.throw(ctx, "LinkError", "a global import has the wrong type");
        };

        Global::new(self.shop.store(), ty.clone(), value).or_else(|error| self.fail(ctx, error))
    }

    fn export(&self, ctx: &Ctx<'js>, item: Extern, index: u32) -> rquickjs::Result<Value<'js>> {
        let place = address(&item, self.shop.store());
        let at = match item {
            Extern::Func(func) => return self.routine(ctx, func, Some(index)),
            Extern::Table(table) => self.tables.borrow_mut().place(place, || table),
            Extern::Global(global) => self.globals.borrow_mut().place(place, || global),
            Extern::Tag(tag) => self.tags.borrow_mut().place(place, || tag),
            Extern::Memory(memory) => self.memories.borrow_mut().place(place, || Span::own(memory)),
            Extern::SharedMemory(memory) => self.hold_shared(memory),
        };

        at.into_js(ctx)
    }
}

struct Hidden(Rc<Signature>);

unsafe impl Send for Hidden {}
unsafe impl Sync for Hidden {}

impl Hidden {
    fn get(&self) -> &Signature {
        &self.0
    }
}

fn make_space(ctx: &Ctx, budget: &Budget) {
    let spent = budget.spent();
    if spent < budget.tidied.get() + MEMORY_STEP {
        return;
    }

    unsafe { qjs::JS_RunGC(qjs::JS_GetRuntime(ctx.as_raw().as_ptr())) };
    budget.tidied.set(budget.spent());
}

fn object_address(value: &Value) -> Option<usize> {
    value.is_object().then(|| unsafe { qjs::JS_VALUE_GET_PTR(value.as_raw()) } as usize)
}

type Shared<'js> = Class<'js, Room<'js>>;

fn start<'js>(ctx: Ctx<'js>, shared: Shared<'js>, code: Class<'js, Compiled>, imports: Vec<Value<'js>>, places: Vec<bool>) -> rquickjs::Result<Vec<Value<'js>>> {
    let room = shared.borrow();
    let plan = code.borrow().0.clone();
    let _scope = room.scope();
    let mut given = Vec::with_capacity(imports.len());
    for ((import, value), is_place) in plan.module.imports().zip(imports).zip(places) {
        given.push(room.import(&ctx, &import.ty(), value, is_place)?);
    }

    make_space(&ctx, &room.budget);
    keep_time();
    let made = Instance::new(room.shop.store(), &plan.module, &given);
    room.settle_buffers(&ctx);
    let instance = match made {
        Ok(instance) => instance,
        Err(error) if error.is::<Trap>() || error.is::<ThrownException>() || error.is::<Thrown>() => return room.fail(&ctx, error),
        Err(error) => return room.throw(&ctx, link_kind(&error), &error.to_string()),
    };

    let mut exports = Vec::with_capacity(plan.exports.len());
    for export in &plan.exports {
        let item = instance.get_export(room.shop.store(), &export.name);
        exports.push(room.export(&ctx, item.ok_or(rquickjs::Error::Unknown)?, export.index)?);
    }

    Ok(exports)
}

fn link_kind(error: &Error) -> &'static str {
    match error.to_string().contains("exceeds") {
        true => "RangeError",
        false => "LinkError",
    }
}

fn is_routine(value: Value) -> bool {
    object_address(&value).is_some_and(|address| ROUTINES.with_borrow(|routines| routines.contains_key(&address)))
}

fn routine_room<'js>(ctx: Ctx<'js>, value: Value<'js>) -> Option<Value<'js>> {
    let (room, _) = ROUTINES.with_borrow(|routines| routines.get(&object_address(&value)?).copied())?;

    Some(unsafe { &*(room as *const Room) }.my_value(&ctx))
}

pub fn define_wasm<'js>(native: &Object<'js>, halt: Halt, budget: Rc<Budget>) {
    let open = move |ctx: Ctx<'js>, raise: Function<'js>, list: Function<'js>, wrap: Function<'js>, open: Function<'js>| {
        Room::open(ctx, halt.clone(), budget.clone(), Tools { raise, list, wrap, open })
    };
    define(native, "wasmRoom", open);
    define(native, "wasmStart", start);
    define(native, "wasmIsRoutine", is_routine);
    define(native, "wasmRoutineRoom", routine_room);
    code::define_code(native);
    items::define_items(native);
    refs::define_refs(native);
    lend::define_lend(native);
    strand::define_strands(native);
}

use std::ffi::c_void;
use std::ptr;
use std::rc::Rc;

use rquickjs::class::{Trace, Tracer};
use rquickjs::convert::List;
use rquickjs::{Ctx, Object, Value, qjs};
use wasmtime::{Extern, FuncType, Global, GlobalType, HeapType, Memory, MemoryType, Mutability, RefType, SharedMemory, Table, TableType, Tag, TagType, ValType};

use super::code::type_name;
use super::{JS_PinArrayBuffer, Room, Shared, Shop, address, make_space};
use crate::compiler::engine;
use crate::natives::define;
use crate::parking::{Hold, hold_memory};

const PAGE: usize = 65536;
const MOST_PAGES: u64 = 32767;

#[derive(Clone)]
enum Body {
    Own(Memory),
    Shared(SharedMemory, Hold),
}

pub struct Span<'js> {
    body: Body,
    start: *mut u8,
    length: usize,
    buffer: Option<Value<'js>>,
    is_resizable: bool,
}

struct Owner {
    shop: Rc<Shop>,
    body: Body,
}

unsafe extern "C" {
    fn JS_StretchArrayBuffer(buffer: qjs::JSValue, length: qjs::size_t);
}

impl Body {
    fn place(&self, shop: &Shop) -> (*mut u8, usize) {
        match self {
            Body::Own(memory) => (memory.data_ptr(shop.store()), memory.data_size(shop.store())),
            Body::Shared(memory, _) => (memory.data().as_ptr().cast_mut().cast(), memory.data_size()),
        }
    }

    fn grow(&self, shop: &Shop, pages: u64) -> wasmtime::Result<u64> {
        match self {
            Body::Own(memory) => memory.grow(shop.store(), pages),
            Body::Shared(memory, _) => memory.grow(pages),
        }
    }

    fn kind(&self, shop: &Shop) -> MemoryType {
        match self {
            Body::Own(memory) => memory.ty(shop.store()),
            Body::Shared(memory, _) => memory.ty(),
        }
    }
}

unsafe extern "C" fn resize(_rt: *mut qjs::JSRuntime, owner: *mut c_void, data: *mut c_void, size: qjs::size_t) -> *mut c_void {
    let owner = owner.cast::<Owner>();
    if size == 0 {
        drop(unsafe { Box::from_raw(owner) });
        return ptr::null_mut();
    }

    let Owner { shop, body } = unsafe { &*owner };
    let more = (size as usize).saturating_sub(body.place(shop).1) / PAGE;

    match body.grow(shop, more as u64) {
        Ok(_) => data,
        Err(_) => ptr::null_mut(),
    }
}

impl<'js> Span<'js> {
    pub fn own(memory: Memory) -> Span<'js> {
        Span::with(Body::Own(memory))
    }

    fn with(body: Body) -> Span<'js> {
        Span { body, start: ptr::null_mut(), length: 0, buffer: None, is_resizable: false }
    }

    pub fn item(&self) -> Extern {
        match &self.body {
            Body::Own(memory) => (*memory).into(),
            Body::Shared(memory, _) => memory.clone().into(),
        }
    }

    pub fn hold(&self) -> Option<Hold> {
        match &self.body {
            Body::Own(_) => None,
            Body::Shared(_, hold) => Some(hold.clone()),
        }
    }

    pub fn trace<'a>(&self, tracer: Tracer<'a, 'js>) {
        self.buffer.trace(tracer);
    }

    fn moved(&mut self, ctx: &Ctx<'js>, length: usize) {
        if !self.is_resizable {
            self.detach(ctx);
            return;
        }

        self.length = length;
        self.buffer.iter().for_each(|buffer| unsafe { JS_StretchArrayBuffer(buffer.as_raw(), length as _) });
    }

    fn detach(&mut self, ctx: &Ctx<'js>) {
        let buffer = self.buffer.take().filter(|_| matches!(self.body, Body::Own(_)));
        if let Some(buffer) = buffer {
            unsafe { qjs::JS_DetachArrayBuffer(ctx.as_raw().as_ptr(), buffer.as_raw()) };
        }
    }
}

impl<'js> Room<'js> {
    pub fn spans(&self) -> Vec<&[u8]> {
        let Ok(memories) = self.memories.try_borrow() else {
            return Vec::new();
        };

        let own = memories.items.iter().filter(|span| matches!(span.body, Body::Own(_)));

        own.map(|span| span.body.place(&self.shop)).map(|(start, length)| unsafe { std::slice::from_raw_parts(start, length) }).collect()
    }

    pub fn settle_buffers(&self, ctx: &Ctx<'js>) {
        if self.is_ending() {
            return;
        }

        let mut memories = self.memories.borrow_mut();
        for span in memories.items.iter_mut().filter(|span| span.buffer.is_some()) {
            let (start, length) = span.body.place(&self.shop);
            if (start, length) != (span.start, span.length) {
                span.moved(ctx, length);
            }
        }
    }

    pub fn hold_shared(&self, memory: SharedMemory) -> usize {
        let place = address(&memory.clone().into(), self.shop.store());
        let hold = hold_memory(&memory);

        self.memories.borrow_mut().place(place, || Span::with(Body::Shared(memory, hold)))
    }

    fn hold_own(&self, memory: Memory) -> usize {
        let place = address(&memory.into(), self.shop.store());

        self.memories.borrow_mut().place(place, || Span::own(memory))
    }

    fn table(&self, at: usize) -> rquickjs::Result<Table> {
        self.tables.borrow().items.get(at).copied().ok_or(rquickjs::Error::Unknown)
    }

    fn global(&self, at: usize) -> rquickjs::Result<Global> {
        self.globals.borrow().items.get(at).copied().ok_or(rquickjs::Error::Unknown)
    }

    pub fn tag(&self, at: usize) -> rquickjs::Result<Tag> {
        self.tags.borrow().items.get(at).copied().ok_or(rquickjs::Error::Unknown)
    }

    fn element(&self, table: &Table) -> ValType {
        ValType::Ref(table.ty(self.shop.store()).element().clone())
    }

    pub fn hold_tag(&self, tag: Tag) -> usize {
        let place = address(&tag.into(), self.shop.store());

        self.tags.borrow_mut().place(place, || tag)
    }
}

pub fn type_named(name: &str) -> Option<ValType> {
    let reference = |heap: HeapType| Some(ValType::Ref(RefType::new(true, heap)));

    match name {
        "i32" => Some(ValType::I32),
        "i64" => Some(ValType::I64),
        "f32" => Some(ValType::F32),
        "f64" => Some(ValType::F64),
        "v128" => Some(ValType::V128),
        "externref" => reference(HeapType::Extern),
        "anyfunc" | "funcref" => reference(HeapType::Func),
        "anyref" => reference(HeapType::Any),
        "eqref" => reference(HeapType::Eq),
        "i31ref" => reference(HeapType::I31),
        "structref" => reference(HeapType::Struct),
        "arrayref" => reference(HeapType::Array),
        "exnref" => reference(HeapType::Exn),
        "nullref" => reference(HeapType::None),
        "nullfuncref" => reference(HeapType::NoFunc),
        "nullexternref" => reference(HeapType::NoExtern),
        "nullexnref" => reference(HeapType::NoExn),
        _ => None,
    }
}

type Limits = List<(f64, Option<f64>, bool)>;

fn new_memory<'js>(ctx: Ctx<'js>, shared: Shared<'js>, limits: Limits, is_shared: bool) -> rquickjs::Result<usize> {
    let room = shared.borrow();
    let List((least, most, is_long)) = limits;
    make_space(&ctx, &room.budget);
    let ty = MemoryType::builder().min(least as u64).max(most.map(|most| most as u64)).memory64(is_long).shared(is_shared).build();
    let made = ty.and_then(|ty| match is_shared {
        true => SharedMemory::new(engine(), ty).map(|memory| room.hold_shared(memory)),
        false => Memory::new(room.shop.store(), ty).map(|memory| room.hold_own(memory)),
    });

    made.or_else(|_| room.throw(&ctx, "RangeError", "could not allocate memory"))
}

fn buffer<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize, wanted: Option<bool>) -> rquickjs::Result<Value<'js>> {
    let room = shared.borrow();
    room.settle_buffers(&ctx);
    let (body, is_resizable) = {
        let mut memories = room.memories.borrow_mut();
        let span = memories.items.get_mut(at).ok_or(rquickjs::Error::Unknown)?;
        if wanted.is_some_and(|wanted| wanted != span.is_resizable) {
            span.detach(&ctx);
            span.is_resizable = !span.is_resizable;
        }

        if let Some(buffer) = &span.buffer {
            return Ok(buffer.clone());
        }

        (span.body.clone(), span.is_resizable)
    };
    let (start, length) = body.place(&room.shop);
    let most = body.kind(&room.shop).maximum().unwrap_or(u64::MAX).min(MOST_PAGES) as usize * PAGE;
    let most = if is_resizable { most.max(length).max(1) } else { 0 };
    let owner = Owner { shop: room.shop.clone(), body };
    let made = owned_buffer(&ctx, start, length, most, owner)?;
    let span = &mut room.memories.borrow_mut().items[at];
    (span.start, span.length, span.buffer) = (start, length, Some(made.clone()));

    Ok(made)
}

fn owned_buffer<'js>(ctx: &Ctx<'js>, start: *mut u8, length: usize, most: usize, owner: Owner) -> rquickjs::Result<Value<'js>> {
    let is_shared = matches!(owner.body, Body::Shared(..));
    let owner = Box::into_raw(Box::new(owner));
    unsafe {
        let made = qjs::JS_NewArrayBuffer(ctx.as_raw().as_ptr(), start, length as _, most as _, Some(resize), owner.cast(), is_shared);
        if qjs::JS_IsException(made) {
            drop(Box::from_raw(owner));
            return Err(rquickjs::Error::Exception);
        }

        JS_PinArrayBuffer(made);

        Ok(Value::from_raw(ctx.clone(), made))
    }
}

fn grow_memory<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize, pages: f64) -> rquickjs::Result<f64> {
    let room = shared.borrow();
    make_space(&ctx, &room.budget);
    let mut memories = room.memories.borrow_mut();
    let span = memories.items.get_mut(at).ok_or(rquickjs::Error::Unknown)?;
    let before = span.body.grow(&room.shop, pages as u64);
    if before.is_ok() {
        let (_, length) = span.body.place(&room.shop);
        span.moved(&ctx, length);
    }

    Ok(before.map_or(-1.0, |before| before as f64))
}

fn memory_facts(shared: Shared, at: usize) -> rquickjs::Result<List<(bool, bool)>> {
    let room = shared.borrow();
    let memories = room.memories.borrow();
    let span = memories.items.get(at).ok_or(rquickjs::Error::Unknown)?;
    let ty = span.body.kind(&room.shop);

    Ok(List((ty.is_shared(), ty.is_64())))
}

fn new_table<'js>(ctx: Ctx<'js>, shared: Shared<'js>, kind: String, limits: Limits, value: Value<'js>) -> rquickjs::Result<usize> {
    let room = shared.borrow();
    let _scope = room.scope();
    let List((least, most, is_long)) = limits;
    let wanted = type_named(&kind).ok_or(rquickjs::Error::Unknown)?;
    let element = wanted.as_ref().cloned().ok_or(rquickjs::Error::Unknown)?;
    let first = room.into_wasm(&ctx, &wanted, &value)?.ref_().ok_or(rquickjs::Error::Unknown)?;
    let ty = match is_long {
        true => TableType::new64(element, least as u64, most.map(|most| most as u64)),
        false => TableType::new(element, least as u32, most.map(|most| most as u32)),
    };
    let made = ty.and_then(|ty| Table::new(room.shop.store(), ty, first));

    match made {
        Ok(table) => {
            let place = address(&table.into(), room.shop.store());

            Ok(room.tables.borrow_mut().place(place, || table))
        }
        Err(_) => room.throw(&ctx, "RangeError", "could not allocate the table"),
    }
}

fn read_table<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize, index: f64) -> rquickjs::Result<Value<'js>> {
    let room = shared.borrow();
    let _scope = room.scope();
    let table = room.table(at)?;

    match table.get(room.shop.store(), index as u64) {
        Some(found) => room.from_wasm(&ctx, &found.into()),
        None => room.throw(&ctx, "RangeError", "the table has no such entry"),
    }
}

fn write_table<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize, index: f64, value: Value<'js>) -> rquickjs::Result<()> {
    let room = shared.borrow();
    let scope = room.scope();
    let table = room.table(at)?;
    let value = room.into_wasm(&ctx, &room.element(&table), &value)?.ref_().ok_or(rquickjs::Error::Unknown)?;
    let done = table.set(room.shop.store(), index as u64, value);
    drop(scope);
    room.sweep();

    done.or_else(|_| room.throw(&ctx, "RangeError", "the table has no such entry"))
}

fn grow_table<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize, count: f64, value: Value<'js>) -> rquickjs::Result<f64> {
    let room = shared.borrow();
    let _scope = room.scope();
    let table = room.table(at)?;
    let value = room.into_wasm(&ctx, &room.element(&table), &value)?.ref_().ok_or(rquickjs::Error::Unknown)?;
    let before = table.grow(room.shop.store(), count as u64, value);

    Ok(before.map_or(-1.0, |before| before as f64))
}

fn table_facts(shared: Shared, at: usize) -> rquickjs::Result<List<(f64, bool, bool)>> {
    let room = shared.borrow();
    let table = room.table(at)?;
    let ty = table.ty(room.shop.store());
    let is_extern = matches!(ty.element().heap_type(), HeapType::Extern);

    Ok(List((table.size(room.shop.store()) as f64, is_extern, ty.is_64())))
}

fn new_global<'js>(ctx: Ctx<'js>, shared: Shared<'js>, kind: String, is_mutable: bool, value: Value<'js>) -> rquickjs::Result<usize> {
    let room = shared.borrow();
    let _scope = room.scope();
    let ty = type_named(&kind).ok_or(rquickjs::Error::Unknown)?;
    let value = match ty {
        ValType::V128 => wasmtime::Val::V128(0u128.into()),
        _ => room.into_wasm(&ctx, &ty, &value)?,
    };
    let mutability = match is_mutable {
        true => Mutability::Var,
        false => Mutability::Const,
    };
    let global = Global::new(room.shop.store(), GlobalType::new(ty, mutability), value).or_else(|error| room.fail(&ctx, error))?;
    let place = address(&global.into(), room.shop.store());

    Ok(room.globals.borrow_mut().place(place, || global))
}

fn read_global<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize) -> rquickjs::Result<Value<'js>> {
    let room = shared.borrow();
    let _scope = room.scope();
    let value = room.global(at)?.get(room.shop.store());

    room.from_wasm(&ctx, &value)
}

fn write_global<'js>(ctx: Ctx<'js>, shared: Shared<'js>, at: usize, value: Value<'js>) -> rquickjs::Result<()> {
    let room = shared.borrow();
    let _scope = room.scope();
    let global = room.global(at)?;
    let ty = global.ty(room.shop.store());
    if ty.mutability() == Mutability::Const {
        return room.throw(&ctx, "TypeError", "the global can't be changed");
    }

    let value = room.into_wasm(&ctx, ty.content(), &value)?;

    global.set(room.shop.store(), value).or_else(|error| room.fail(&ctx, error))
}

fn global_facts(shared: Shared, at: usize) -> rquickjs::Result<List<(String, bool)>> {
    let room = shared.borrow();
    let ty = room.global(at)?.ty(room.shop.store());

    Ok(List((type_name(ty.content()), ty.mutability() == Mutability::Var)))
}

fn new_tag<'js>(ctx: Ctx<'js>, shared: Shared<'js>, params: Vec<String>) -> rquickjs::Result<usize> {
    let room = shared.borrow();
    let types: Option<Vec<ValType>> = params.iter().map(|name| type_named(name)).collect();
    let ty = TagType::new(FuncType::new(engine(), types.ok_or(rquickjs::Error::Unknown)?, []));
    let tag = Tag::new(room.shop.store(), &ty).or_else(|error| room.fail(&ctx, error))?;

    Ok(room.hold_tag(tag))
}

fn script_tag<'js>(ctx: Ctx<'js>, shared: Shared<'js>) -> rquickjs::Result<usize> {
    let room = shared.borrow();
    let tag = room.script_tag().or_else(|error| room.fail(&ctx, error))?;

    Ok(room.hold_tag(tag))
}

pub fn define_items(native: &Object) {
    define(native, "wasmMemory", new_memory);
    define(native, "wasmBuffer", buffer);
    define(native, "wasmGrow", grow_memory);
    define(native, "wasmMemoryFacts", memory_facts);
    define(native, "wasmTable", new_table);
    define(native, "wasmTableGet", read_table);
    define(native, "wasmTableSet", write_table);
    define(native, "wasmTableGrow", grow_table);
    define(native, "wasmTableFacts", table_facts);
    define(native, "wasmGlobal", new_global);
    define(native, "wasmGlobalGet", read_global);
    define(native, "wasmGlobalSet", write_global);
    define(native, "wasmGlobalFacts", global_facts);
    define(native, "wasmTag", new_tag);
    define(native, "wasmScriptTag", script_tag);
}

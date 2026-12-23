use std::cell::{Cell, OnceCell, RefCell};
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::time::Instant;

use rquickjs::function::{IntoJsFunc, ParamRequirement, Params};
use rquickjs::{Context, Ctx, Object, Runtime, Value, qjs};

use crate::dom::{NodeId, ROOT, TAG_SHIFT};
use crate::fonts;
use crate::messages::SPARE_IDS;
use crate::page::Page;

const MOST_REALMS: u32 = 31;

type Raw = *mut qjs::JSContext;

unsafe extern "C" {
    fn JS_NewWindow(ctx: Raw, target: qjs::JSValue) -> qjs::JSValue;
    fn JS_AimWindow(ctx: Raw, window: qjs::JSValue, target: qjs::JSValue);
    fn JS_SetGlobalThis(ctx: Raw, value: qjs::JSValue);
    fn JS_GetCallingContext(ctx: Raw) -> Raw;
}

pub struct Shared {
    pub runtime: Runtime,
    pub deadline: Rc<Cell<Instant>>,
    pub used: Rc<Cell<usize>>,
}

#[derive(Default)]
pub struct Family {
    pub shared: OnceCell<Shared>,
    pub engines: Cell<usize>,
    depth: Cell<u32>,
    taken: Cell<u32>,
    last: Cell<u32>,
}

pub struct Seat {
    pub id: u64,
    pub tag: u32,
    pub page: *mut Page,
    holder: Option<(u64, NodeId)>,
    family: Rc<Family>,
    realm: Cell<Raw>,
}

thread_local! {
    static SEATS: RefCell<Vec<Rc<Seat>>> = const { RefCell::new(Vec::new()) };
    static NEWBORN: RefCell<Vec<Box<Page>>> = const { RefCell::new(Vec::new()) };
    static PAGE: Cell<*mut Page> = const { Cell::new(ptr::null_mut()) };
    static REALM: Cell<Raw> = const { Cell::new(ptr::null_mut()) };
    static TAG: Cell<u32> = const { Cell::new(0) };
    static SPARE: Cell<u64> = const { Cell::new(0) };
    static IS_MIXED: Cell<bool> = const { Cell::new(false) };
}

impl Family {
    pub fn take_tag(&self) -> Option<u32> {
        let tag = (0..MOST_REALMS).map(|step| (self.last.get() + step) % MOST_REALMS + 1).find(|tag| self.taken.get() & 1 << tag == 0)?;
        self.taken.set(self.taken.get() | 1 << tag);
        self.last.set(tag);

        Some(tag)
    }

    pub fn is_running(&self) -> bool {
        self.depth.get() > 0
    }

    pub fn is_outermost(&self) -> bool {
        self.depth.get() == 1
    }

    pub fn new_context(&self) -> Option<Context> {
        let shared = self.shared.get()?;
        if !self.is_running() {
            return Context::full(&shared.runtime).ok();
        }

        unsafe {
            let raw = NonNull::new(qjs::JS_NewContext(qjs::JS_GetRuntime(REALM.get())))?;

            Some(Context::from_raw(raw, shared.runtime.clone()))
        }
    }

    pub fn within<R>(&self, context: &Context, run: impl FnOnce(&Ctx) -> R) -> R {
        let depth = self.depth.get();
        self.depth.set(depth + 1);
        let result = match depth {
            0 => context.with(|ctx| run(&ctx)),
            _ => run(&unsafe { Ctx::from_raw(context.as_raw()) }),
        };
        self.depth.set(depth);

        result
    }
}

fn find(fits: impl Fn(&Seat) -> bool) -> Option<Rc<Seat>> {
    SEATS.with_borrow(|seats| seats.iter().find(|seat| fits(seat)).cloned())
}

pub fn by_id(id: u64) -> Option<Rc<Seat>> {
    find(|seat| seat.id == id)
}

pub fn framed(holder: u64, node: NodeId) -> Option<Rc<Seat>> {
    SEATS.with_borrow(|seats| seats.iter().rev().find(|seat| seat.holder == Some((holder, node))).cloned())
}

pub fn sit(page: &mut Page) {
    let seat = Seat {
        id: page.id,
        tag: page.dom.tag,
        holder: page.holder(),
        family: page.family.clone(),
        realm: Cell::new(ptr::null_mut()),
        page,
    };
    SEATS.with_borrow_mut(|seats| seats.push(Rc::new(seat)));
}

pub fn leave(page: &Page) {
    page.family.taken.set(page.family.taken.get() & !(1 << page.dom.tag));
    SEATS.with_borrow_mut(|seats| seats.retain(|seat| !ptr::eq(seat.page, page)));
}

pub fn opened(id: u64, context: &Context) {
    if let Some(seat) = by_id(id) {
        seat.realm.set(context.as_raw().as_ptr());
        IS_MIXED.set(IS_MIXED.get() || seat.family.engines.get() > 1);
    }
}

pub fn spare_id(page: u64) -> u64 {
    let next = SPARE.get() % (SPARE_IDS - 1) + 1;
    SPARE.set(next);

    page / SPARE_IDS * SPARE_IDS + next
}

pub fn born(page: Box<Page>) {
    NEWBORN.with_borrow_mut(|pages| pages.push(page));
}

pub fn newborn() -> Vec<Box<Page>> {
    NEWBORN.take()
}

pub fn on_page<R: Default>(run: impl FnOnce(&mut Page) -> R) -> R {
    let page = PAGE.get();
    if page.is_null() {
        return R::default();
    }

    run(unsafe { &mut *page })
}

pub fn visit<R>(page: *mut Page, realm: Raw, run: impl FnOnce() -> R) -> R {
    let (id, tag) = match page.is_null() {
        true => (0, 0),
        false => unsafe { ((*page).id, (*page).dom.tag) },
    };
    let before = (PAGE.replace(page), REALM.replace(realm), TAG.replace(tag));
    let scope = fonts::with(|fonts| fonts.enter(id));
    let result = run();
    fonts::with(|fonts| fonts.enter(scope));
    PAGE.set(before.0);
    REALM.set(before.1);
    TAG.set(before.2);

    result
}

pub fn in_realm<R>(ctx: &Ctx, run: impl FnOnce() -> R) -> Option<R> {
    let raw = ctx.as_raw().as_ptr();
    if raw == REALM.get() || !IS_MIXED.get() {
        return Some(run());
    }

    let seat = find(|seat| seat.realm.get() == raw)?;

    Some(visit(seat.page, raw, run))
}

pub fn on_tag<R>(tag: u32, run: impl FnOnce() -> R) -> R {
    if tag == 0 || tag == TAG.get() {
        return run();
    }

    let own = find(|seat| ptr::eq(seat.page, PAGE.get()));
    let seat = own.and_then(|own| find(|seat| seat.tag == tag && Rc::ptr_eq(&seat.family, &own.family)));

    match seat {
        Some(seat) => visit(seat.page, seat.realm.get(), run),
        None => run(),
    }
}

pub fn name_of(node: NodeId) -> u32 {
    match node == ROOT {
        true => TAG.get() << TAG_SHIFT | 1,
        false => node.raw(),
    }
}

pub struct InRealm<F>(pub F);

impl<'js, P, F: IntoJsFunc<'js, P>> IntoJsFunc<'js, P> for InRealm<F> {
    fn param_requirements() -> ParamRequirement {
        F::param_requirements()
    }

    fn call(&self, params: Params<'_, 'js>) -> rquickjs::Result<Value<'js>> {
        let ctx = params.ctx().clone();

        in_realm(&ctx, || self.0.call(params)).unwrap_or_else(|| Ok(Value::new_undefined(ctx)))
    }
}

fn make_window<'js>(ctx: Ctx<'js>, target: Object<'js>) -> rquickjs::Result<Value<'js>> {
    let window = unsafe { Value::from_raw(ctx.clone(), JS_NewWindow(ctx.as_raw().as_ptr(), target.as_raw())) };

    match window.is_object() {
        true => Ok(window),
        false => Err(rquickjs::Error::Exception),
    }
}

fn aim_window(ctx: Ctx, window: Value, target: Object) {
    unsafe { JS_AimWindow(ctx.as_raw().as_ptr(), window.as_raw(), target.as_raw()) };
}

fn become_window(ctx: Ctx, window: Value) {
    unsafe { JS_SetGlobalThis(ctx.as_raw().as_ptr(), window.as_raw()) };
}

fn caller(ctx: Ctx) -> u32 {
    let raw = unsafe { JS_GetCallingContext(ctx.as_raw().as_ptr()) };

    find(|seat| seat.realm.get() == raw).map_or(0, |seat| seat.tag)
}

pub fn define_realms(native: &Object) {
    use crate::natives::define;

    define(native, "home", || on_page(|page| page.dom.tag));
    define(native, "makeWindow", make_window);
    define(native, "aimWindow", aim_window);
    define(native, "becomeWindow", become_window);
    define(native, "caller", caller);
}

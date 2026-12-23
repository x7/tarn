use std::cell::{Cell, RefCell};
use std::ptr::{self, NonNull};

use rquickjs::convert::List;
use rquickjs::{Ctx, Object, Value, qjs};
use smallvec::SmallVec;
use wasmtime::tarn::{StrandState, cancel_strands, pause_strand, resume_strand, start_strand};

use super::{Room, Shared, hand_over};
use crate::natives::define;

const SCRIPT_STACK: usize = 3 * 1024 * 1024;

unsafe extern "C" {
    fn JS_SwapStack(runtime: *mut qjs::JSRuntime, top: *mut usize, size: *mut usize);
}

type Word<'js> = (bool, Value<'js>);

#[derive(Default)]
pub struct Strands<'js> {
    floors: RefCell<Vec<usize>>,
    awaited: RefCell<Option<Value<'js>>>,
    word: RefCell<Option<Word<'js>>>,
    outcome: RefCell<Option<rquickjs::Result<Value<'js>>>>,
    is_ending: Cell<bool>,
}

struct Lines {
    runtime: *mut qjs::JSRuntime,
    top: usize,
    size: usize,
}

impl Lines {
    fn new(ctx: NonNull<qjs::JSContext>, top: usize, size: usize) -> Lines {
        Lines { runtime: unsafe { qjs::JS_GetRuntime(ctx.as_ptr()) }, top, size }
    }

    fn swap(&mut self) {
        unsafe { JS_SwapStack(self.runtime, &mut self.top, &mut self.size) };
    }
}

fn aside<R>(ctx: NonNull<qjs::JSContext>, run: impl FnOnce() -> R) -> R {
    let mut lines = Lines::new(ctx, 0, 0);
    lines.swap();
    let ret = run();
    lines.swap();

    ret
}

type Step<'js> = List<(i32, Value<'js>)>;

impl<'js> Room<'js> {
    pub fn is_ending(&self) -> bool {
        self.strands.is_ending.get()
    }

    pub fn end_strands(&self) {
        self.strands.is_ending.set(true);
        aside(self.context, || cancel_strands(self.shop.store()));
    }

    pub fn await_script(&self, ctx: &Ctx<'js>, promise: Value<'js>) -> rquickjs::Result<Value<'js>> {
        let floor = self.strands.floors.borrow().last().copied();
        let height = self.shop.callers.borrow().len();
        if floor.is_none() {
            return self.throw(ctx, "SuspendError", "trying to suspend without WebAssembly.promising");
        }

        if floor != Some(height - 1) {
            return self.throw(ctx, "SuspendError", "trying to suspend JS frames");
        }

        self.strands.awaited.replace(Some(promise));
        let store = self.shop.store();
        let caller = self.shop.callers.borrow_mut().pop();
        let resumed = aside(self.context, || unsafe { pause_strand(store) });
        self.shop.callers.borrow_mut().extend(caller);
        if resumed.is_err() {
            return Err(rquickjs::Error::Exception);
        }

        match self.strands.word.take() {
            Some((true, value)) => Ok(value),
            Some((false, error)) => Err(ctx.throw(error)),
            None => Err(rquickjs::Error::Unknown),
        }
    }

    fn follow(&self, ctx: &Ctx<'js>, run: impl FnOnce() -> wasmtime::Result<StrandState>) -> rquickjs::Result<Step<'js>> {
        let height = self.strands.floors.borrow().len();
        self.strands.floors.borrow_mut().push(self.shop.callers.borrow().len());
        let state = aside(self.context, run);
        self.strands.floors.borrow_mut().truncate(height);
        self.settle_buffers(ctx);
        let answer = match state {
            Ok(StrandState::Paused(name)) => {
                let awaited = self.strands.awaited.take().ok_or(rquickjs::Error::Unknown)?;

                Ok(List((name as i32, awaited)))
            }
            Ok(StrandState::Done) => {
                let value = self.strands.outcome.take().unwrap_or(Err(rquickjs::Error::Unknown))?;

                Ok(List((-1, value)))
            }
            Err(error) => self.throw(ctx, "RangeError", &error.to_string()),
        };
        self.sweep();

        answer
    }

    fn launch(&self, ctx: &Ctx<'js>, at: usize, args: Vec<Value<'js>>) -> rquickjs::Result<Step<'js>> {
        let room = ptr::from_ref(self);
        let context = ctx.as_raw();
        let run = move || {
            let room = unsafe { &*room };
            let ctx = unsafe { Ctx::from_raw(context) };
            Lines::new(context, ptr::from_ref(&ctx).addr(), SCRIPT_STACK).swap();
            let mut raw: SmallVec<[qjs::JSValue; 8]> = args.into_iter().map(|arg| hand_over(&ctx, arg)).collect();
            let answer = room.call(&ctx, at, &raw).map(|value| unsafe { Value::from_raw(ctx.clone(), value) });
            raw.drain(..).for_each(|arg| unsafe { qjs::JS_FreeValue(context.as_ptr(), arg) });
            room.strands.outcome.replace(Some(answer));
        };
        let run: Box<dyn FnOnce() + 'js> = Box::new(run);
        let run: Box<dyn FnOnce() + 'static> = unsafe { std::mem::transmute(run) };

        self.follow(ctx, || unsafe { start_strand(self.shop.store(), run) })
    }
}

fn launch<'js>(ctx: Ctx<'js>, shared: Shared<'js>, routine: Value<'js>, args: Vec<Value<'js>>) -> rquickjs::Result<Step<'js>> {
    let room = shared.borrow();
    let at = room.routine_at(&routine).ok_or(rquickjs::Error::Unknown)?;
    crate::compiler::keep_time();

    room.launch(&ctx, at, args)
}

fn wake<'js>(ctx: Ctx<'js>, shared: Shared<'js>, name: usize, is_good: bool, value: Value<'js>) -> rquickjs::Result<Step<'js>> {
    let room = shared.borrow();
    crate::compiler::keep_time();
    room.strands.word.replace(Some((is_good, value)));

    room.follow(&ctx, || unsafe { resume_strand(room.shop.store(), name) })
}

pub fn define_strands(native: &Object) {
    define(native, "wasmLaunch", launch);
    define(native, "wasmWake", wake);
}

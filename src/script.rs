use std::cell::Cell;
use std::ffi::{CStr, c_char, c_void};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use rquickjs::allocator::Allocator;
use rquickjs::context::EvalOptions;
use rquickjs::function::IntoArgs;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::{Declared, WriteOptions};
use rquickjs::{
    CatchResultExt, Coerced, Context, Ctx, Exception, FromJs, Function, Module, Object, Persistent, Runtime, Value, qjs,
};
use url::Url;

use crate::bridge::PendingImport;
use crate::dom::NodeId;
use crate::natives;
use crate::page::Page;
use crate::parking;
use crate::realms::{self, Family, Shared, in_realm, visit};
pub use crate::realms::on_page;
use crate::wasm::{Budget, Halt};
use crate::workers::{self, Inbound};

#[cfg(not(feature = "profile"))]
const START: &str = "const native = globalThis.__native;\ndelete globalThis.__native;\n";
#[cfg(feature = "profile")]
const START: &str = include_str!("js/profile.js");
const PAGE_PARTS: [&str; 21] = [
    START,
    include_str!("js/realms.js"),
    include_str!("js/events.js"),
    include_str!("js/dom.js"),
    include_str!("js/elements.js"),
    include_str!("js/web.js"),
    include_str!("js/timing.js"),
    include_str!("js/patterns.js"),
    include_str!("js/wasm.js"),
    include_str!("js/media.js"),
    include_str!("js/webgl.js"),
    include_str!("js/canvas.js"),
    include_str!("js/intl.js"),
    include_str!("js/extras.js"),
    include_str!("js/links.js"),
    include_str!("js/database.js"),
    include_str!("js/caches.js"),
    include_str!("js/service.js"),
    include_str!("js/streams.js"),
    include_str!("js/frames.js"),
    include_str!("js/window.js"),
];
const WORKER_PARTS: [&str; 15] = [
    START,
    include_str!("js/worker-start.js"),
    include_str!("js/events.js"),
    include_str!("js/web.js"),
    include_str!("js/timing.js"),
    include_str!("js/patterns.js"),
    include_str!("js/wasm.js"),
    include_str!("js/intl.js"),
    include_str!("js/links.js"),
    include_str!("js/database.js"),
    include_str!("js/caches.js"),
    include_str!("js/service.js"),
    include_str!("js/worker-service.js"),
    include_str!("js/routes.js"),
    include_str!("js/worker.js"),
];
const HEAP_LIMIT: usize = 256 * 1024 * 1024;
const STACK_LIMIT: usize = 3 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(8);
const GC_THRESHOLD: usize = 1024 * 1024;

static ZONE: OnceLock<String> = OnceLock::new();
static FOR_PAGES: OnceLock<Vec<u8>> = OnceLock::new();
static FOR_WORKERS: OnceLock<Vec<u8>> = OnceLock::new();

pub struct Heap {
    used: Rc<Cell<usize>>,
}

impl Heap {
    pub fn new(used: Rc<Cell<usize>>) -> Heap {
        Heap { used }
    }

    fn count(&self, block: *mut u8) -> *mut u8 {
        self.used.set(self.used.get() + unsafe { Heap::usable_size(block) });

        block
    }
}

unsafe impl Allocator for Heap {
    fn alloc(&mut self, size: usize) -> *mut u8 {
        self.count(unsafe { libc::malloc(size) }.cast())
    }

    fn calloc(&mut self, count: usize, size: usize) -> *mut u8 {
        self.count(unsafe { libc::calloc(count, size) }.cast())
    }

    unsafe fn dealloc(&mut self, block: *mut u8) {
        unsafe {
            self.used.set(self.used.get().saturating_sub(Heap::usable_size(block)));
            libc::free(block.cast());
        }
    }

    unsafe fn realloc(&mut self, block: *mut u8, size: usize) -> *mut u8 {
        let before = unsafe { Heap::usable_size(block) };
        let moved: *mut u8 = unsafe { libc::realloc(block.cast(), size) }.cast();
        if moved.is_null() && size > 0 {
            return moved;
        }

        self.used.set(self.used.get().saturating_sub(before));

        self.count(moved)
    }

    unsafe fn usable_size(block: *mut u8) -> usize {
        match block.is_null() {
            true => 0,
            false => unsafe { libc::malloc_usable_size(block.cast()) },
        }
    }
}

pub struct Engine {
    context: Context,
    hooks: Persistent<Object<'static>>,
    budget: Rc<Budget>,
    family: Rc<Family>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.family.engines.set(self.family.engines.get() - 1);
        let family = self.family.clone();
        family.within(&self.context, |_| self.budget.end());
        let empty = family.within(&self.context, |ctx| Object::new(ctx.clone()).map(|object| Persistent::save(ctx, object)));
        if let Ok(empty) = empty {
            let hooks = std::mem::replace(&mut self.hooks, empty);
            family.within(&self.context, |ctx| drop(hooks.restore(ctx)));
        }
    }
}

pub fn is_logging() -> bool {
    static LOGGING: OnceLock<bool> = OnceLock::new();

    *LOGGING.get_or_init(|| std::env::var_os("TARN_LOG").is_some())
}

pub fn time_zone() -> String {
    ZONE.get().cloned().unwrap_or_default()
}

struct Modules;

impl Resolver for Modules {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<String> {
        let resolved = in_realm(ctx, || on_page(|page| page.resolve_module(base, name)));

        resolved.flatten().map(String::from).ok_or_else(|| rquickjs::Error::new_resolving(base, name))
    }
}

impl Loader for Modules {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        attributes: Option<ImportAttributes<'js>>,
    ) -> rquickjs::Result<Module<'js, Declared>> {
        let source = in_realm(ctx, || on_page(|page| page.module_source(name))).flatten().ok_or_else(|| rquickjs::Error::new_loading(name))?;
        let is_json = attributes.and_then(|attributes| attributes.get_type().ok().flatten()).is_some_and(|kind| kind == "json");
        let is_json = is_json || in_realm(ctx, || on_page(|page| page.is_json_module(name))) == Some(true);

        declare(ctx, name, match is_json {
            true => format!("export default {source}"),
            false => source,
        })
    }
}

fn finish_import<'js>(ctx: &Ctx<'js>, token: &Object<'js>, address: &str) -> rquickjs::Result<()> {
    let promise = Module::import(ctx, address);
    let Err(error) = promise.as_ref() else {
        return token.get::<_, Function>("resolve")?.call((promise?,));
    };

    let thrown = match error.is_exception() {
        true => ctx.catch(),
        false => Exception::from_message(ctx.clone(), &error.to_string())?.into_value(),
    };

    token.get::<_, Function>("reject")?.call((thrown,))
}

unsafe extern "C" fn import_wanted(
    ctx: *mut qjs::JSContext,
    base: *const c_char,
    name: *const c_char,
    token: qjs::JSValue,
    attributes: qjs::JSValue,
    _opaque: *mut c_void,
) {
    let ctx = unsafe { Ctx::from_raw(NonNull::new_unchecked(ctx)) };
    let [base, name] = [base, name].map(|text| unsafe { CStr::from_ptr(text) }.to_string_lossy());
    let token = unsafe { Value::from_raw(ctx.clone(), token) };
    let attributes = unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), attributes)) };
    let Some(token) = token.into_object() else {
        return;
    };

    let kind: Option<String> = attributes.as_object().and_then(|object| object.get("type").ok());
    let address = in_realm(&ctx, || on_page(|page| page.want_import(&base, &name, kind.as_deref() == Some("json"))));
    let Some(address) = address.flatten() else {
        let _ = finish_import(&ctx, &token, &name);
        return;
    };

    let token = Persistent::save(&ctx, token);
    in_realm(&ctx, || on_page(|page| page.hold_import(PendingImport { address, token })));
}

fn set_import_hook(runtime: &Runtime) {
    let Ok(context) = Context::base(runtime) else {
        return;
    };

    context.with(|ctx| unsafe {
        let raw = qjs::JS_GetRuntime(ctx.as_raw().as_ptr());
        qjs::JS_SetDynamicImportFunc(raw, Some(import_wanted), std::ptr::null_mut());
    });
}

pub fn declare<'js>(ctx: &Ctx<'js>, name: &str, source: String) -> rquickjs::Result<Module<'js, Declared>> {
    let module = Module::declare(ctx.clone(), name, source)?;
    let address = Url::parse(name).map_or_else(|_| name.to_string(), String::from);
    module.meta()?.set("url", address)?;

    Ok(module)
}

fn compile(parts: &[&str]) -> Vec<u8> {
    let runtime = Runtime::new().expect("a script engine");
    let context = Context::full(&runtime).expect("a script engine");

    context.with(|ctx| {
        let module = Module::declare(ctx.clone(), "tarn", parts.concat()).catch(&ctx);
        let module = module.unwrap_or_else(|error| panic!("startup script: {error}"));
        let options = WriteOptions { strip_source: true, ..WriteOptions::default() };

        module.write(options).expect("compiled startup script")
    })
}

fn page_parts() -> &'static [u8] {
    FOR_PAGES.get_or_init(|| compile(&PAGE_PARTS))
}

pub fn worker_parts() -> &'static [u8] {
    FOR_WORKERS.get_or_init(|| compile(&WORKER_PARTS))
}

pub fn prepare() {
    page_parts();
    worker_parts();
    let name = std::fs::read_link("/etc/localtime").ok().and_then(|path| {
        let path = path.to_string_lossy().into_owned();

        path.split_once("zoneinfo/").map(|(_, name)| name.to_string())
    });
    let _ = ZONE.set(name.unwrap_or_else(|| "UTC".to_string()));
    unsafe {
        let mut parts = std::mem::zeroed();
        libc::localtime_r(&0, &mut parts);
    }
}

fn print_error(name: &str, error: &dyn std::fmt::Display) {
    if is_logging() {
        eprintln!("{name}: {error}");
    }
}

fn open_shared() -> Option<Shared> {
    let used = Rc::new(Cell::new(0));
    let runtime = Runtime::new_with_alloc(Heap::new(used.clone())).ok()?;
    runtime.set_memory_limit(HEAP_LIMIT);
    runtime.set_max_stack_size(STACK_LIMIT);
    runtime.set_gc_threshold(GC_THRESHOLD);
    runtime.set_loader(Modules, Modules);
    set_import_hook(&runtime);
    let deadline = Rc::new(Cell::new(Instant::now() + TIME_LIMIT));
    let limit = deadline.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > limit.get())));
    if is_logging() {
        runtime.set_host_promise_rejection_tracker(Some(Box::new(|ctx, _, reason, handled| {
            if handled {
                return;
            }

            let stack = reason.as_object().and_then(|object| object.get::<_, String>("stack").ok()).unwrap_or_default();
            let text = Coerced::<String>::from_js(&ctx, reason).map_or(String::new(), |text| text.0);
            eprintln!("unhandled rejection: {text}\n{stack}");
        })));
    }

    Some(Shared { runtime, deadline, used })
}

impl Engine {
    pub fn start(page: &mut Page) -> Option<Rc<Engine>> {
        let family = page.family.clone();
        let above = match page.holder() {
            Some((holder, _)) => Some(unsafe { &mut *realms::by_id(holder)?.page }.wake()?),
            None => None,
        };
        if family.shared.get().is_none() {
            let _ = family.shared.set(open_shared()?);
        }

        let limit = family.shared.get()?.deadline.clone();
        let halt: Halt = Rc::new(move || Instant::now() > limit.get());
        let budget = Rc::new(Budget::for_page());
        let context = family.new_context()?;
        family.engines.set(family.engines.get() + 1);
        realms::opened(page.id, &context);
        #[cfg(feature = "profile")]
        if let Some(shared) = family.shared.get().filter(|_| above.is_none()) {
            crate::profile::watch_scripts(&shared.runtime, &context, shared.deadline.clone());
        }

        let hooks = visit(page, context.as_raw().as_ptr(), || {
            family.within(&context, |ctx| {
                let hooks = set_up(ctx, halt, budget.clone(), above).catch(ctx);

                hooks.map(|hooks| Persistent::save(ctx, hooks)).map_err(|error| eprintln!("startup script: {error}")).ok()
            })
        });
        let Some(hooks) = hooks else {
            family.engines.set(family.engines.get() - 1);
            return None;
        };

        Some(Rc::new(Engine { context, hooks, budget, family }))
    }

    fn set_deadline(&self) {
        if let Some(shared) = self.family.shared.get().filter(|_| !self.family.is_running()) {
            shared.deadline.set(Instant::now() + TIME_LIMIT);
        }
    }

    fn enter<R>(&self, page: &mut Page, run: impl FnOnce(&Ctx) -> R) -> R {
        self.set_deadline();

        visit(page, self.context.as_raw().as_ptr(), || {
            self.family.within(&self.context, |ctx| {
                let result = run(ctx);
                let is_over = || self.family.shared.get().is_none_or(|shared| Instant::now() >= shared.deadline.get());
                while self.family.is_outermost() && ctx.drain_jobs().is_err() && !is_over() {}

                result
            })
        })
    }

    pub fn run(&self, page: &mut Page, source: &str, name: &str) {
        self.enter(page, |ctx| {
            if let Err(error) = evaluate(ctx, source, name) {
                self.report(ctx, name, error);
            }
        });
    }

    pub fn run_module(&self, page: &mut Page, source: String, name: &str) {
        self.enter(page, |ctx| {
            let result = declare(ctx, name, source).and_then(|module| module.eval());
            if let Err(error) = result {
                self.report(ctx, name, error);
            }
        });
    }

    pub fn finish_imports(&self, page: &mut Page, ready: Vec<PendingImport>) {
        self.enter(page, |ctx| {
            for import in ready {
                let Ok(token) = import.token.restore(ctx) else {
                    continue;
                };

                let _ = finish_import(ctx, &token, &import.address).catch(ctx).map_err(|error| print_error("import", &error));
            }
        });
    }

    fn report(&self, ctx: &Ctx, name: &str, error: rquickjs::Error) {
        if !error.is_exception() {
            print_error(name, &error);
            return;
        }

        let thrown = ctx.catch();
        let report: Option<Function> = self.hooks.clone().restore(ctx).and_then(|hooks| hooks.get("report")).ok();
        if let Some(report) = report {
            let _ = report.call::<_, ()>((thrown, name)).catch(ctx).map_err(|error| print_error(name, &error));
        }
    }

    pub fn hook<R, A>(&self, page: &mut Page, name: &str, arguments: A) -> Option<R>
    where
        R: for<'js> FromJs<'js>,
        A: for<'js> IntoArgs<'js>,
    {
        self.enter(page, |ctx| {
            let hook: Function = self.hooks.clone().restore(ctx).and_then(|hooks| hooks.get(name)).ok()?;

            hook.call::<_, R>(arguments).catch(ctx).map_err(|error| print_error(name, &error)).ok()
        })
    }

    pub fn receive(&self, page: &mut Page, inbound: Inbound) {
        self.enter(page, |ctx| {
            let hooks = self.hooks.clone().restore(ctx);
            let result = hooks.and_then(|hooks| workers::receive(ctx, &hooks, inbound));
            let _ = result.catch(ctx).map_err(|error| print_error("arrival", &error));
        });
    }

    pub fn collect(&self, page: &mut Page) {
        let trees = page.dom.detached_trees();
        self.hook::<(), _>(page, "loosen", (trees,));
        self.tidy();
        let gone: Vec<u32> = self.hook(page, "settle", ()).unwrap_or_default();
        for node in gone.into_iter().filter_map(NodeId::from_raw) {
            page.dom.release(node);
        }
    }

    pub fn tidy(&self) {
        if let Some(shared) = self.family.shared.get().filter(|_| !self.family.is_running()) {
            shared.runtime.run_gc();
        }
    }

    pub fn heap_bytes(&self) -> usize {
        let used = self.family.shared.get().map_or(0, |shared| shared.used.get());

        used / self.family.engines.get().max(1) + self.budget.in_use()
    }

    pub fn reserved_bytes(&self) -> usize {
        self.budget.spent()
    }
}

pub fn load_parts<'js>(ctx: &Ctx<'js>, parts: &[u8]) -> rquickjs::Result<Object<'js>> {
    let module = unsafe { Module::load(ctx.clone(), parts) }?;
    let (module, finished) = module.eval()?;
    finished.finish::<()>()?;

    module.get("hooks")
}

fn set_up<'js>(ctx: &Ctx<'js>, halt: Halt, budget: Rc<Budget>, above: Option<Rc<Engine>>) -> rquickjs::Result<Object<'js>> {
    parking::start_thread(ctx, halt.clone(), false);
    let native = natives::table(ctx, halt, budget)?;
    let shared = match above {
        Some(above) => above.hooks.clone().restore(ctx)?.get("shared")?,
        None => Value::new_null(ctx.clone()),
    };
    native.set("shared", shared)?;

    ctx.globals().set("__native", native)?;

    load_parts(ctx, page_parts())
}

pub fn evaluate(ctx: &Ctx, source: &str, name: &str) -> rquickjs::Result<()> {
    let mut options = EvalOptions::default();
    options.strict = false;
    options.filename = Some(name.to_string());
    ctx.eval_with_options::<rquickjs::Value, _>(source, options).map(drop)
}

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, OnceLock};
use std::thread::Thread;
use std::time::{Duration, Instant};

use rquickjs::convert::List;
use rquickjs::loader::{ImportAttributes, Loader, Resolver};
use rquickjs::module::Declared;
use rquickjs::{CatchResultExt, Class, Coerced, Context, Ctx, FromJs, Function, IntoJs, Module, Object, Runtime, TypedArray, Value};
use url::Url;

use crate::bell::Bell;
use crate::broker;
use crate::compiler::{Handed, Outcome};
use crate::keys::{self, Key};
use crate::messages::{Answer, Caller, FromPage, Parcel, Purpose, Question, ServiceOrder, SocketNews, SocketOrder};
use crate::natives::{self, Bytes, Reply, define, view};
use crate::net::{Request, Response, decode_text};
use crate::page::Page;
use crate::parking;
use crate::records::{Ask, DataNews, DataOrder, Entry, Record, Wanted};
use crate::wasm::{Budget, Delivery, Halt};
use crate::services::is_script;
use crate::script::{self, Heap, is_logging, on_page};

const MOST_WORKERS: usize = 128;
const STACK: usize = 4 * 1024 * 1024;
const SCRIPT_STACK: usize = 2 * 1024 * 1024;
const HEAP_LIMIT: usize = 128 * 1024 * 1024;
const GC_THRESHOLD: usize = 512 * 1024;
const TIMER_LIMIT: usize = 10_000;
const IDLE: Duration = Duration::from_secs(3600);
const QUIET_IDS: u32 = 1 << 31;

pub enum Out {
    Request { id: u32, request: Request },
    Socket { id: u32, order: SocketOrder },
    Data { id: u32, order: DataOrder },
    Cast { name: String, parcel: Parcel },
    KeepBlob { address: String, kind: String, bytes: Vec<u8> },
    DropBlob(String),
    Compile { id: u32, bytes: Vec<u8> },
    Start { worker: u32, url: Url, is_module: bool, name: String },
    Stop(u32),
    Tell { worker: u32, parcel: Parcel },
    Service { id: u32, order: ServiceOrder },
}

pub type Code = Result<Handed, String>;

pub enum Errand {
    Out(Out),
    Post(Parcel),
    Failed(String),
    Woken(u32),
    Refused(u32),
    Ended,
}

pub enum Inbound {
    Answer { id: u32, reply: Reply },
    Socket { id: u32, news: SocketNews },
    Data { id: u32, news: DataNews },
    Cast { name: String, parcel: Parcel },
    Post { worker: u32, parcel: Parcel },
    Compiled { id: u32, result: Code },
    Woken { id: u32 },
    Failed { worker: u32, message: String },
    Service { id: u32, kind: String, detail: String, parcel: Parcel },
}

pub struct Arrival {
    pub page: u64,
    pub worker: u32,
    pub errand: Errand,
}

static LAST: AtomicU32 = AtomicU32::new(0);
static OFFICE: OnceLock<(Sender<Arrival>, Bell)> = OnceLock::new();

pub fn open_office(bell: Bell) -> Receiver<Arrival> {
    let (sender, arrivals) = channel();
    let _ = OFFICE.set((sender, bell));

    arrivals
}

struct Staff {
    boss: u32,
    duties: Sender<Inbound>,
    is_stopped: Arc<AtomicBool>,
    used: Arc<AtomicUsize>,
    thread: Thread,
}

impl Drop for Staff {
    fn drop(&mut self) {
        self.is_stopped.store(true, Ordering::SeqCst);
        self.thread.unpark();
    }
}

#[derive(Default)]
pub struct Workers {
    list: BTreeMap<u32, Staff>,
    service: Option<u32>,
}

impl Workers {
    pub fn bytes(&self) -> usize {
        self.list.values().map(|staff| staff.used.load(Ordering::Relaxed)).sum()
    }
}

pub struct Desk {
    page: u64,
    worker: u32,
    pub url: Url,
    pub service: String,
    is_service: bool,
    has_started: bool,
    has_script: bool,
    duties: Receiver<Inbound>,
    waiting: VecDeque<Inbound>,
    timers: Vec<(Instant, u32)>,
    opened: Instant,
    asked: u32,
    is_closing: bool,
    is_isolated: bool,
}

thread_local! {
    static DESK: RefCell<Option<Desk>> = const { RefCell::new(None) };
}

fn call_office(page: u64, worker: u32, errand: Errand) {
    if let Some((office, bell)) = OFFICE.get() {
        let _ = office.send(Arrival { page, worker, errand });
        bell.ring();
    }
}

pub fn on_desk<R: Default>(run: impl FnOnce(&mut Desk) -> R) -> R {
    DESK.with_borrow_mut(|desk| desk.as_mut().map(run)).unwrap_or_default()
}

impl Desk {
    fn send(&self, errand: Errand) {
        call_office(self.page, self.worker, errand);
    }

    fn join(&self, address: &str) -> Option<Url> {
        Url::parse(address).or_else(|_| self.url.join(address)).ok()
    }

    fn await_answer(&mut self, order: impl FnOnce(u32) -> Out, is_answer: impl Fn(&Inbound, u32) -> bool) -> Option<Inbound> {
        self.asked += 1;
        let wanted = QUIET_IDS | self.asked;
        self.send(Errand::Out(order(wanted)));
        loop {
            let inbound = self.duties.recv().ok()?;
            if is_answer(&inbound, wanted) {
                return Some(inbound);
            }

            self.waiting.push_back(inbound);
        }
    }

    fn fetch_now(&mut self, request: Request) -> Option<Reply> {
        let is_answer = |inbound: &Inbound, wanted: u32| matches!(inbound, Inbound::Answer { id, .. } if *id == wanted);
        match self.await_answer(|id| Out::Request { id, request }, is_answer)? {
            Inbound::Answer { reply, .. } => Some(reply),
            _ => None,
        }
    }

    fn compile_now(&mut self, bytes: Vec<u8>) -> Option<Code> {
        let is_answer = |inbound: &Inbound, wanted: u32| matches!(inbound, Inbound::Compiled { id, .. } if *id == wanted);
        match self.await_answer(|id| Out::Compile { id, bytes }, is_answer)? {
            Inbound::Compiled { result, .. } => Some(result),
            _ => None,
        }
    }

    fn source(&mut self, address: &str) -> Option<(Url, String)> {
        self.typed_source(address).map(|(url, source, _)| (url, source))
    }

    fn typed_source(&mut self, address: &str) -> Option<(Url, String, String)> {
        let url = self.join(address)?;
        let is_worker = !std::mem::replace(&mut self.has_script, true);
        let request = natives::script_call(url.clone(), "GET".to_string(), Vec::new(), None, "same-origin".to_string());
        let request = Request { is_worker, ..request };
        let (status, address, headers, body) = self.fetch_now(request)?;
        let kind = headers.iter().find(|pair| pair[0].eq_ignore_ascii_case("content-type")).map_or("", |pair| &pair[1]);
        let is_page = kind.to_ascii_lowercase().starts_with("text/html");

        (status < 400 && status > 0 && !is_page).then(|| (Url::parse(&address).unwrap_or(url), decode_text(&body, kind), kind.to_string()))
    }
}

pub fn is_worker() -> bool {
    DESK.with_borrow(Option::is_some)
}

pub fn delivered(result: Outcome, files: Vec<OwnedFd>) -> Code {
    let size = result?;
    let mut files = files.into_iter();
    let file = files.next().ok_or("the code got lost")?;

    Ok(Handed { file, size, board: files.next() })
}

pub fn compile_now(bytes: Vec<u8>) -> Code {
    let made = match is_worker() {
        true => on_desk(|desk| desk.compile_now(bytes)),
        false => {
            let page = on_page(|page| page.id);
            let answer = broker::ask(Question::Compile { page, bytes });

            answer.and_then(|(answer, files)| match answer {
                Answer::Compiled(result) => Some(delivered(result, files)),
                _ => None,
            })
        }
    };

    made.unwrap_or_else(|| Err("the compiler is gone".to_string()))
}

pub fn compile_later(id: u32, bytes: Vec<u8>) {
    send_out(Out::Compile { id, bytes });
}

pub fn may_share() -> bool {
    match is_worker() {
        true => on_desk(|desk| desk.is_isolated),
        false => on_page(|page| page.is_isolated),
    }
}

pub fn place() -> (u64, u32) {
    match is_worker() {
        true => on_desk(|desk| (desk.page, desk.worker)),
        false => (on_page(|page| page.id), 0),
    }
}

pub fn is_quiet(id: u32) -> bool {
    id & QUIET_IDS != 0
}

pub fn wake_call(page: u64, worker: u32, id: u32) -> parking::Call {
    Box::new(move || call_office(page, worker, Errand::Woken(id)))
}

pub fn send_out(out: Out) {
    match is_worker() {
        true => on_desk(|desk| desk.send(Errand::Out(out))),
        false => on_page(|page| page.carry_out(0, out)),
    }
}

struct Modules;

impl Resolver for Modules {
    fn resolve<'js>(&mut self, _: &Ctx<'js>, base: &str, name: &str, _: Option<ImportAttributes<'js>>) -> rquickjs::Result<String> {
        if on_desk(|desk| desk.is_service && desk.has_started) {
            return Err(rquickjs::Error::new_resolving_message(base, name, "service workers can't load modules later on"));
        }

        let resolved = Url::parse(name).or_else(|_| Url::parse(base)?.join(name));

        resolved.map(String::from).map_err(|_| rquickjs::Error::new_resolving(base, name))
    }
}

impl Loader for Modules {
    fn load<'js>(&mut self, ctx: &Ctx<'js>, name: &str, attributes: Option<ImportAttributes<'js>>) -> rquickjs::Result<Module<'js, Declared>> {
        let (_, source) = on_desk(|desk| desk.source(name)).ok_or_else(|| rquickjs::Error::new_loading(name))?;
        let is_json = attributes.and_then(|attributes| attributes.get_type().ok().flatten()).is_some_and(|kind| kind == "json");

        script::declare(ctx, name, match is_json {
            true => format!("export default {source}"),
            false => source,
        })
    }
}

pub fn receive<'js>(ctx: &Ctx<'js>, hooks: &Object<'js>, inbound: Inbound) -> rquickjs::Result<()> {
    let hook = |name: &str| hooks.get::<_, Function>(name);
    let all = |parts: Vec<Vec<u8>>| parts.into_iter().map(Bytes).collect::<Vec<_>>();
    match inbound {
        Inbound::Answer { id, reply } => {
            let (status, url, headers, body) = reply;

            hook("respond")?.call((id, status, url, headers, Bytes(body)))
        }
        Inbound::Socket { id, news } => {
            let socket = hook("socket")?;
            match news {
                SocketNews::Opened { protocol } => socket.call((id, "open", protocol)),
                SocketNews::Text(text) => {
                    let size = text.len();
                    socket.call::<_, ()>((id, "message", text))?;
                    send_out(Out::Socket { id, order: SocketOrder::Taken(size) });

                    Ok(())
                }
                SocketNews::Bytes(bytes) => {
                    let size = bytes.len();
                    socket.call::<_, ()>((id, "message", Bytes(bytes)))?;
                    send_out(Out::Socket { id, order: SocketOrder::Taken(size) });

                    Ok(())
                }
                SocketNews::Sent(count) => socket.call((id, "sent", count as f64)),
                SocketNews::Closed { code, reason, is_clean, has_failed } => {
                    socket.call((id, "close", List((code, reason, is_clean, has_failed))))
                }
            }
        }
        Inbound::Data { id, news } => {
            let (kind, detail) = describe(ctx, news)?;

            hook("data")?.call((id, kind, detail))
        }
        Inbound::Cast { name, parcel } => hook("cast")?.call((name, parcel.text, all(parcel.parts))),
        Inbound::Compiled { id, result } => {
            let compiled = hook("compiled")?;
            match result {
                Ok(code) => compiled.call((id, Class::instance(ctx.clone(), Delivery(Cell::new(Some(code))))?)),
                Err(reason) => compiled.call((id, reason)),
            }
        }
        Inbound::Woken { id } => hook("woken")?.call((id,)),
        Inbound::Service { id, kind, detail, parcel } => hook("service")?.call((kind, id, detail, parcel.text, all(parcel.parts), parcel.port)),
        Inbound::Failed { worker, message } => hook("workerFailed")?.call((worker, message)),
        Inbound::Post { worker, parcel } => hook("arrived")?.call((worker, parcel.text, all(parcel.parts), parcel.port)),
    }
}

fn describe<'js>(ctx: &Ctx<'js>, news: DataNews) -> rquickjs::Result<(&'static str, Value<'js>)> {
    let span = |from: u64, to: Option<u64>| vec![Some(from as f64), to.map(|to| to as f64)];

    Ok(match news {
        DataNews::Opened { version, schema, upgrade } => {
            ("opened", List((version as f64, schema, upgrade.map(|version| version as f64))).into_js(ctx)?)
        }
        DataNews::Changing { from, to } => ("changing", span(from, to).into_js(ctx)?),
        DataNews::Blocked { from, to } => ("blocked", span(from, to).into_js(ctx)?),
        DataNews::Dropped { version } => ("dropped", (version as f64).into_js(ctx)?),
        DataNews::Names(names) => {
            let pairs: Vec<_> = names.into_iter().map(|(name, version)| List((name, version as f64))).collect();

            ("names", pairs.into_js(ctx)?)
        }
        DataNews::Key(key) => ("key", Bytes(key).into_js(ctx)?),
        DataNews::Found(records) => {
            let rows: Vec<_> = records.into_iter().map(row).collect();

            ("found", rows.into_js(ctx)?)
        }
        DataNews::Count(count) => ("count", count.into_js(ctx)?),
        DataNews::Done => ("done", Value::new_undefined(ctx.clone())),
        DataNews::Failed(name) => ("failed", name.into_js(ctx)?),
    })
}

type Row = List<(Bytes, Bytes, String, Vec<Bytes>)>;

fn row(record: Record) -> Row {
    let (text, parts): (String, Vec<Vec<u8>>) = postcard::from_bytes(&record.value).unwrap_or_default();

    List((Bytes(record.key), Bytes(record.primary), text, parts.into_iter().map(Bytes).collect()))
}

pub fn copies(parts: Vec<TypedArray<u8>>) -> Vec<Vec<u8>> {
    parts.iter().map(|part| view(part).to_vec()).collect()
}

fn data(id: u32, order: DataOrder) {
    send_out(Out::Data { id, order });
}

struct Link(Entry);

impl<'js> FromJs<'js> for Link {
    fn from_js(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<Link> {
        let List((index, key, is_unique)): List<(u32, TypedArray<u8>, bool)> = List::from_js(ctx, value)?;

        Ok(Link(Entry { index, key: view(&key).to_vec(), is_unique }))
    }
}

type Span<'js> = List<(u32, u32, TypedArray<'js, u8>, TypedArray<'js, u8>)>;

fn define_data(native: &Object) {
    define(native, "packKey", |key: Key| Bytes(key.0));
    define(native, "unpackKey", keys::unpack);
    define(native, "dataQuota", || crate::vault::VAULT_LIMIT as f64);
    define(native, "dataOpen", |id: u32, name: String, version: f64| {
        data(id, DataOrder::Open { name, version: (version > 0.0).then_some(version as u64) })
    });
    define(native, "dataDrop", |id: u32, name: String| data(id, DataOrder::Drop { name }));
    define(native, "dataList", |id: u32| data(id, DataOrder::List));
    define(native, "dataHeard", |id: u32| data(id, DataOrder::Heard));
    define(native, "dataClose", |id: u32| data(id, DataOrder::Close));
    define(native, "dataBegin", |id: u32, connection: u32, stores: Vec<u32>, writes: bool| {
        data(id, DataOrder::Begin { connection, stores, writes })
    });
    define(native, "dataCommit", |id: u32, schema: Option<String>| data(id, DataOrder::Commit { schema }));
    define(native, "dataAbort", |id: u32| data(id, DataOrder::Abort));
    define(native, "dataPut", |id: u32, deal: u32, store: u32, key: Option<TypedArray<u8>>, rules: Vec<bool>, value: List<(String, Vec<TypedArray<u8>>)>, links: Vec<Link>| {
        let List((text, parts)) = value;
        let value = postcard::to_stdvec(&(text, copies(parts))).unwrap_or_default();
        let is_set = |at: usize| rules.get(at).copied().unwrap_or(false);
        let ask = Ask::Put {
            store,
            key: key.map(|key| view(&key).to_vec()),
            generates: is_set(0),
            only_new: is_set(1),
            value,
            entries: links.into_iter().map(|link| link.0).collect(),
        };
        data(id, DataOrder::Run { deal, ask });
    });
    define(native, "dataFind", |id: u32, deal: u32, span: Span, way: Vec<bool>, count: u32, wanted: u32| {
        let List((store, index, from, to)) = span;
        let wanted = match wanted {
            0 => Wanted::Keys,
            1 => Wanted::Values,
            _ => Wanted::Count,
        };
        let is_set = |at: usize| way.get(at).copied().unwrap_or(false);
        let (backwards, once) = (is_set(0), is_set(1));
        let (from, to) = (view(&from).to_vec(), view(&to).to_vec());
        data(id, DataOrder::Run { deal, ask: Ask::Find { store, index, from, to, backwards, once, count, wanted } });
    });
    define(native, "dataDelete", |id: u32, deal: u32, span: Span| {
        let List((store, _, from, to)) = span;
        data(id, DataOrder::Run { deal, ask: Ask::Delete { store, from: view(&from).to_vec(), to: view(&to).to_vec() } });
    });
    define(native, "dataFill", |id: u32, deal: u32, store: u32, primary: TypedArray<u8>, links: Vec<Link>| {
        let entries = links.into_iter().map(|link| link.0).collect();
        data(id, DataOrder::Run { deal, ask: Ask::Fill { store, primary: view(&primary).to_vec(), entries } });
    });
    define(native, "dataForget", |id: u32, deal: u32, store: u32, index: Option<u32>| {
        data(id, DataOrder::Run { deal, ask: Ask::Forget { store, index } })
    });
}

pub fn define_links(native: &Object) {
    let socket = |id: u32, order: SocketOrder| send_out(Out::Socket { id, order });
    define(native, "openSocket", move |id: u32, address: String, protocols: Vec<String>| {
        if let Ok(url) = Url::parse(&address) {
            socket(id, SocketOrder::Open { url, protocols });
        }
    });
    define(native, "sendText", move |id: u32, text: String| socket(id, SocketOrder::Text(text)));
    define(native, "sendBytes", move |id: u32, bytes: TypedArray<u8>| socket(id, SocketOrder::Bytes(view(&bytes).to_vec())));
    define(native, "closeSocket", move |id: u32, code: Option<u16>, reason: String| socket(id, SocketOrder::Close { code, reason }));
    define(native, "cast", |name: String, text: String, parts: Vec<TypedArray<u8>>| {
        send_out(Out::Cast { name, parcel: Parcel { text, parts: copies(parts), port: String::new() } })
    });
    define(native, "keepBlob", |address: String, kind: String, bytes: TypedArray<u8>| {
        send_out(Out::KeepBlob { address, kind, bytes: view(&bytes).to_vec() })
    });
    define(native, "dropBlob", |address: String| send_out(Out::DropBlob(address)));
    define(native, "startWorker", start_worker);
    define(native, "stopWorker", |id: u32| send_out(Out::Stop(id)));
    define(native, "postWorker", |id: u32, text: String, parts: Vec<TypedArray<u8>>, port: String| {
        send_out(Out::Tell { worker: id, parcel: Parcel { text, parts: copies(parts), port } })
    });
    define_data(native);
}

fn start_worker(address: String, is_module: bool, name: String) -> u32 {
    let (url, home) = match is_worker() {
        true => on_desk(|desk| Some((desk.join(&address)?, desk.url.clone()))),
        false => on_page(|page| Some((page.join(&address)?, page.url.clone()))),
    }
    .unzip();
    let is_near = |url: &Url| matches!(url.scheme(), "blob" | "data") || home.is_some_and(|home| url.origin() == home.origin());
    let Some(url) = url.filter(is_near) else {
        return 0;
    };

    let worker = LAST.fetch_add(1, Ordering::Relaxed) + 1;
    send_out(Out::Start { worker, url, is_module, name });

    worker
}

impl Workers {
    fn tell(&self, worker: u32, inbound: Inbound) {
        if let Some(staff) = self.list.get(&worker) {
            let _ = staff.duties.send(inbound);
        }
    }
}

impl Page {
    fn start_worker(&mut self, boss: u32, worker: u32, url: Url, is_module: bool, name: String) -> bool {
        let is_service = self.workers.service == Some(worker);
        if self.workers.list.len() >= MOST_WORKERS {
            return false;
        }

        let (duties, queue) = channel();
        let (is_stopped, used) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let desk = Desk {
            has_script: false,
            page: self.id,
            worker,
            url,
            service: self.service.clone(),
            is_service,
            has_started: false,
            duties: queue,
            waiting: VecDeque::new(),
            timers: Vec::new(),
            opened: Instant::now(),
            asked: 0,
            is_closing: false,
            is_isolated: self.is_isolated,
        };
        let plan = Plan { is_module, name, is_stopped: is_stopped.clone(), used: used.clone() };
        let work = move || {
            DESK.set(Some(desk));
            run(plan);
            on_desk(|desk| desk.send(Errand::Ended));
        };
        let Ok(started) = std::thread::Builder::new().stack_size(STACK).spawn(work) else {
            return false;
        };

        let thread = started.thread().clone();
        self.workers.list.insert(worker, Staff { boss, duties, is_stopped, used, thread });

        true
    }

    pub fn start_service(&mut self, url: Url, is_module: bool) {
        let worker = LAST.fetch_add(1, Ordering::Relaxed) + 1;
        self.workers.service = Some(worker);
        self.start_worker(0, worker, url, is_module, String::new());
    }

    pub fn receive_service(&mut self, inbound: Inbound) {
        self.receive(self.workers.service.unwrap_or(0), inbound);
    }

    fn stop_worker(&mut self, worker: u32) {
        if self.workers.list.remove(&worker).is_some() {
            self.outbox.tell(FromPage::Data { page: self.id, caller: Caller { worker, id: 0 }, order: DataOrder::Leave });
        }

        let team: Vec<u32> = self.workers.list.iter().filter(|(_, staff)| staff.boss == worker).map(|(id, _)| *id).collect();
        team.into_iter().for_each(|id| self.stop_worker(id));
    }

    pub fn carry_out(&mut self, worker: u32, out: Out) {
        let page = self.id;
        match out {
            Out::Request { id, request } => self.send_request(Purpose::Errand(Caller { worker, id }), request),
            Out::Socket { id, order } => self.outbox.tell(FromPage::Socket { page, caller: Caller { worker, id }, order }),
            Out::Data { id, order } => self.outbox.tell(FromPage::Data { page, caller: Caller { worker, id }, order }),
            Out::Cast { name, parcel } => {
                for (other, staff) in self.workers.list.iter().filter(|(other, _)| **other != worker) {
                    let _ = (other, staff.duties.send(Inbound::Cast { name: name.clone(), parcel: parcel.clone() }));
                }

                if worker != 0 {
                    self.receive(0, Inbound::Cast { name: name.clone(), parcel: parcel.clone() });
                }

                if !self.framing.as_ref().is_some_and(|framing| framing.is_foreign) {
                    self.outbox.cast(page, name, parcel);
                }
            }
            Out::KeepBlob { address, kind, bytes } => drop(self.blobs.insert(address, (kind, bytes))),
            Out::DropBlob(address) => drop(self.blobs.remove(&address)),
            Out::Start { worker: new, url, is_module, name } => {
                if !self.start_worker(worker, new, url, is_module, name) {
                    call_office(self.id, worker, Errand::Refused(new));
                }
            }
            Out::Stop(id) => self.stop_worker(id),
            Out::Tell { worker, parcel } => self.workers.tell(worker, Inbound::Post { worker: 0, parcel }),
            Out::Service { id, order } => self.outbox.tell(FromPage::Service { page, id, order }),
            Out::Compile { id, bytes } => self.outbox.tell(FromPage::Compile { page, caller: Caller { worker, id }, bytes }),
        }
    }

    pub fn hear_cast(&mut self, name: &str, parcel: &Parcel) {
        if self.framing.as_ref().is_some_and(|framing| framing.is_foreign) {
            return;
        }

        let cast = || Inbound::Cast { name: name.to_string(), parcel: parcel.clone() };
        self.workers.list.values().for_each(|staff| drop(staff.duties.send(cast())));
        self.receive(0, cast());
    }

    pub fn receive(&mut self, worker: u32, inbound: Inbound) {
        match worker {
            0 => self.hear(inbound),
            _ => self.workers.tell(worker, inbound),
        }
    }

    pub fn answer_worker(&mut self, caller: Caller, response: Option<Response>) {
        self.workers.tell(caller.worker, Inbound::Answer { id: caller.id, reply: natives::reply(response) });
    }

    pub fn worker_said(&mut self, worker: u32, errand: Errand) {
        let boss = self.workers.list.get(&worker).map(|staff| staff.boss);
        let Some(boss) = boss.or((worker == 0).then_some(0)) else {
            return;
        };

        match errand {
            Errand::Out(out) => self.carry_out(worker, out),
            Errand::Post(parcel) => self.receive(boss, Inbound::Post { worker, parcel }),
            Errand::Failed(message) => self.receive(boss, Inbound::Failed { worker, message }),
            Errand::Woken(id) => self.receive(worker, Inbound::Woken { id }),
            Errand::Refused(new) => self.receive(worker, Inbound::Failed { worker: new, message: "Too many workers.".to_string() }),
            Errand::Ended => self.stop_worker(worker),
        }
    }
}

struct Plan {
    is_module: bool,
    name: String,
    is_stopped: Arc<AtomicBool>,
    used: Arc<AtomicUsize>,
}

fn run_script(ctx: Ctx, address: String) -> rquickjs::Result<bool> {
    let fits = |kind: &str| !on_desk(|desk| desk.is_service) || is_script(kind);
    let found = on_desk(|desk| desk.typed_source(&address)).filter(|(_, _, kind)| fits(kind));
    let Some((url, source, _)) = found else {
        return Ok(false);
    };

    script::evaluate(&ctx, &source, url.as_str()).map(|()| true)
}

fn define_worker(native: &Object, name: String) {
    define(native, "workerName", move || name.clone());
    define(native, "isService", || on_desk(|desk| desk.is_service));
    define(native, "clock", || on_desk(|desk| desk.opened.elapsed().as_secs_f64() * 1000.0));
    define(native, "address", || on_desk(|desk| desk.url.to_string()));
    define(native, "base", || on_desk(|desk| desk.url.to_string()));
    define(native, "timer", |id: u32, delay: f64| {
        on_desk(|desk| {
            if desk.timers.len() < TIMER_LIMIT {
                desk.timers.push((Instant::now() + Duration::from_micros((delay.clamp(0.0, 1e9) * 1000.0) as u64), id));
            }
        })
    });
    define(native, "request", |id: u32, method: String, address: String, headers: Vec<Vec<String>>, body: Option<TypedArray<u8>>, trust: String, manner: String| {
        let body = body.map(|body| view(&body).to_vec());
        on_desk(|desk| {
            if let Some(url) = desk.join(&address) {
                let request = natives::script_call(url, method, headers, body, trust).in_manner(&manner);
                desk.send(Errand::Out(Out::Request { id, request }));
            }
        });
    });
    define(native, "requestNow", |method: String, address: String, headers: Vec<Vec<String>>, body: Option<TypedArray<u8>>, trust: String| {
        let body = body.map(|body| view(&body).to_vec());
        let reply = on_desk(|desk| {
            let url = desk.join(&address)?;

            desk.fetch_now(natives::script_call(url, method, headers, body, trust))
        });
        let (status, url, headers, body) = reply.unwrap_or_default();

        List((status, url, headers, Bytes(body)))
    });
    define(native, "runScript", run_script);
    define(native, "postOut", |text: String, parts: Vec<TypedArray<u8>>, port: String| {
        let parcel = Parcel { text, parts: copies(parts), port };
        on_desk(|desk| desk.send(Errand::Post(parcel)));
    });
    define(native, "fail", |message: String| on_desk(|desk| desk.send(Errand::Failed(message))));
    define(native, "finish", || on_desk(|desk| desk.is_closing = true));
}

fn settle(ctx: &Ctx) {
    while !on_desk(|desk| desk.is_closing) {
        match ctx.drain_jobs() {
            Ok(_) => return,
            Err(_) if is_logging() => eprintln!("worker: {:?}", ctx.catch()),
            Err(_) => drop(ctx.catch()),
        }
    }
}

fn report<'js>(ctx: &Ctx<'js>, hooks: &Object<'js>, error: rquickjs::Error) {
    let thrown = match error.is_exception() {
        true => ctx.catch(),
        false => error.to_string().into_js(ctx).unwrap_or_else(|_| Value::new_undefined(ctx.clone())),
    };
    let _ = hooks.get::<_, Function>("report").and_then(|report| report.call::<_, ()>((thrown,)));
}

fn begin<'js>(ctx: &Ctx<'js>, hooks: &Object<'js>, plan: &Plan) -> bool {
    let address = on_desk(|desk| desk.url.to_string());
    let Some((url, source)) = on_desk(|desk| desk.source(&address)) else {
        give_up("The worker's script could not be loaded.".to_string());
        return false;
    };

    on_desk(|desk| desk.has_started = !plan.is_module);
    let result = match plan.is_module {
        true => script::declare(ctx, url.as_str(), source).and_then(|module| module.eval()).map(|(_, done)| Some(done)),
        false => script::evaluate(ctx, &source, url.as_str()).map(|()| None),
    };
    let is_service = on_desk(|desk| desk.is_service);
    let result = match (result, is_service) {
        (Ok(Some(done)), true) => {
            settle(ctx);
            done.result::<Value>().unwrap_or(Err(rquickjs::Error::WouldBlock)).map(drop)
        }
        (result, _) => result.map(drop),
    };
    if let (Err(error), true) = (&result, is_service) {
        let reason = match error.is_exception() {
            true => Coerced::<String>::from_js(ctx, ctx.catch()).map_or(String::new(), |text| text.0),
            false => error.to_string(),
        };
        give_up(reason);
        return false;
    }

    if let Err(error) = result {
        report(ctx, hooks, error);
    }

    settle(ctx);
    if is_service {
        on_desk(|desk| desk.has_started = true);
        let _ = hooks.get::<_, Function>("serviceStarted").and_then(|started| started.call::<_, ()>(()));
    }

    true
}

fn give_up(reason: String) {
    on_desk(|desk| match desk.is_service {
        true => desk.send(Errand::Out(Out::Service { id: 0, order: ServiceOrder::Broken(reason) })),
        false => desk.send(Errand::Failed(reason)),
    });
}

fn next_duty() -> Result<Option<Inbound>, ()> {
    DESK.with_borrow_mut(|desk| {
        let desk = desk.as_mut().ok_or(())?;
        if desk.is_closing {
            return Err(());
        }

        if let Some(duty) = desk.waiting.pop_front() {
            return Ok(Some(duty));
        }

        let due = desk.timers.iter().map(|(due, _)| *due).min();
        let patience = due.map_or(IDLE, |due| due.saturating_duration_since(Instant::now()));
        match desk.duties.recv_timeout(patience) {
            Ok(duty) => Ok(Some(duty)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(()),
        }
    })
}

fn due_timers() -> Vec<u32> {
    on_desk(|desk| {
        let now = Instant::now();
        let (mut due, later): (Vec<_>, Vec<_>) = std::mem::take(&mut desk.timers).into_iter().partition(|(due, _)| *due <= now);
        desk.timers = later;
        due.sort_by_key(|(due, _)| *due);

        due.into_iter().map(|(_, id)| id).collect()
    })
}

fn work(ctx: &Ctx, plan: Plan, used: &Cell<usize>, budget: &Rc<Budget>) -> rquickjs::Result<()> {
    let is_stopped = plan.is_stopped.clone();
    let halt: Halt = Rc::new(move || is_stopped.load(Ordering::SeqCst));
    parking::start_thread(ctx, halt.clone(), true);
    let native = natives::table(ctx, halt, budget.clone())?;
    define_worker(&native, plan.name.clone());
    ctx.globals().set("__native", native)?;
    let hooks = script::load_parts(ctx, script::worker_parts())?;
    if !begin(ctx, &hooks, &plan) {
        return Ok(());
    }

    loop {
        plan.used.store(used.get() + budget.in_use(), Ordering::Relaxed);
        let Ok(duty) = next_duty() else {
            return Ok(());
        };

        let result = duty.map_or(Ok(()), |duty| receive(ctx, &hooks, duty));
        if let Err(error) = result {
            report(ctx, &hooks, error);
        }

        settle(ctx);
        for id in due_timers() {
            let result = hooks.get::<_, Function>("timer").and_then(|timer| timer.call::<_, ()>((id,)));
            if let Err(error) = result {
                report(ctx, &hooks, error);
            }

            settle(ctx);
        }
    }
}

fn run(plan: Plan) {
    let used = Rc::new(Cell::new(0));
    let Ok(runtime) = Runtime::new_with_alloc(Heap::new(used.clone())) else {
        return;
    };

    runtime.set_memory_limit(HEAP_LIMIT);
    runtime.set_max_stack_size(SCRIPT_STACK);
    runtime.set_gc_threshold(GC_THRESHOLD);
    runtime.set_loader(Modules, Modules);
    let is_stopped = plan.is_stopped.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || is_stopped.load(Ordering::Relaxed))));
    let Ok(context) = Context::full(&runtime) else {
        return;
    };

    context.with(|ctx| {
        let budget = Rc::new(Budget::default());
        let done = work(&ctx, plan, &used, &budget).catch(&ctx);
        budget.end();
        if let (Err(error), true) = (done, is_logging()) {
            eprintln!("worker: {error}");
        }

        parking::leave(place());
    });
}

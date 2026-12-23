use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use url::Url;

use crate::cards;
use crate::forge::Forge;
use crate::fontconfig;
use crate::messages::{Answer, Caller, FontQuery, FrameOrder, FromPage, Opening, Purpose, Question, SPARE_IDS, SocketNews, SocketOrder, ToPage};
use crate::net::{self, Fence, Mode, Pool, Request, Response};
use crate::player::{self, Player};
use crate::records::{self, DataNews, DataOrder};
use crate::services::{SERVICE_PAGES, Services, Verdict, Visit, client_name};
use crate::sandbox::{Role, Zygote};
use crate::sockets::{Call, Line, MOST_SOCKETS};
use crate::wire::Wire;
use crate::workers::is_quiet;

const THREAD_STACK: usize = 256 * 1024;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub enum Event {
    Document { page: u64, result: Result<Response, String> },
    Page { process: u64, message: FromPage },
    Gone { process: u64 },
}

const MOST_CARDS: usize = 4;
const HOPS: usize = 8;

type Outgoing = (ToPage, Vec<OwnedFd>);

#[derive(Clone)]
pub struct Owner {
    pub url: Url,
    pub is_foreign: bool,
    pub fence: Fence,
    pub controller: Option<Url>,
    pub is_framed: bool,
}

pub struct Process {
    pub id: u64,
    pid: AtomicI32,
    site: String,
    pages: Mutex<HashMap<u64, Owner>>,
    pub players: Mutex<HashMap<(u64, u32), Arc<Player>>>,
    lines: Mutex<HashMap<(u64, Caller), Arc<Line>>>,
    records: Mutex<Option<records::Orders>>,
    cards: Mutex<Vec<i32>>,
    pub services: Arc<Services>,
    out: Mutex<Sender<Outgoing>>,
    wire: Wire,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.wire.close();
    }
}

impl Process {
    pub fn site(&self) -> &str {
        &self.site
    }

    pub fn send(&self, message: ToPage) {
        self.send_with(message, Vec::new());
    }

    pub fn send_with(&self, message: ToPage, files: Vec<OwnedFd>) {
        let _ = self.out.lock().unwrap().send((message, files));
    }

    pub fn bytes(&self) -> usize {
        let players: usize = self.players.lock().unwrap().values().map(|player| player.bytes()).sum();

        let cards: usize = self.cards.lock().unwrap().iter().map(|pid| crate::memory::process_bytes(Some(*pid))).sum();

        crate::memory::process_bytes(Some(self.pid.load(Ordering::Relaxed))) + players + cards
    }

    fn card(&self) -> Vec<OwnedFd> {
        let mut cards = self.cards.lock().unwrap();
        cards.retain(|pid| std::path::Path::new(&format!("/proc/{pid}")).exists());
        if cards.len() >= MOST_CARDS {
            return Vec::new();
        }

        let Some(card) = cards::start() else {
            return Vec::new();
        };

        cards.push(card.pid);

        vec![card.file]
    }

    fn pages(&self) -> MutexGuard<'_, HashMap<u64, Owner>> {
        self.pages.lock().unwrap()
    }

    pub fn adopt(&self, page: u64, owner: Owner) {
        self.pages().insert(page, owner);
    }

    fn adopt_inner(&self, page: u64, inner: u64) -> bool {
        let mut pages = self.pages();
        let is_own = inner / SPARE_IDS == page / SPARE_IDS && inner % SPARE_IDS != 0 && !pages.contains_key(&inner);
        let owner = pages.get(&page).filter(|_| is_own).cloned().map(|owner| Owner { is_framed: true, ..owner });

        owner.map(|owner| pages.insert(inner, owner)).is_some()
    }

    pub fn owner(&self, page: u64) -> Option<Owner> {
        self.pages().get(&page).cloned()
    }

    pub fn owners(&self) -> Vec<(u64, Owner)> {
        self.pages().iter().map(|(page, owner)| (*page, owner.clone())).collect()
    }

    pub fn control(&self, page: u64, scope: &Url) {
        if let Some(owner) = self.pages().get_mut(&page) {
            owner.controller = Some(scope.clone());
        }
    }

    pub fn page_url(&self, page: u64) -> Option<Url> {
        self.pages().get(&page).map(|owner| owner.url.clone())
    }

    fn cookie_url(&self, page: u64) -> Option<Url> {
        self.pages().get(&page).filter(|owner| !owner.is_foreign).map(|owner| owner.url.clone())
    }

    pub fn release(self: &Arc<Self>, page: u64) {
        let owner = self.pages().remove(&page);
        self.players.lock().unwrap().retain(|(owner, _), _| *owner != page);
        self.lines.lock().unwrap().retain(|(owner, _), _| *owner != page);
        if let Some(records) = &*self.records.lock().unwrap() {
            let _ = records.send((page, None, DataOrder::Leave));
        }

        self.send(ToPage::Close { page });
        if let Some(owner) = owner {
            self.services.left(self, &owner);
        }
    }

    pub fn welcome(self: &Arc<Self>, owner: &mut Owner, opening: &mut Opening) {
        self.services.welcome(self, owner, opening);
    }

    pub fn hang_up(&self, page: u64, caller: Caller) {
        self.lines.lock().unwrap().remove(&(page, caller));
    }

    pub fn owns_address(&self, url: &Url) -> bool {
        site_key(url, 0) == self.site
    }

    pub fn moved(&self, page: u64, url: &Url) {
        if let Some(known) = self.pages().get_mut(&page) {
            known.url = url.clone();
        }
    }
}

fn site_key(url: &Url, page: u64) -> String {
    match url.scheme() {
        "http" | "https" => url.origin().ascii_serialization(),
        "file" | "tarn" => url.scheme().to_string(),
        scheme => format!("{scheme}:{page}"),
    }
}

pub fn may_open(from: &Url, target: &Url) -> bool {
    match target.scheme() {
        "http" | "https" => true,
        "file" | "tarn" => from.scheme() == target.scheme(),
        _ => false,
    }
}

fn may_load(owner: &Url, request: &Request, is_active: bool) -> Result<(), &'static str> {
    if !may_open(owner, &request.url) {
        return Err("a web page can't open this address");
    }

    if owner.scheme() == "https" && request.url.scheme() == "http" && is_active {
        return Err("a secure page can't load this over an open connection");
    }

    Ok(())
}

pub fn vet(owner: &Url, purpose: Option<&Purpose>, request: Request) -> Result<Request, &'static str> {
    may_load(owner, &request, !matches!(purpose, Some(Purpose::Image(_) | Purpose::Icon | Purpose::Film)))?;

    let is_script = matches!(purpose, None | Some(Purpose::Request(_) | Purpose::Errand(_)));
    let is_shared = matches!(purpose, Some(Purpose::Image(_))) && request.mode == Mode::Script;
    let mode = match is_script || is_shared {
        true => Mode::Script,
        false => Mode::Embed,
    };
    if !is_script {
        return Ok(Request { owner: Some(owner.clone()), mode, trust: request.trust, policy: request.policy, ..Request::get(request.url) });
    }

    Ok(Request { owner: Some(owner.clone()), mode, refresh: false, ..request })
}

struct Shared {
    pool: Pool,
    services: Arc<Services>,
    forge: Forge,
    events: Sender<Event>,
    wake: Wake,
}

impl Shared {
    fn tell(&self, event: Event) {
        let _ = self.events.send(event);
        (self.wake)();
    }
}

pub struct Host {
    zygote: Arc<Zygote>,
    shared: Arc<Shared>,
    processes: Vec<Weak<Process>>,
    next: AtomicU64,
}

fn open_font(query: &FontQuery) -> (Answer, Vec<OwnedFd>) {
    let nothing = || (Answer::Font { found: None, size: 0 }, Vec::new());
    let Some(mut found) = fontconfig::find(query) else {
        return nothing();
    };

    let Ok(file) = std::fs::File::open(&found.path) else {
        return nothing();
    };

    let size = file.metadata().map_or(0, |info| info.len() as usize);
    found.path = format!("{:016x}", net::hash_text(&found.path));

    (Answer::Font { found: Some(found), size }, vec![file.into()])
}

fn answer(process: &Arc<Process>, shared: &Arc<Shared>, question: Question) {
    match question {
        Question::Font(query) => {
            let (answer, files) = open_font(&query);
            process.send_with(ToPage::Answer(answer), files);
        }
        Question::Cookies { page } => {
            let url = process.cookie_url(page);
            let text = url.map_or(String::new(), |url| net::script_cookies(&url));
            process.send(ToPage::Answer(Answer::Cookies(text)));
        }
        Question::Fetch { page, request } => {
            let reply = |result| ToPage::Answer(Answer::Fetched(result));
            load(process, shared, page, None, request, reply);
        }
        Question::Compile { page, bytes } => {
            if process.pages().contains_key(&page) {
                shared.forge.order(process, bytes, |result| ToPage::Answer(Answer::Compiled(result)));
                return;
            }

            process.send(ToPage::Answer(Answer::Compiled(Err("this page is closed".to_string()))));
        }
        Question::Graphics => process.send_with(ToPage::Answer(Answer::Graphics), process.card()),
    }
}

fn direct_line(process: &Arc<Process>, page: u64, caller: Caller, order: SocketOrder) {
    let mut lines = process.lines.lock().unwrap();
    let SocketOrder::Open { url, protocols } = order else {
        if let Some(line) = lines.get(&(page, caller)) {
            line.order(order);
        }

        return;
    };

    let owner = process.pages().get(&page).cloned();
    let Some(owner) = owner.filter(|_| lines.len() < MOST_SOCKETS && !lines.contains_key(&(page, caller))) else {
        process.send(ToPage::Socket { page, caller, news: SocketNews::Closed { code: 1006, reason: String::new(), is_clean: false, has_failed: true } });
        return;
    };

    lines.insert((page, caller), Call { url, protocols, owner, page, caller }.start(process));
}

fn keep_records(process: &Arc<Process>, page: u64, caller: Caller, order: DataOrder) {
    let Some(owner) = process.pages().get(&page).cloned() else {
        return;
    };

    if owner.is_foreign || owner.url.scheme() == "about" {
        process.send(ToPage::Data { page, caller, news: DataNews::Failed("SecurityError".to_string()) });
        return;
    }

    let mut records = process.records.lock().unwrap();
    let orders = records.get_or_insert_with(|| records::start(process, &owner.url));
    let _ = orders.send((page, Some(caller), order));
}

fn load(
    process: &Arc<Process>,
    shared: &Arc<Shared>,
    page: u64,
    purpose: Option<&Purpose>,
    request: Request,
    reply: impl FnOnce(Result<Response, String>) -> ToPage + Send + 'static,
) {
    let owner = process.pages().get(&page).cloned();
    let vetted = owner.ok_or("this page is closed").and_then(|owner| {
        let request = vet(&owner.url, purpose, request)?;

        Ok(Request { private: owner.is_foreign || request.private, fence: owner.fence, ..request })
    });
    let request = match vetted {
        Ok(request) => request,
        Err(reason) => {
            if std::env::var_os("TARN_LOG").is_some() {
                eprintln!("refused: {reason}");
            }

            process.send(reply(Err(reason.to_string())));
            return;
        }
    };

    let named = visited(purpose, &request);
    let (kind, told_mode) = match named {
        Some((kind, mode)) if request.told_mode.is_empty() => (kind, mode.to_string()),
        Some((kind, _)) => (kind, request.told_mode.clone()),
        None => ("", request.told_mode.clone()),
    };
    let request = Request { kind: kind.to_string(), told_mode, ..request };
    let owner = process.owner(page);
    let is_kept = page >= SERVICE_PAGES && matches!(purpose, Some(Purpose::Errand(caller)) if is_quiet(caller.id));
    let stored = is_kept.then(|| shared.services.stored(process, page, &request.url)).flatten();
    if let Some(response) = stored {
        process.send(reply(Ok(response)));
        return;
    }

    let is_own_worker = page < SERVICE_PAGES && request.is_worker && shared.services.covers(process.site(), &request.url);
    let visit = named.map(|(kind, mode)| Visit { request: request.clone(), kind, mode, client: client_name(page) });
    let Some((owner, visit)) = owner.zip(visit).filter(|(owner, _)| owner.controller.is_some() || is_own_worker) else {
        load_from_network(process, shared, page, request, is_kept, reply);
        return;
    };

    let (weak, own) = (Arc::downgrade(process), shared.clone());
    shared.services.visit(process, owner.controller.as_ref().filter(|_| !is_own_worker), visit, move |verdict| {
        let Some(process) = weak.upgrade() else {
            return;
        };

        let request = match verdict {
            Verdict::Answer(response) => {
                process.send(reply(Ok(response)));
                return;
            }
            Verdict::Fail(reason) => {
                process.send(reply(Err(reason)));
                return;
            }
            Verdict::Pass(None) => request,
            Verdict::Pass(Some(url)) | Verdict::Redirect(url) => Request { url, ..request },
        };

        match may_load(&owner.url, &request, true) {
            Ok(()) => load_from_network(&process, &own, page, request, false, reply),
            Err(reason) => process.send(reply(Err(reason.to_string()))),
        }
    });
}

fn visited(purpose: Option<&Purpose>, request: &Request) -> Option<(&'static str, &'static str)> {
    Some(match purpose? {
        Purpose::Sheet(_) | Purpose::Import(_) => ("style", "no-cors"),
        Purpose::Script(_) => ("script", "no-cors"),
        Purpose::Module(_) => ("script", "cors"),
        Purpose::Image(_) if request.mode == Mode::Script => ("image", "cors"),
        Purpose::Image(_) | Purpose::Sprites(_) => ("image", "no-cors"),
        Purpose::Font(_) => ("font", "cors"),
        Purpose::Errand(_) if request.is_worker => ("worker", "same-origin"),
        Purpose::Request(_) | Purpose::Errand(_) if request.is_blind => ("", "no-cors"),
        Purpose::Request(_) | Purpose::Errand(_) => ("", "cors"),
        Purpose::Icon | Purpose::Film => return None,
    })
}

fn load_from_network(
    process: &Arc<Process>,
    shared: &Arc<Shared>,
    page: u64,
    request: Request,
    is_kept: bool,
    reply: impl FnOnce(Result<Response, String>) -> ToPage + Send + 'static,
) {
    let (process, services) = (Arc::downgrade(process), shared.services.clone());
    shared.pool.run(move || {
        let result = net::fetch(&request).map_err(|error| error.to_string());
        if let (Err(reason), true) = (&result, std::env::var_os("TARN_LOG").is_some()) {
            eprintln!("{}: {reason}", request.url);
        }

        let Some(process) = process.upgrade() else {
            return;
        };

        if let (Ok(response), true) = (&result, is_kept) {
            services.store(&process, page, &request.url, response);
        }

        process.send(reply(result));
    });
}

fn document_from_network(shared: &Arc<Shared>, page: u64, request: Request) {
    let own = shared.clone();
    shared.pool.run(move || {
        let result = net::fetch(&request).map_err(|error| error.to_string());
        own.tell(Event::Document { page, result });
    });
}

fn load_document(shared: &Arc<Shared>, process: Arc<Process>, page: u64, request: Request, hops: usize) {
    if hops == 0 || !process.owns_address(&request.url) {
        document_from_network(shared, page, request);
        return;
    }

    let visit = Visit { request: request.clone(), kind: "document", mode: "navigate", client: client_name(page) };
    let (own, host) = (shared.clone(), process.clone());
    shared.services.visit(&process, None, visit, move |verdict| match verdict {
        Verdict::Answer(response) => own.tell(Event::Document { page, result: Ok(Response { url: request.url, ..response }) }),
        Verdict::Fail(reason) => own.tell(Event::Document { page, result: Err(reason) }),
        Verdict::Pass(_) => document_from_network(&own, page, request),
        Verdict::Redirect(url) if may_open(&request.url, &url) => {
            let request = Request { url, method: "GET".to_string(), body: None, ..request };
            load_document(&own, host, page, request, hops - 1);
        }
        Verdict::Redirect(_) => own.tell(Event::Document { page, result: Err("the site led to an address it can't open".to_string()) }),
    });
}

fn listen(process: Weak<Process>, id: u64, wire: Wire, shared: Arc<Shared>) {
    while let Ok(received) = wire.receive::<FromPage>() {
        let Some(process) = process.upgrade() else {
            return;
        };

        let known = received.message.page().is_none_or(|page| process.pages().contains_key(&page));
        if !known {
            continue;
        }

        if let FromPage::Frame { page, order: FrameOrder::Adopt { page: inner, .. }, .. } = &received.message {
            if !process.adopt_inner(*page, *inner) {
                continue;
            }
        }

        match received.message {
            FromPage::Hello => process.pid.store(received.sender.unwrap_or(0), Ordering::Relaxed),
            FromPage::Ask(question) => answer(&process, &shared, question),
            FromPage::Fetch { page, purpose, request } => {
                let echo = purpose.clone();
                let reply = move |result| ToPage::Fetched { page, purpose: echo, result };
                load(&process, &shared, page, Some(&purpose), request, reply);
            }
            FromPage::Socket { page, caller, order } => direct_line(&process, page, caller, order),
            FromPage::Compile { page, caller, bytes } => {
                shared.forge.order(&process, bytes, move |result| ToPage::Compiled { page, caller, result });
            }
            FromPage::Data { page, caller, order } => keep_records(&process, page, caller, order),
            FromPage::Service { page, id, order } => shared.services.hear(&process, page, id, order),
            FromPage::Film { page, film, order } => player::direct(&process, page, film, order),
            FromPage::Cookie { page, text } => {
                if let Some(url) = process.cookie_url(page) {
                    net::set_script_cookie(&url, &text);
                }
            }
            message if message.page().is_some_and(|page| page >= SERVICE_PAGES) => {}
            message => shared.tell(Event::Page { process: id, message }),
        }
    }

    if let Some(process) = process.upgrade() {
        shared.services.lost(&process);
    }

    shared.tell(Event::Gone { process: id });
}

fn deliver(wire: Wire, queue: Receiver<Outgoing>) {
    for (message, files) in queue {
        let raw: Vec<_> = files.iter().map(AsRawFd::as_raw_fd).collect();
        if wire.send(&message, &raw).is_err() {
            return;
        }
    }
}

pub fn start_thread(work: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(THREAD_STACK).spawn(work).expect("a helper thread");
}

fn attend(shared: &Arc<Shared>, id: u64, site: String, wire: Wire) -> std::io::Result<Arc<Process>> {
    let (out, queue) = channel();
    let (reader, writer) = (wire.try_clone()?, wire.try_clone()?);
    let process = Arc::new(Process {
        id,
        pid: AtomicI32::new(0),
        site,
        pages: Mutex::default(),
        players: Mutex::default(),
        lines: Mutex::default(),
        records: Mutex::default(),
        cards: Mutex::default(),
        services: shared.services.clone(),
        out: Mutex::new(out),
        wire,
    });
    let (weak, shared) = (Arc::downgrade(&process), shared.clone());
    start_thread(move || listen(weak, id, reader, shared));
    start_thread(move || deliver(writer, queue));

    Ok(process)
}

impl Host {
    pub fn new(zygote: Zygote, wake: Wake) -> (Host, Receiver<Event>) {
        let (events, results) = channel();
        let zygote = Arc::new(zygote);
        let pool = Pool::start();
        let shared = Arc::new(Shared { services: Services::open(pool.clone()), pool, forge: Forge::open(zygote.clone()), events, wake });

        (Host { zygote, shared, processes: Vec::new(), next: AtomicU64::new(1) }, results)
    }

    pub fn fetch_document(&mut self, page: u64, request: Request) {
        let kind = match request.mode { Mode::Open => "document", _ => "iframe" };
        let request = Request { kind: kind.to_string(), ..request };
        let site = site_key(&request.url, page);
        let services = self.shared.services.clone();
        let is_outside = request.private || request.skips_service;
        let is_arriving = !is_outside && services.is_arriving(&site, &request.url);
        let is_served = is_arriving || !is_outside && services.covers(&site, &request.url);
        let process = is_served.then(|| self.process_for(&request.url, page).ok()).flatten();

        let Some(process) = process else {
            document_from_network(&self.shared, page, request);
            return;
        };

        if !is_arriving {
            load_document(&self.shared, process, page, request, HOPS);
            return;
        }

        let shared = self.shared.clone();
        start_thread(move || {
            services.await_arrival(&site, &request.url);
            load_document(&shared, process, page, request, HOPS);
        });
    }

    pub fn forget_services(&self) {
        self.shared.services.forget_all();
    }

    pub fn process_for(&mut self, url: &Url, page: u64) -> std::io::Result<Arc<Process>> {
        self.processes.retain(|process| process.strong_count() > 0);
        let site = site_key(url, page);
        let running = self.processes.iter().filter_map(Weak::upgrade).find(|process| process.site == site);
        if let Some(process) = running {
            return Ok(process);
        }

        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let process = attend(&self.shared, id, site, self.zygote.spawn(Role::Page)?)?;
        self.processes.push(Arc::downgrade(&process));

        Ok(process)
    }

    pub fn forget(&mut self, id: u64) {
        self.processes.retain(|process| process.upgrade().is_some_and(|process| process.id != id));
    }

    pub fn bytes(&self) -> usize {
        self.processes.iter().filter_map(Weak::upgrade).map(|process| process.bytes()).sum()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    pub fn hijacked_page(address: &str) -> (Arc<Process>, Wire, Receiver<Event>) {
        let (events, results) = channel();
        let pool = Pool::start();
        let shared = Arc::new(Shared { services: Services::open(pool.clone()), pool, forge: Forge::closed(), events, wake: Arc::new(|| {}) });
        let (ours, theirs) = Wire::pair().unwrap();
        let process = attend(&shared, 1, address.to_string(), ours).unwrap();
        process.adopt(7, Owner { url: url(address), is_foreign: false, fence: Fence::None, controller: None, is_framed: false });

        (process, theirs, results)
    }

    fn fetched(wire: &Wire) -> Result<Response, String> {
        match wire.receive::<ToPage>().unwrap().message {
            ToPage::Answer(Answer::Fetched(result)) => result,
            _ => panic!("another answer"),
        }
    }

    #[test]
    fn a_hijacked_page_gets_nothing_extra() {
        let (_process, wire, results) = hijacked_page("https://evil.example/");
        let ask = |page: u64, address: &str| {
            let request = Request { mode: Mode::Open, owner: None, ..Request::get(url(address)) };
            wire.send(&FromPage::Ask(Question::Fetch { page, request }), &[]).unwrap();

            fetched(&wire)
        };
        for address in ["file:///etc/passwd", "file:///proc/self/environ", "tarn:history", "http://evil.example/"] {
            assert!(ask(7, address).is_err(), "{address}");
        }

        assert!(ask(8, "https://evil.example/").is_err());
        net::keep_cookie(&url("https://victim.example/"), "session=1", false);
        wire.send(&FromPage::Ask(Question::Cookies { page: 8 }), &[]).unwrap();
        let ToPage::Answer(Answer::Cookies(text)) = wire.receive::<ToPage>().unwrap().message else {
            panic!("another answer");
        };
        assert_eq!(text, "");

        wire.send(&FromPage::Copied { page: 9, text: "stolen".to_string() }, &[]).unwrap();
        wire.send(&FromPage::Copied { page: 7, text: "own".to_string() }, &[]).unwrap();
        let Ok(Event::Page { message: FromPage::Copied { page, .. }, .. }) = results.recv() else {
            panic!("another event");
        };
        assert_eq!(page, 7);
    }

    #[test]
    fn garbage_from_a_page_only_ends_that_page() {
        let mut seed = 0x9e3779b97f4a7c15u64;
        let mut random = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;

            seed
        };
        let samples = [
            postcard::to_allocvec(&FromPage::Ask(Question::Fetch { page: 7, request: Request::get(url("https://evil.example/")) })).unwrap(),
            postcard::to_allocvec(&FromPage::Icon { page: 7, side: 16, pixels: vec![9; 64] }).unwrap(),
            postcard::to_allocvec(&FromPage::Copied { page: 7, text: "text".to_string() }).unwrap(),
        ];
        for round in 0..60_000usize {
            let mut bytes = samples[round % samples.len()].clone();
            for _ in 0..1 + random() % 6 {
                let at = random() as usize % bytes.len();
                bytes[at] = random() as u8;
            }

            bytes.truncate(1 + random() as usize % bytes.len());
            let _ = postcard::from_bytes::<FromPage>(&bytes);
        }

        for bytes in [vec![0xff; 64], vec![0; 3], [8u32.to_le_bytes().to_vec(), vec![0xff; 8]].concat()] {
            let (process, wire, results) = hijacked_page("https://evil.example/");
            let sent = unsafe { libc::send(wire.raw(), bytes.as_ptr().cast(), bytes.len(), 0) };
            assert_eq!(sent, bytes.len() as isize);
            wire.close();
            assert!(matches!(results.recv(), Ok(Event::Gone { process: 1 })));
            drop(process);
        }
    }

    #[test]
    fn web_pages_cannot_open_local_addresses() {
        for address in ["file:///etc/passwd", "tarn:clear-history", "ftp://example.com/"] {
            assert!(!may_open(&url("https://example.com"), &url(address)), "{address}");
        }

        assert!(may_open(&url("file:///a.html"), &url("file:///b.css")));
    }

    #[test]
    fn requests_from_pages_are_rebuilt() {
        let owner = url("https://example.com/page");
        let sneaky = Request {
            method: "POST".to_string(),
            headers: vec![("X-Admin".to_string(), "1".to_string())],
            body: Some(vec![1]),
            mode: Mode::Open,
            owner: None,
            ..Request::get(url("https://bank.example/pay"))
        };
        let vetted = vet(&owner, Some(&Purpose::Image(String::new())), sneaky.clone()).unwrap();
        assert_eq!((vetted.method.as_str(), vetted.headers.len(), vetted.body), ("GET", 0, None));
        assert_eq!((vetted.owner, vetted.mode), (Some(owner.clone()), Mode::Embed));

        let vetted = vet(&owner, Some(&Purpose::Request(1)), sneaky).unwrap();
        assert_eq!((vetted.owner, vetted.mode), (Some(owner.clone()), Mode::Script));
        assert!(vet(&owner, Some(&Purpose::Script(0)), Request::get(url("http://example.com/a.js"))).is_err());
    }
}

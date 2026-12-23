use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::host::{Owner, Process, start_thread};
use crate::messages::{Answered, Opening, Parcel, ServiceNews, ServiceOrder, ToPage};
use crate::net::{self, Fence, Mode, Pool, Request, Response, Trust};

pub const FOLDER: &str = "services";
const ARRIVAL_LIMIT: Duration = Duration::from_millis(500);
const ARRIVAL_STEP: Duration = Duration::from_millis(10);
pub const SERVICE_PAGES: u64 = 1 << 62;
const SHAPE: u32 = 3;
const SYNC_TRIES: u32 = 3;
const SYNC_WAIT: Duration = Duration::from_secs(30);
const MOST_SYNCS: usize = 64;
const MOST_ROUTES: usize = 1 << 20;
const TICK: Duration = Duration::from_secs(5);
const REST_AFTER: Duration = Duration::from_secs(30);
const REPLY_LIMIT: Duration = Duration::from_secs(60);
const WORK_LIMIT: Duration = Duration::from_secs(300);
const CHECK_EVERY: Duration = Duration::from_secs(60);
const MOST_SCOPES: usize = 32;
const MOST_CALLS: usize = 4096;
const SCRIPT_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
enum Stage {
    Starting,
    Installing,
    Installed,
    Activating,
    Activated,
}

#[derive(Clone, Serialize, Deserialize)]
struct Script {
    kind: String,
    body: Vec<u8>,
}

struct Run {
    process: Arc<Process>,
    page: u64,
    used: Instant,
}

#[derive(Serialize, Deserialize)]
struct Version {
    id: u32,
    url: Url,
    is_module: bool,
    stage: Stage,
    listens: bool,
    skips: bool,
    routes: String,
    scripts: BTreeMap<String, Script>,
    #[serde(skip)]
    run: Option<Run>,
}

#[derive(Serialize, Deserialize)]
struct Registration {
    scope: Url,
    versions: Vec<Version>,
    syncs: Vec<Sync>,
    preload: Preload,
    #[serde(skip)]
    checked: Option<Instant>,
    #[serde(skip)]
    askers: Vec<(u64, u32)>,
    #[serde(skip)]
    is_leaving: bool,
}

#[derive(Clone, Serialize, Deserialize)]
struct Preload {
    is_enabled: bool,
    value: String,
}

impl Default for Preload {
    fn default() -> Preload {
        Preload { is_enabled: false, value: "true".to_string() }
    }
}

#[derive(Serialize, Deserialize)]
struct Sync {
    tag: String,
    tries: u32,
    #[serde(skip)]
    event: u32,
    #[serde(skip)]
    due: Option<Instant>,
}

pub enum Verdict {
    Answer(Response),
    Pass(Option<Url>),
    Redirect(Url),
    Fail(String),
}

type Then = Box<dyn FnOnce(Verdict) + Send>;

struct Call {
    version: u32,
    since: Instant,
    then: Option<Then>,
    is_step: bool,
}

#[derive(Default)]
struct Site {
    process: Weak<Process>,
    registrations: Vec<Registration>,
    calls: HashMap<u32, Call>,
}

pub struct Services {
    sites: Mutex<HashMap<String, Site>>,
    serial: AtomicU32,
    pages: AtomicU64,
    is_watched: Mutex<bool>,
    pool: Pool,
    me: Weak<Services>,
}

pub struct Visit {
    pub request: Request,
    pub kind: &'static str,
    pub mode: &'static str,
    pub client: String,
}

fn place_of(site: &str) -> PathBuf {
    net::data_dir().join(FOLDER).join(format!("{:016x}", net::hash_text(site)))
}

fn label(site: &str) -> String {
    format!("{SHAPE}|{site}")
}

fn read_site(site: &str) -> Vec<Registration> {
    let known = std::fs::read(place_of(site)).ok().and_then(|data| postcard::from_bytes::<(String, Vec<Registration>)>(&data).ok());

    known.filter(|(name, _)| *name == label(site)).map(|(_, registrations)| registrations).unwrap_or_default()
}

pub fn client_name(page: u64) -> String {
    format!("client-{page}")
}

fn client_page(name: &str) -> Option<u64> {
    name.strip_prefix("client-")?.parse().ok()
}

pub fn is_script(kind: &str) -> bool {
    let kind = kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();

    let old = kind.strip_prefix("text/javascript1.").is_some_and(|version| matches!(version, "0" | "1" | "2" | "3" | "4" | "5"));
    let known = ["text/javascript", "application/javascript", "text/ecmascript", "application/ecmascript", "application/x-javascript", "application/x-ecmascript", "text/x-javascript", "text/x-ecmascript", "text/jscript", "text/livescript"];

    old || known.contains(&kind.as_str())
}

fn covers(scope: &Url, url: &Url) -> bool {
    let plain = |url: &Url| url.as_str().split('#').next().unwrap_or("").to_string();

    plain(url).starts_with(&plain(scope))
}

impl Version {
    fn is_live(&self) -> bool {
        matches!(self.stage, Stage::Activating | Stage::Activated)
    }

    fn stop(&mut self) {
        if let Some(run) = self.run.take() {
            run.process.release(run.page);
        }
    }

    fn describe(&self) -> Value {
        json!({ "id": self.id, "url": self.url, "state": format!("{:?}", self.stage).to_ascii_lowercase() })
    }
}

impl Drop for Version {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Registration {
    fn new(scope: Url) -> Registration {
        Registration { scope, versions: Vec::new(), syncs: Vec::new(), preload: Preload::default(), checked: Some(Instant::now()), askers: Vec::new(), is_leaving: false }
    }

    fn live(&mut self) -> Option<&mut Version> {
        self.versions.iter_mut().find(|version| version.is_live())
    }

    fn describe(&self) -> Value {
        let shown = self.versions.iter().filter(|version| version.stage != Stage::Starting);

        json!({ "scope": self.scope, "slots": shown.map(Version::describe).collect::<Vec<_>>() })
    }
}

impl Site {
    fn best(&mut self, url: &Url) -> Option<&mut Registration> {
        self.registrations.iter_mut().filter(|known| !known.is_leaving && covers(&known.scope, url)).max_by_key(|known| known.scope.as_str().len())
    }

    fn at_scope(&mut self, scope: &Url) -> Option<&mut Registration> {
        self.registrations.iter_mut().find(|known| known.scope == *scope)
    }

    fn version(&mut self, test: impl Fn(&Version) -> bool) -> Option<&mut Version> {
        self.registrations.iter_mut().flat_map(|known| &mut known.versions).find(|version| test(version))
    }

    fn scope_of(&self, version: u32) -> Option<Url> {
        let owner = self.registrations.iter().find(|known| known.versions.iter().any(|item| item.id == version));

        owner.map(|known| known.scope.clone())
    }

    fn describe(&mut self, controller: Option<&Url>) -> Value {
        let controller = controller.and_then(|scope| self.at_scope(scope)?.live().map(|version| version.id));
        let list: Vec<Value> = self.registrations.iter().filter(|known| !known.is_leaving).map(Registration::describe).collect();

        json!({ "list": list, "controller": controller })
    }

    fn announce(&mut self) {
        let Some(process) = self.process.upgrade() else {
            return;
        };

        for (page, owner) in process.owners() {
            if owner.is_foreign {
                continue;
            }

            let news = ServiceNews::about("changed", self.describe(owner.controller.as_ref()).to_string());
            process.send(ToPage::Service { page, id: 0, news });
        }
    }

    fn uses(&self, scope: &Url) -> bool {
        self.process.upgrade().is_some_and(|process| process.owners().iter().any(|(_, owner)| owner.controller.as_ref() == Some(scope)))
    }

    fn keep(&self, name: &str) {
        let lasting = |known: &&Registration| !known.is_leaving && known.versions.iter().any(Version::is_live);
        let kept: Vec<&Registration> = self.registrations.iter().filter(lasting).collect();
        if kept.is_empty() {
            let _ = std::fs::remove_file(place_of(name));
            return;
        }

        if let Ok(data) = postcard::to_stdvec(&(label(name), kept)) {
            net::keep_file(&place_of(name), &data);
        }
    }

    fn reply(&mut self, page: u64, id: u32, news: ServiceNews) {
        if let Some(process) = self.process.upgrade() {
            process.send(ToPage::Service { page, id, news });
        }
    }

    fn clear_leaving(&mut self) -> Vec<(Then, Verdict)> {
        let is_busy = |known: &Registration| known.versions.iter().any(|version| self.calls.values().any(|call| call.version == version.id));
        let gone: Vec<Url> = self.registrations.iter().filter(|known| known.is_leaving && !is_busy(known) && !self.uses(&known.scope)).map(|known| known.scope.clone()).collect();
        let versions: Vec<u32> = self.registrations.iter().filter(|known| gone.contains(&known.scope)).flat_map(|known| &known.versions).map(|version| version.id).collect();
        self.registrations.retain(|known| !gone.contains(&known.scope));

        self.drop_calls(|call| versions.contains(&call.version), "the service worker was removed")
    }

    fn drop_calls(&mut self, test: impl Fn(&Call) -> bool, reason: &str) -> Vec<(Then, Verdict)> {
        let lost: Vec<u32> = self.calls.iter().filter(|(_, call)| test(call)).map(|(id, _)| *id).collect();
        let calls = lost.into_iter().filter_map(|id| self.calls.remove(&id)?.then);

        calls.map(|then| (then, Verdict::Fail(reason.to_string()))).collect()
    }
}

fn settle(verdicts: Vec<(Then, Verdict)>) {
    verdicts.into_iter().for_each(|(then, verdict)| then(verdict));
}

fn refused(kind: &str, reason: &str) -> ServiceNews {
    ServiceNews::about("refused", json!([kind, reason]).to_string())
}

impl Services {
    pub fn open(pool: Pool) -> Arc<Services> {
        Arc::new_cyclic(|me| Services {
            sites: Mutex::default(),
            serial: AtomicU32::new(1),
            pages: AtomicU64::new(SERVICE_PAGES),
            is_watched: Mutex::new(false),
            pool,
            me: me.clone(),
        })
    }

    fn with_site<R>(&self, name: &str, run: impl FnOnce(&mut Site) -> R) -> R {
        let mut sites: MutexGuard<_> = self.sites.lock().unwrap();
        let site = sites.entry(name.to_string()).or_insert_with(|| {
            let mut registrations = read_site(name);
            for version in registrations.iter_mut().flat_map(|known| &mut known.versions) {
                version.id = self.serial.fetch_add(1, Ordering::Relaxed);
                version.stage = Stage::Activated;
            }

            Site { registrations, ..Site::default() }
        });

        run(site)
    }

    fn with_process<R>(&self, process: &Arc<Process>, run: impl FnOnce(&mut Site) -> R) -> R {
        self.with_site(process.site(), |site| {
            site.process = Arc::downgrade(process);

            run(site)
        })
    }

    pub fn forget_all(&self) {
        let _ = std::fs::remove_dir_all(net::data_dir().join(FOLDER));
        let sites = std::mem::take(&mut *self.sites.lock().unwrap());
        drop(sites);
    }

    pub fn covers(&self, site: &str, url: &Url) -> bool {
        net::is_trustworthy(url) && self.with_site(site, |site| site.best(url).and_then(Registration::live).is_some())
    }

    pub fn is_arriving(&self, site: &str, url: &Url) -> bool {
        net::is_trustworthy(url) && self.with_site(site, |site| site.best(url).is_some_and(|known| known.live().is_none() && !known.versions.is_empty()))
    }

    pub fn await_arrival(&self, site: &str, url: &Url) {
        let started = Instant::now();
        while started.elapsed() < ARRIVAL_LIMIT && self.is_arriving(site, url) {
            std::thread::sleep(ARRIVAL_STEP);
        }
    }

    pub fn welcome(&self, process: &Arc<Process>, owner: &mut Owner, opening: &mut Opening) {
        if owner.is_foreign || !net::is_trustworthy(&owner.url) {
            return;
        }

        let stale = self.with_process(process, |site| {
            let known = site.best(&owner.url);
            let known = known.and_then(|known| known.live().is_some().then(|| (known.scope.clone(), known.checked)));
            owner.controller = known.as_ref().map(|(scope, _)| scope.clone());
            opening.service = site.describe(owner.controller.as_ref()).to_string();
            self.run_syncs(site);

            known.filter(|(_, checked)| checked.is_none_or(|checked| checked.elapsed() > CHECK_EVERY)).map(|(scope, _)| scope)
        });
        if let Some(scope) = stale {
            self.check(process, &scope, None);
        }
    }

    pub fn left(&self, process: &Arc<Process>, owner: &Owner) {
        let Some(scope) = &owner.controller else {
            return;
        };

        let lost = self.with_process(process, |site| {
            self.promote(site, scope);

            site.clear_leaving()
        });
        settle(lost);
    }

    fn start(&self, site: &mut Site, version: u32) -> Option<(Arc<Process>, u64)> {
        let process = site.process.upgrade()?;
        let found = site.version(|known| known.id == version)?;
        if let Some(run) = &mut found.run {
            run.used = Instant::now();
            return Some((run.process.clone(), run.page));
        }

        let page = self.pages.fetch_add(1, Ordering::Relaxed);
        let (url, is_module) = (found.url.clone(), found.is_module);
        found.run = Some(Run { process: process.clone(), page, used: Instant::now() });
        let stage = format!("{:?}", found.stage).to_ascii_lowercase();
        let routes = found.routes.clone();
        let mut detail = site.describe(None);
        detail["own"] = json!(version);
        detail["stage"] = json!(stage);
        detail["routes"] = json!(routes);
        detail["scope"] = json!(site.scope_of(version));
        process.adopt(page, Owner { url: url.clone(), is_foreign: false, fence: Fence::None, controller: None, is_framed: false });
        let opening = Opening::blank(url.clone(), detail.to_string());
        process.send(ToPage::Open { page, opening: Box::new(opening) });
        process.send(ToPage::Service { page, id: version, news: ServiceNews::Start { url, is_module } });
        self.watch();

        Some((process, page))
    }

    fn call(&self, site: &mut Site, version: u32, kind: &str, detail: String, parcel: Parcel, then: Option<Then>) -> Option<Then> {
        let id = self.serial.fetch_add(1, Ordering::Relaxed);

        self.call_as(site, id, version, kind, detail, parcel, then)
    }

    fn call_as(&self, site: &mut Site, id: u32, version: u32, kind: &str, detail: String, parcel: Parcel, then: Option<Then>) -> Option<Then> {
        if site.calls.len() >= MOST_CALLS {
            return then;
        }

        let Some((process, page)) = self.start(site, version) else {
            return then;
        };

        let is_step = matches!(kind, "install" | "activate");
        site.calls.insert(id, Call { version, since: Instant::now(), then, is_step });
        process.send(ToPage::Service { page, id, news: ServiceNews::Told { kind: kind.to_string(), detail, parcel } });

        None
    }

    pub fn visit(&self, process: &Arc<Process>, scope: Option<&Url>, visit: Visit, then: impl FnOnce(Verdict) + Send + 'static) {
        let then: Then = Box::new(then);
        let left = self.with_process(process, |site| {
            let known = match scope {
                Some(scope) => site.at_scope(scope),
                None => site.best(&visit.request.url),
            };
            let preload = known.as_ref().filter(|known| known.preload.is_enabled && visit.mode == "navigate").map(|known| known.preload.value.clone());
            let live = known.and_then(Registration::live).filter(|version| version.listens || !version.routes.is_empty()).map(|version| (version.id, version.run.is_some()));
            let Some((version, is_running)) = live else {
                return Some(then);
            };

            let referrer = visit.request.referrer();
            let Request { url, method, mut headers, body, trust, policy, told_mode, told_redirect, .. } = visit.request;
            if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("accept")) {
                headers.push(("accept".to_string(), net::accepted(visit.mode == "navigate").to_string()));
            }

            let mode = match told_mode.is_empty() || visit.kind != "" { true => visit.mode, false => told_mode.as_str() };
            let trust = match trust {
                Trust::Nobody => "omit",
                Trust::Itself => "same-origin",
                Trust::Everyone => "include",
            };
            let has_body = body.is_some();
            let detail = json!({
                "url": url, "method": method, "headers": headers, "destination": visit.kind, "mode": mode,
                "credentials": trust, "client": visit.client, "hasBody": has_body, "isRunning": is_running,
                "referrer": referrer, "policy": policy.name(), "redirect": told_redirect, "preload": preload,
            });
            let parcel = Parcel { parts: body.into_iter().collect(), ..Parcel::default() };

            self.call(site, version, "fetch", detail.to_string(), parcel, Some(then))
        });
        if let Some(then) = left {
            then(Verdict::Pass(None));
        }
    }

    pub fn stored(&self, process: &Arc<Process>, page: u64, url: &Url) -> Option<Response> {
        self.with_process(process, |site| {
            let version = site.version(|version| version.run.as_ref().is_some_and(|run| run.page == page))?;
            let Script { kind, body } = version.scripts.get(url.as_str())?.clone();

            let headers = vec![("content-type".to_string(), kind.clone())];

            Some(Response { headers, ..Response::page(url.clone(), &kind, body) })
        })
    }

    pub fn store(&self, process: &Arc<Process>, page: u64, asked: &Url, response: &Response) {
        self.with_process(process, |site| {
            let version = site.version(|version| version.run.as_ref().is_some_and(|run| run.page == page));
            let Some(version) = version.filter(|version| matches!(version.stage, Stage::Starting | Stage::Installing)) else {
                return;
            };

            let size: usize = version.scripts.values().map(|script| script.body.len()).sum();
            if response.status == 200 && size + response.body.len() < SCRIPT_LIMIT {
                let script = Script { kind: response.content_type.clone(), body: response.body.clone() };
                version.scripts.insert(asked.to_string(), script);
            }
        });
    }

    fn fetch_script(&self, process: &Arc<Process>, url: &Url, done: impl FnOnce(&Services, &Arc<Process>, Result<Response, String>) + Send + 'static) {
        let (process, me) = (Arc::downgrade(process), self.me.clone());
        let headers = vec![("Service-Worker".to_string(), "script".to_string())];
        let request = Request { headers, owner: Some(url.clone()), mode: Mode::Script, refresh: true, ..Request::get(url.clone()) };
        self.pool.run(move || {
            let result = net::fetch(&request).map_err(|error| error.to_string());
            if let (Some(process), Some(me)) = (process.upgrade(), me.upgrade()) {
                done(&me, &process, result);
            }
        });
    }

    fn check(&self, process: &Arc<Process>, scope: &Url, asker: Option<(u64, u32)>) {
        let newest = self.with_process(process, |site| {
            let known = site.at_scope(scope)?;
            known.checked = Some(Instant::now());

            known.versions.last().map(|version| (version.url.clone(), version.is_module))
        });
        let Some((url, is_module)) = newest else {
            if let Some((page, id)) = asker {
                process.send(ToPage::Service { page, id, news: refused("TypeError", "This service worker isn't registered.") });
            }

            return;
        };

        self.register(process, asker, url, Some(scope.clone()), is_module);
    }

    fn register(&self, process: &Arc<Process>, asker: Option<(u64, u32)>, url: Url, scope: Option<Url>, is_module: bool) {
        let address = url.clone();
        self.fetch_script(process, &url, move |services, process, result| {
            let made = result.and_then(|response| services.take_script(process, asker, address, scope, is_module, response));
            if let (Err(reason), Some((page, id))) = (made, asker) {
                let (kind, reason) = reason.split_once('|').unwrap_or(("TypeError", &reason));
                process.send(ToPage::Service { page, id, news: refused(kind, reason) });
            }
        });
    }

    fn take_script(&self, process: &Arc<Process>, asker: Option<(u64, u32)>, url: Url, scope: Option<Url>, is_module: bool, response: Response) -> Result<(), String> {
        if response.status != 200 || response.url != url {
            return Err("The service worker's script could not be loaded.".to_string());
        }

        if !is_script(&response.content_type) {
            return Err("SecurityError|The service worker's script isn't JavaScript.".to_string());
        }

        let folder = url.join("./").map_err(|error| error.to_string())?;
        let widest = response.header("service-worker-allowed").and_then(|path| url.join(path).ok()).unwrap_or(folder.clone());
        let mut scope = scope.unwrap_or(folder);
        scope.set_fragment(None);
        if scope.origin() != url.origin() || widest.origin() != url.origin() || !scope.path().starts_with(widest.path()) {
            return Err("SecurityError|The scope is outside of what the service worker's script may control.".to_string());
        }

        let has_moved = self.parts_changed(process, &scope, &url);
        let is_full = |site: &mut Site| site.registrations.len() >= MOST_SCOPES && site.at_scope(&scope).is_none();
        let lost = self.with_process(process, |site| {
            if is_full(site) {
                return Err("This site has too many service workers.".to_string());
            }

            if site.at_scope(&scope).is_none() {
                site.registrations.push(Registration::new(scope.clone()));
            }

            let Some(known) = site.at_scope(&scope) else {
                return Ok(Vec::new());
            };

            known.is_leaving = false;
            let is_same = !has_moved && known.versions.last().is_some_and(|newest| {
                newest.url == url && newest.is_module == is_module && newest.scripts.get(url.as_str()).is_some_and(|script| script.body == response.body)
            });
            if is_same {
                let is_starting = known.versions.last().is_some_and(|newest| newest.stage == Stage::Starting);
                known.askers.extend(asker);
                if !is_starting {
                    self.greet(site, &scope);
                }

                return Ok(Vec::new());
            }

            let id = self.serial.fetch_add(1, Ordering::Relaxed);
            let script = Script { kind: response.content_type.clone(), body: response.body };
            let scripts = BTreeMap::from([(url.to_string(), script)]);
            let gone: Vec<u32> = known.versions.iter().filter(|version| matches!(version.stage, Stage::Starting | Stage::Installing)).map(|version| version.id).collect();
            known.versions.retain(|version| !gone.contains(&version.id));
            known.askers.extend(asker);
            known.versions.push(Version { id, url: url.clone(), is_module, stage: Stage::Starting, listens: false, skips: false, routes: String::new(), scripts, run: None });
            let lost = site.drop_calls(|call| gone.contains(&call.version), "a newer service worker took over");
            self.start(site, id);

            Ok(lost)
        })?;
        settle(lost);

        Ok(())
    }

    fn parts_changed(&self, process: &Arc<Process>, scope: &Url, url: &Url) -> bool {
        let parts = self.with_process(process, |site| {
            let newest = site.at_scope(scope)?.versions.last().filter(|newest| newest.url == *url && newest.is_live())?;
            let others = newest.scripts.iter().filter(|(address, _)| *address != url.as_str());

            Some(others.map(|(address, script)| (address.clone(), script.body.clone())).collect::<Vec<_>>())
        });

        parts.unwrap_or_default().into_iter().any(|(address, body)| {
            let request = Url::parse(&address).map(|part| Request { owner: Some(url.clone()), mode: Mode::Embed, ..Request::get(part) });
            let fresh = request.ok().and_then(|request| net::fetch(&request).ok()).filter(|fresh| fresh.status == 200);

            fresh.is_some_and(|fresh| fresh.body != body)
        })
    }

    fn greet(&self, site: &mut Site, scope: &Url) {
        let Some(known) = site.at_scope(scope) else {
            return;
        };

        let askers = std::mem::take(&mut known.askers);
        let list = json!({ "list": [known.describe()] }).to_string();
        for (page, id) in askers {
            if let Some(process) = site.process.upgrade() {
                process.send(ToPage::Service { page, id, news: ServiceNews::about("reply", list.clone()) });
            }
        }
    }

    fn promote(&self, site: &mut Site, scope: &Url) {
        let is_used = site.uses(scope);
        let Some(known) = site.at_scope(scope) else {
            return;
        };

        let is_busy = known.versions.iter().any(|version| version.stage == Stage::Activating);
        let is_first = known.live().is_none();
        let Some(waiting) = known.versions.iter_mut().find(|version| version.stage == Stage::Installed && (version.skips || is_first || !is_used)) else {
            return;
        };

        if is_busy {
            return;
        }

        waiting.stage = Stage::Activating;
        let id = waiting.id;
        known.versions.retain(|version| version.id == id || version.stage != Stage::Activated);
        site.announce();
        self.call(site, id, "activate", String::new(), Parcel::default(), None);
    }

    pub fn hear(&self, process: &Arc<Process>, page: u64, id: u32, order: ServiceOrder) {
        let Some(owner) = process.owner(page).filter(|owner| !owner.is_foreign && net::is_trustworthy(&owner.url)) else {
            process.send(ToPage::Service { page, id, news: refused("SecurityError", "Service workers are not available here.") });
            return;
        };

        let settled = match page >= SERVICE_PAGES {
            true => self.hear_service(process, page, id, order),
            false => self.hear_page(process, page, id, order, &owner),
        };
        settle(settled);
    }

    fn hear_page(&self, process: &Arc<Process>, page: u64, id: u32, order: ServiceOrder, owner: &Owner) -> Vec<(Then, Verdict)> {
        match order {
            ServiceOrder::Register { url, scope, is_module } => {
                let is_own = |url: &Url| url.origin() == owner.url.origin();
                if !is_own(&url) || !scope.as_ref().is_none_or(is_own) {
                    process.send(ToPage::Service { page, id, news: refused("SecurityError", "A service worker has to come from the page's own site.") });
                    return Vec::new();
                }

                self.register(process, Some((page, id)), url, scope, is_module);
            }
            ServiceOrder::Update(scope) => self.check(process, &scope, Some((page, id))),
            ServiceOrder::Drop(scope) => return self.with_process(process, |site| self.unregister(site, process.site(), page, id, &scope)),
            ServiceOrder::Preload { scope, enabled, value } => {
                self.with_process(process, |site| self.preload(site, process.site(), page, id, &scope, enabled, value));
            }
            ServiceOrder::Sync { scope, tag } => self.with_process(process, |site| self.sync(site, process.site(), page, id, &scope, tag)),
            ServiceOrder::Post { to, parcel } => {
                let detail = json!({ "id": client_name(page), "url": owner.url, "isFramed": owner.is_framed }).to_string();
                self.with_process(process, |site| self.call(site, to, "message", detail, parcel, None));
            }
            _ => {}
        }

        Vec::new()
    }

    #[allow(clippy::too_many_arguments)]
    fn preload(&self, site: &mut Site, name: &str, page: u64, id: u32, scope: &Url, enabled: Option<bool>, value: Option<String>) {
        let Some(known) = site.at_scope(scope) else {
            site.reply(page, id, refused("InvalidStateError", "This service worker isn't registered."));
            return;
        };

        let has_changed = enabled.is_some() || value.is_some();
        known.preload.is_enabled = enabled.unwrap_or(known.preload.is_enabled);
        known.preload.value = value.unwrap_or(std::mem::take(&mut known.preload.value));
        let state = json!({ "enabled": known.preload.is_enabled, "headerValue": known.preload.value }).to_string();
        if has_changed {
            site.keep(name);
        }

        site.reply(page, id, ServiceNews::about("reply", state));
    }

    fn sync(&self, site: &mut Site, name: &str, page: u64, id: u32, scope: &Url, tag: Option<String>) {
        let Some(known) = site.at_scope(scope) else {
            site.reply(page, id, refused("InvalidStateError", "This service worker isn't registered."));
            return;
        };

        let Some(tag) = tag else {
            let tags: Vec<&str> = known.syncs.iter().map(|sync| sync.tag.as_str()).collect();
            let news = ServiceNews::about("reply", json!(tags).to_string());
            site.reply(page, id, news);
            return;
        };

        if known.syncs.len() >= MOST_SYNCS {
            site.reply(page, id, refused("InvalidAccessError", "There are too many waiting syncs."));
            return;
        }

        known.syncs.retain(|sync| sync.tag != tag);
        known.syncs.push(Sync { tag, tries: 0, event: 0, due: None });
        site.keep(name);
        site.reply(page, id, ServiceNews::about("reply", "true".to_string()));
        self.run_syncs(site);
        self.watch();
    }

    fn run_syncs(&self, site: &mut Site) {
        if site.registrations.iter().all(|known| known.syncs.is_empty()) || !net::is_online() {
            return;
        }

        let now = Instant::now();
        let mut ready = Vec::new();
        for known in &mut site.registrations {
            let Some(version) = known.live().map(|version| version.id) else {
                continue;
            };

            for sync in known.syncs.iter_mut().filter(|sync| sync.event == 0 && sync.due.is_none_or(|due| due <= now)) {
                sync.tries += 1;
                sync.event = self.serial.fetch_add(1, Ordering::Relaxed);
                ready.push((version, sync.event, json!({ "tag": sync.tag, "lastChance": sync.tries >= SYNC_TRIES })));
            }
        }

        for (version, event, detail) in ready {
            self.call_as(site, event, version, "sync", detail.to_string(), Parcel::default(), None);
        }
    }

    fn has_synced(&self, site: &mut Site, name: &str, event: u32, is_good: bool) {
        let owner = site.registrations.iter_mut().find(|known| known.syncs.iter().any(|sync| sync.event == event));
        let Some(known) = owner.filter(|_| event != 0) else {
            return;
        };

        known.syncs.retain(|sync| sync.event != event || !is_good && sync.tries < SYNC_TRIES);
        for sync in known.syncs.iter_mut().filter(|sync| sync.event == event) {
            sync.event = 0;
            sync.due = Some(Instant::now() + SYNC_WAIT * sync.tries);
        }

        site.keep(name);
    }

    fn unregister(&self, site: &mut Site, name: &str, page: u64, id: u32, scope: &Url) -> Vec<(Then, Verdict)> {
        let known = site.at_scope(scope).filter(|known| !known.is_leaving);
        let was_there = known.map(|known| known.is_leaving = true).is_some();
        site.keep(name);
        site.announce();
        site.reply(page, id, ServiceNews::about("reply", was_there.to_string()));

        site.clear_leaving()
    }

    fn hear_service(&self, process: &Arc<Process>, page: u64, ask: u32, order: ServiceOrder) -> Vec<(Then, Verdict)> {
        self.with_process(process, |site| {
            let version = site.version(|version| version.run.as_ref().is_some_and(|run| run.page == page));
            let Some(version) = version else {
                return Vec::new();
            };

            if let Some(run) = &mut version.run {
                run.used = Instant::now();
            }

            let id = version.id;
            let Some(scope) = site.scope_of(id) else {
                return Vec::new();
            };

            match order {
                ServiceOrder::Ready { listens } => self.is_ready(site, id, &scope, listens),
                ServiceOrder::Broken(reason) => return self.is_broken(site, id, &scope, &reason),
                ServiceOrder::Done { event, is_good } => {
                    self.is_done(site, process.site(), event, id, &scope, is_good);
                    return site.clear_leaving();
                }
                ServiceOrder::Answer { event, answer } => {
                    let then = site.calls.get_mut(&event).filter(|call| call.version == id).and_then(|call| call.then.take());
                    let verdict = match answer {
                        Answered::Own(response) => Verdict::Answer(response),
                        Answered::Pass(url) => Verdict::Pass(url),
                        Answered::Redirect(url) => Verdict::Redirect(url),
                        Answered::Fail(reason) => Verdict::Fail(reason),
                    };

                    return then.map(|then| (then, verdict)).into_iter().collect();
                }
                ServiceOrder::Routes(rules) => {
                    let is_new = |version: &Version| version.id == id && matches!(version.stage, Stage::Starting | Stage::Installing);
                    if let Some(version) = site.version(is_new).filter(|_| rules.len() < MOST_ROUTES) {
                        version.routes = rules;
                    }
                }
                ServiceOrder::Preload { scope, enabled, value } => self.preload(site, process.site(), page, ask, &scope, enabled, value),
                ServiceOrder::Sync { scope, tag } => self.sync(site, process.site(), page, ask, &scope, tag),
                ServiceOrder::Skip => {
                    if let Some(version) = site.version(|version| version.id == id) {
                        version.skips = true;
                    }

                    self.promote(site, &scope);
                }
                ServiceOrder::Claim => self.claim(site, process, &scope),
                ServiceOrder::Clients => {
                    let is_live = site.at_scope(&scope).and_then(Registration::live).is_some_and(|version| version.id == id);
                    let list: Vec<Value> = process.owners().iter().filter(|(page, owner)| *page < SERVICE_PAGES && !owner.is_foreign).map(|(page, owner)| {
                        json!({ "id": client_name(*page), "url": owner.url, "isFramed": owner.is_framed, "isControlled": is_live && owner.controller.as_ref() == Some(&scope) })
                    }).collect();
                    process.send(ToPage::Service { page, id: ask, news: ServiceNews::about("reply", json!(list).to_string()) });
                }
                ServiceOrder::PostClient { to, parcel } => {
                    let client = client_page(&to).filter(|page| *page < SERVICE_PAGES && process.owner(*page).is_some_and(|owner| !owner.is_foreign));
                    if let Some(client) = client {
                        let news = ServiceNews::Told { kind: "post".to_string(), detail: String::new(), parcel };
                        process.send(ToPage::Service { page: client, id, news });
                    }
                }
                ServiceOrder::Update(scope) => {
                    let (me, process) = (self.me.clone(), process.clone());
                    self.pool.run(move || {
                        if let Some(me) = me.upgrade() {
                            me.check(&process, &scope, None);
                        }
                    });
                    process_reply(site, page, ask);
                }
                ServiceOrder::Drop(scope) => return self.unregister(site, process.site(), page, ask, &scope),
                ServiceOrder::Move { client, url } => {
                    let client = client_page(&client).filter(|page| *page < SERVICE_PAGES && process.owner(*page).is_some_and(|owner| !owner.is_foreign && owner.controller.as_ref() == Some(&scope) && url.scheme().starts_with("http")));
                    if let Some(client) = client {
                        process.send(ToPage::Service { page: client, id: 0, news: ServiceNews::about("travel", url.to_string()) });
                    }
                }
                ServiceOrder::Register { .. } | ServiceOrder::Post { .. } => {}
            }

            Vec::new()
        })
    }

    fn is_ready(&self, site: &mut Site, id: u32, scope: &Url, listens: bool) {
        let Some(version) = site.version(|version| version.id == id) else {
            return;
        };

        if version.stage != Stage::Starting {
            return;
        }

        version.listens = listens;
        version.stage = Stage::Installing;
        self.greet(site, scope);
        site.announce();
        self.call(site, id, "install", String::new(), Parcel::default(), None);
    }

    fn is_broken(&self, site: &mut Site, id: u32, scope: &Url, reason: &str) -> Vec<(Then, Verdict)> {
        let lost = site.drop_calls(|call| call.version == id, "the service worker could not be started");
        let Some(known) = site.at_scope(scope) else {
            return lost;
        };

        if let Some(version) = known.versions.iter_mut().find(|version| version.id == id) {
            version.stop();
        }

        let is_new = known.versions.iter().any(|version| version.id == id && version.stage == Stage::Starting);
        if !is_new {
            return lost;
        }

        known.versions.retain(|version| version.id != id);
        let askers = std::mem::take(&mut known.askers);
        for (page, id) in askers {
            site.reply(page, id, refused("TypeError", reason));
        }

        site.registrations.retain(|known| !known.versions.is_empty());

        lost
    }

    fn is_done(&self, site: &mut Site, name: &str, event: u32, id: u32, scope: &Url, is_good: bool) {
        self.has_synced(site, name, event, is_good);
        if !site.calls.remove(&event).is_some_and(|call| call.is_step) {
            return;
        }

        let Some(version) = site.version(|version| version.id == id) else {
            return;
        };

        match version.stage {
            Stage::Installing if is_good => {
                version.stage = Stage::Installed;
                if let Some(known) = site.at_scope(scope) {
                    known.versions.retain(|version| version.id == id || version.stage != Stage::Installed);
                }

                site.announce();
                self.promote(site, scope);
            }
            Stage::Installing => {
                if let Some(known) = site.at_scope(scope) {
                    known.versions.retain(|version| version.id != id);
                }

                site.announce();
                site.registrations.retain(|known| !known.versions.is_empty());
            }
            Stage::Activating => {
                version.stage = Stage::Activated;
                site.keep(name);
                site.announce();
                self.promote(site, scope);
            }
            _ => {}
        }
    }

    fn claim(&self, site: &mut Site, process: &Arc<Process>, scope: &Url) {
        for (page, owner) in process.owners() {
            if page >= SERVICE_PAGES || owner.is_foreign {
                continue;
            }

            if site.best(&owner.url).is_some_and(|known| known.scope == *scope && known.live().is_some()) {
                process.control(page, scope);
            }
        }

        site.announce();
    }

    pub fn lost(&self, process: &Process) {
        let settled = {
            let mut sites = self.sites.lock().unwrap();
            let Some(site) = sites.get_mut(process.site()) else {
                return;
            };

            let is_there = |version: &Version| version.run.as_ref().is_some_and(|run| run.process.id == process.id);
            let mut gone = Vec::new();
            while let Some(version) = site.version(is_there) {
                gone.push(version.id);
                version.stop();
                if version.is_live() {
                    version.stage = Stage::Activated;
                }
            }

            for known in &mut site.registrations {
                known.versions.retain(|version| version.is_live() || !gone.contains(&version.id));
            }

            site.registrations.retain(|known| !known.versions.is_empty());

            site.drop_calls(|call| gone.contains(&call.version), "the service worker stopped")
        };
        settle(settled);
    }

    fn watch(&self) {
        let mut is_watched = self.is_watched.lock().unwrap();
        if std::mem::replace(&mut *is_watched, true) {
            return;
        }

        let me = self.me.clone();
        start_thread(move || {
            loop {
                std::thread::sleep(TICK);
                if !me.upgrade().is_some_and(|services| services.tidy()) {
                    return;
                }
            }
        });
    }

    fn tidy(&self) -> bool {
        let mut settled = Vec::new();
        let mut stopped = Vec::new();
        let mut is_busy = false;
        let mut sites = self.sites.lock().unwrap();
        for site in sites.values_mut() {
            settled.extend(site.drop_calls(|call| call.then.is_some() && call.since.elapsed() > REPLY_LIMIT, "the service worker took too long"));
            site.calls.retain(|_, call| call.since.elapsed() < WORK_LIMIT);
            settled.extend(site.clear_leaving());
            self.run_syncs(site);
            is_busy |= site.process.strong_count() > 0 && site.registrations.iter().any(|known| !known.syncs.is_empty());
            let busy: Vec<u32> = site.calls.values().map(|call| call.version).collect();
            for version in site.registrations.iter_mut().flat_map(|known| &mut known.versions) {
                let is_idle = version.run.as_ref().is_some_and(|run| run.used.elapsed() > REST_AFTER) && !busy.contains(&version.id);
                if is_idle && version.stage != Stage::Starting {
                    stopped.extend(version.run.take());
                }

                is_busy |= version.run.is_some();
            }
        }

        if !is_busy {
            *self.is_watched.lock().unwrap() = false;
        }

        drop(sites);
        stopped.into_iter().for_each(|run| run.process.release(run.page));
        settle(settled);

        is_busy
    }
}

fn process_reply(site: &mut Site, page: u64, id: u32) {
    let list = site.describe(None).to_string();
    site.reply(page, id, ServiceNews::about("reply", list));
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;
    use crate::host::tests::{hijacked_page, url};
    use crate::wire::Wire;

    const HOME: &str = "https://shop.example/";

    fn script(address: &str, kind: &str) -> Response {
        Response::page(url(address), kind, b"onfetch = () => {}".to_vec())
    }

    fn told(wire: &Wire, wanted: &str) -> (u64, u32, String) {
        loop {
            if let ToPage::Service { page, id, news: ServiceNews::Told { kind, detail, .. } } = wire.receive::<ToPage>().unwrap().message {
                if kind == wanted {
                    return (page, id, detail);
                }
            }
        }
    }

    fn install(process: &Arc<Process>, wire: &Wire) -> u64 {
        let services = &process.services;
        services.take_script(process, Some((7, 1)), url("https://shop.example/sw.js"), None, false, script("https://shop.example/sw.js", "text/javascript")).unwrap();
        let say = |page: u64, order: ServiceOrder| services.hear(process, page, 0, order);
        say(SERVICE_PAGES, ServiceOrder::Ready { listens: true });
        let (_, _, listing) = told(wire, "reply");
        assert!(listing.contains("installing"), "{listing}");

        for step in ["install", "activate"] {
            assert!(!services.covers(process.site(), &url(HOME)) || step == "activate");
            let (page, event, _) = told(wire, step);
            say(page, ServiceOrder::Done { event, is_good: true });
        }

        SERVICE_PAGES
    }

    fn visit(process: &Arc<Process>, address: &str) -> std::sync::mpsc::Receiver<Verdict> {
        let (sender, answers) = channel();
        let asked = Visit { request: Request::get(url(address)), kind: "", mode: "cors", client: client_name(7) };
        process.services.visit(process, Some(&url(HOME)), asked, move |verdict| sender.send(verdict).unwrap());

        answers
    }

    #[test]
    fn a_service_worker_answers_for_its_site() {
        let (process, wire, _results) = hijacked_page(HOME);
        let page = install(&process, &wire);
        assert!(process.services.covers(process.site(), &url("https://shop.example/a/b")));

        let answers = visit(&process, "https://shop.example/made");
        let (_, event, detail) = told(&wire, "fetch");
        assert!(detail.contains("https://shop.example/made"));
        let answer = Answered::Own(Response::page(url("https://shop.example/made"), "text/plain", b"made".to_vec()));
        process.services.hear(&process, page, 0, ServiceOrder::Answer { event, answer });
        assert!(matches!(answers.recv(), Ok(Verdict::Answer(response)) if response.body == b"made"));

        process.services.hear(&process, page, 0, ServiceOrder::Done { event, is_good: true });
        process.services.hear(&process, 7, 5, ServiceOrder::Drop(url(HOME)));
        assert_eq!(told(&wire, "reply").2, "true");
        assert!(!process.services.covers(process.site(), &url(HOME)));
    }

    #[test]
    fn a_lost_service_worker_fails_its_requests() {
        let (process, wire, _results) = hijacked_page("https://lost.example/");
        let services = &process.services;
        services.take_script(&process, None, url("https://lost.example/sw.js"), None, false, script("https://lost.example/sw.js", "text/javascript")).unwrap();
        services.hear(&process, SERVICE_PAGES, 0, ServiceOrder::Ready { listens: true });
        for step in ["install", "activate"] {
            let (page, event, _) = told(&wire, step);
            services.hear(&process, page, 0, ServiceOrder::Done { event, is_good: true });
        }

        let (sender, answers) = channel();
        let asked = Visit { request: Request::get(url("https://lost.example/x")), kind: "", mode: "cors", client: client_name(7) };
        services.visit(&process, Some(&url("https://lost.example/")), asked, move |verdict| sender.send(verdict).unwrap());
        services.lost(&process);
        assert!(matches!(answers.recv(), Ok(Verdict::Fail(_))));
        assert!(services.covers(process.site(), &url("https://lost.example/")));
        services.hear(&process, 7, 5, ServiceOrder::Drop(url("https://lost.example/")));
    }

    #[test]
    fn scripts_cannot_reach_past_their_folder() {
        let (process, _wire, _results) = hijacked_page("https://folder.example/");
        let place = "https://folder.example/app/sw.js";
        let take = |scope: &str, response: Response| process.services.take_script(&process, None, url(place), Some(url(scope)), false, response);
        assert!(take("https://folder.example/", script(place, "text/javascript")).is_err());
        assert!(take("https://other.example/app/", script(place, "text/javascript")).is_err());
        assert!(take("https://folder.example/app/", script(place, "text/plain")).is_err());
        assert!(take("https://folder.example/app/", script("https://folder.example/moved.js", "text/javascript")).is_err());
        assert!(take("https://folder.example/app/", Response { status: 404, ..script(place, "text/javascript") }).is_err());

        let headers = vec![("Service-Worker-Allowed".to_string(), "/".to_string())];
        assert!(take("https://folder.example/", Response { headers, ..script(place, "text/javascript") }).is_ok());
    }

    #[test]
    fn a_hijacked_page_cannot_serve_other_sites() {
        let (process, wire, _results) = hijacked_page("https://evil.example/");
        let bad = ServiceOrder::Register { url: url("https://victim.example/sw.js"), scope: None, is_module: false };
        process.services.hear(&process, 7, 3, bad);
        assert_eq!(told(&wire, "refused").1, 3);

        let bad = ServiceOrder::Register { url: url("https://evil.example/sw.js"), scope: Some(url("https://victim.example/")), is_module: false };
        process.services.hear(&process, 7, 4, bad);
        assert_eq!(told(&wire, "refused").1, 4);
        process.services.hear(&process, 8, 5, ServiceOrder::Drop(url("https://evil.example/")));
        assert_eq!(told(&wire, "refused").1, 5);
        assert!(!process.services.covers("https://victim.example", &url("https://victim.example/")));
    }

    #[test]
    fn pages_over_open_connections_get_no_service_workers() {
        let (process, wire, _results) = hijacked_page("http://plain.example/");
        let order = ServiceOrder::Register { url: url("http://plain.example/sw.js"), scope: None, is_module: false };
        process.services.hear(&process, 7, 1, order);
        assert_eq!(told(&wire, "refused").1, 1);
    }
}

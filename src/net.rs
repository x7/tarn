use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cookie_store::{CookieStore, RawCookie};
use serde::{Deserialize, Serialize};
use ureq::config::Config;
use ureq::http::{self, HeaderMap};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::{Agent, Body};
use url::Url;

pub const USER_AGENT: &str = concat!("Mozilla/5.0 (X11; Linux x86_64) Tarn/", env!("CARGO_PKG_VERSION"));
const BODY_LIMIT: u64 = 48 * 1024 * 1024;
const WORKERS: usize = 8;
const WORKER_STACK: usize = 1024 * 1024;
const ADDRESS_LIFETIME: Duration = Duration::from_secs(60);
const HOP_LIMIT: usize = 10;
const SIMPLE_TYPES: [&str; 3] = ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];
const SIMPLE_HEADERS: [&str; 5] = ["accept", "accept-language", "content-language", "content-type", "range"];
const FORBIDDEN_HEADERS: [&str; 14] = [
    "accept-charset",
    "accept-encoding",
    "connection",
    "content-length",
    "cookie",
    "date",
    "expect",
    "host",
    "keep-alive",
    "origin",
    "referer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
];

type KnownPlace = Arc<Mutex<Option<(Instant, Vec<SocketAddr>)>>>;

#[derive(Debug, Default)]
struct AddressBook {
    places: Mutex<HashMap<String, KnownPlace>>,
    source: DefaultResolver,
}

impl Resolver for AddressBook {
    fn resolve(
        &self,
        uri: &http::Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let name = uri.authority().map_or(String::new(), |authority| authority.to_string());
        let place = self.places.lock().unwrap().entry(name).or_default().clone();
        let mut known = place.lock().unwrap();
        if let Some((_, addresses)) = known.as_ref().filter(|(since, _)| since.elapsed() < ADDRESS_LIFETIME) {
            let mut found = self.empty();
            addresses.iter().for_each(|address| found.push(*address));
            return Ok(found);
        }

        let found = self.source.resolve(uri, config, timeout)?;
        *known = Some((Instant::now(), found.to_vec()));

        Ok(found)
    }
}

#[allow(deprecated)]
static AGENT: LazyLock<Agent> = LazyLock::new(|| {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let config = Agent::config_builder()
        .user_agent(USER_AGENT)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .max_idle_connections(8)
        .build();

    Agent::with_parts(config, DefaultConnector::default(), AddressBook::default())
});

static COOKIES: LazyLock<Mutex<CookieStore>> = LazyLock::new(|| {
    let saved = std::fs::File::open(cookie_path()).ok();
    let known = saved.and_then(|file| cookie_store::serde::json::load(std::io::BufReader::new(file)).ok());

    Mutex::new(known.unwrap_or_default())
});

fn cookies() -> MutexGuard<'static, CookieStore> {
    COOKIES.lock().unwrap_or_else(|broken| broken.into_inner())
}

fn cookie_path() -> PathBuf {
    data_dir().join("cookies.json")
}

pub fn forget_cookies() {
    cookies().clear();
    save_cookies();
}

pub fn save_cookies() {
    let mut data = Vec::new();
    if cookie_store::serde::json::save(&cookies(), &mut data).is_ok() {
        let _ = write_private(&cookie_path(), &data);
    }
}

pub fn keep_cookie(url: &Url, text: &str, from_script: bool) {
    let Ok(cookie) = RawCookie::parse(text.to_string()) else {
        return;
    };

    let is_shared_ending = cookie.domain().is_some_and(|domain| {
        let domain = domain.trim_start_matches('.').to_ascii_lowercase();
        let ending = psl::suffix(domain.as_bytes());

        ending.is_some_and(|ending| ending == domain.as_str()) && url.host_str() != Some(domain.as_str())
    });
    let is_refused = is_shared_ending
        || from_script && cookie.http_only() == Some(true)
        || cookie.secure() == Some(true) && url.scheme() != "https"
        || breaks_promise(&cookie);
    if is_refused {
        return;
    }

    let mut jar = cookies();
    let hidden = |known: &&cookie_store::Cookie| known.name() == cookie.name() && known.http_only() == Some(true);
    if from_script && jar.matches(url).iter().any(hidden) {
        return;
    }

    let _ = jar.insert_raw(&cookie, url);
}

fn breaks_promise(cookie: &RawCookie) -> bool {
    let is_secure = cookie.secure() == Some(true);
    let name = cookie.name().to_ascii_lowercase();
    if name.starts_with("__host-") && (cookie.domain().is_some() || cookie.path() != Some("/")) {
        return true;
    }

    let needs_secure = name.starts_with("__host-") || name.starts_with("__secure-") || cookie.same_site().is_some_and(|kind| kind.is_none());

    needs_secure && !is_secure
}

pub fn set_script_cookie(url: &Url, text: &str) {
    keep_cookie(url, text, true);
}

pub fn script_cookies(url: &Url) -> String {
    let jar = cookies();
    let shown = jar.matches(url).into_iter().filter(|cookie| cookie.http_only() != Some(true));
    let pairs: Vec<String> = shown.map(|cookie| format!("{}={}", cookie.name(), cookie.value())).collect();

    pairs.join("; ")
}

pub fn cookie_header(url: &Url, is_visit: bool) -> String {
    let jar = cookies();
    let sent = jar.matches(url).into_iter().filter(|cookie| !is_visit || !cookie.same_site().is_some_and(|kind| kind.is_strict()));
    let pairs: Vec<String> = sent.map(|cookie| format!("{}={}", cookie.name(), cookie.value())).collect();

    pairs.join("; ")
}

pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;

    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }

    let temporary = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&temporary)?;
    file.write_all(data)?;

    std::fs::rename(temporary, path)
}

pub fn site_name(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_string();
    let is_name = matches!(url.host(), Some(url::Host::Domain(_)));
    let known = psl::domain_str(&host).filter(|_| is_name).map(str::to_string);

    Some(known.unwrap_or(host))
}

pub fn accepted(is_page: bool) -> &'static str {
    match is_page {
        true => "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        false => "*/*",
    }
}

pub fn is_online() -> bool {
    let Ok(routes) = std::fs::read_to_string("/proc/net/route") else {
        return true;
    };

    let newer = std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default();
    let is_way_out = |line: &str| line.starts_with(&"0".repeat(32)) && !line.ends_with("lo");

    routes.lines().any(|line| line.split_whitespace().nth(1) == Some("00000000")) || newer.lines().any(is_way_out)
}

pub fn is_trustworthy(url: &Url) -> bool {
    let is_local = match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };

    url.scheme() == "https" || url.scheme() == "http" && is_local
}

pub fn same_site(first: &Url, second: &Url) -> bool {
    site_name(first).is_some_and(|name| site_name(second) == Some(name))
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Mode {
    Open,
    Embed,
    Script,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Trust {
    Nobody,
    Itself,
    Everyone,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Policy {
    #[default]
    Unset,
    Nothing,
    NoDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginElsewhere,
    StrictElsewhere,
    Everything,
}

const POLICIES: [(&str, Policy); 8] = [
    ("no-referrer", Policy::Nothing),
    ("no-referrer-when-downgrade", Policy::NoDowngrade),
    ("same-origin", Policy::SameOrigin),
    ("origin", Policy::Origin),
    ("strict-origin", Policy::StrictOrigin),
    ("origin-when-cross-origin", Policy::OriginElsewhere),
    ("strict-origin-when-cross-origin", Policy::StrictElsewhere),
    ("unsafe-url", Policy::Everything),
];

fn word(given: Option<&str>) -> String {
    given.filter(|word| word.len() < 16 && word.bytes().all(|byte| byte.is_ascii_lowercase() || byte == b'-')).unwrap_or("").to_string()
}

impl Policy {
    pub fn named(names: &str) -> Policy {
        let known = names.split(',').filter_map(|name| POLICIES.iter().find(|(known, _)| name.trim().eq_ignore_ascii_case(known)));

        known.last().map_or(Policy::Unset, |(_, policy)| *policy)
    }

    pub fn name(self) -> &'static str {
        POLICIES.iter().find(|(_, policy)| *policy == self).map_or("strict-origin-when-cross-origin", |(name, _)| name)
    }

    pub fn or(self, other: Policy) -> Policy {
        match self {
            Policy::Unset => other,
            _ => self,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub enum Speaker {
    #[default]
    Page,
    Nobody,
    At(Url),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Fence {
    #[default]
    None,
    NoCookies,
    Permission,
}

impl Trust {
    pub fn named(name: &str) -> Trust {
        match name {
            "omit" => Trust::Nobody,
            "include" => Trust::Everyone,
            _ => Trust::Itself,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub url: Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub owner: Option<Url>,
    pub mode: Mode,
    pub refresh: bool,
    pub private: bool,
    pub trust: Trust,
    pub is_blind: bool,
    pub stays: bool,
    pub fence: Fence,
    pub policy: Policy,
    pub speaker: Speaker,
    pub is_worker: bool,
    pub skips_service: bool,
    pub told_mode: String,
    pub told_redirect: String,
    pub kind: String,
}

#[derive(Clone, Copy, Default)]
struct Trail {
    distance: usize,
    has_strayed: bool,
}

const DISTANCES: [&str; 3] = ["same-origin", "same-site", "cross-site"];

fn distance(owner: &Url, url: &Url) -> usize {
    match owner.origin() == url.origin() {
        true => 0,
        false => 2 - same_site(owner, url) as usize,
    }
}

impl Request {
    pub fn get(url: Url) -> Request {
        Request {
            url,
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            owner: None,
            mode: Mode::Open,
            refresh: false,
            private: false,
            trust: Trust::Everyone,
            is_blind: false,
            stays: false,
            fence: Fence::None,
            policy: Policy::Unset,
            speaker: Speaker::Page,
            is_worker: false,
            skips_service: false,
            told_mode: String::new(),
            told_redirect: String::new(),
            kind: String::new(),
        }
    }

    pub fn in_manner(self, manner: &str) -> Request {
        let mut parts = manner.splitn(5, '|');
        let manner = parts.next().unwrap_or("");
        let policy = Policy::named(parts.next().unwrap_or(""));
        let told_mode = word(parts.next());
        let told_redirect = word(parts.next());
        let speaker = match parts.next().unwrap_or("about:client") {
            "" => Speaker::Nobody,
            address => Url::parse(address).ok().filter(|url| url.scheme() != "about").map_or(Speaker::Page, Speaker::At),
        };

        Request { is_blind: manner == "no-cors", stays: manner == "stay", policy, speaker, told_mode, told_redirect, ..self }
    }

    pub fn embed(url: Url) -> Request {
        Request { mode: Mode::Embed, ..Request::get(url) }
    }

    pub fn post(url: Url, form: String) -> Request {
        Request {
            method: "POST".to_string(),
            headers: vec![("Content-Type".to_string(), SIMPLE_TYPES[0].to_string())],
            body: Some(form.into_bytes()),
            ..Request::get(url)
        }
    }

    fn header(&self, name: &str) -> &str {
        let found = self.headers.iter().find(|(known, _)| known.eq_ignore_ascii_case(name));

        found.map_or("", |(_, value)| value)
    }

    fn may_send_cookies(&self, url: &Url) -> bool {
        if self.private || self.trust == Trust::Nobody || self.fence == Fence::NoCookies && self.is_unasked(url) {
            return false;
        }

        let Some(owner) = &self.owner else {
            return true;
        };

        if self.trust == Trust::Itself && owner.origin() != url.origin() {
            return false;
        }

        same_site(owner, url) || self.mode == Mode::Open && self.method == "GET"
    }

    fn is_foreign(&self, url: &Url) -> bool {
        self.mode == Mode::Script && self.owner.as_ref().is_some_and(|owner| owner.origin() != url.origin())
    }

    fn is_unasked(&self, url: &Url) -> bool {
        let is_plain = self.mode == Mode::Embed || self.is_blind;

        is_plain && self.owner.as_ref().is_some_and(|owner| owner.origin() != url.origin())
    }

    fn may_enter(&self, response: &Response) -> bool {
        if self.fence != Fence::Permission || !self.is_unasked(&response.url) {
            return true;
        }

        let is_near = self.owner.as_ref().is_some_and(|owner| same_site(owner, &response.url));
        match response.header("cross-origin-resource-policy") {
            Some("cross-origin") => true,
            Some("same-site") => is_near,
            Some(_) => false,
            None => response.header("access-control-allow-origin").is_some_and(|allowed| allowed == "*" || allowed == self.origin()),
        }
    }

    fn needs_permission(&self) -> bool {
        let kind = self.header("content-type").split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let is_simple = |name: &str| SIMPLE_HEADERS.iter().any(|known| name.eq_ignore_ascii_case(known));

        !matches!(self.method.as_str(), "GET" | "HEAD" | "POST")
            || !kind.is_empty() && !SIMPLE_TYPES.contains(&kind.as_str())
            || self.headers.iter().any(|(name, _)| !is_simple(name))
    }

    pub fn referrer(&self) -> String {
        self.referrer_for(&self.url)
    }

    fn referrer_for(&self, url: &Url) -> String {
        let speaker = match &self.speaker {
            Speaker::Page => self.owner.as_ref(),
            Speaker::Nobody => None,
            Speaker::At(address) => Some(address).filter(|address| self.owner.as_ref().is_some_and(|owner| owner.origin() == address.origin())).or(self.owner.as_ref()),
        };
        let Some(speaker) = speaker.filter(|speaker| matches!(speaker.scheme(), "http" | "https")) else {
            return String::new();
        };

        let mut whole = speaker.clone();
        whole.set_fragment(None);
        let _ = whole.set_username("");
        let _ = whole.set_password(None);
        let site = format!("{}/", speaker.origin().ascii_serialization());
        let is_near = speaker.origin() == url.origin();
        let is_downgrade = speaker.scheme() == "https" && url.scheme() == "http";
        let near_or = |other: String| match is_near { true => whole.to_string(), false => other };

        match self.policy {
            Policy::Nothing => String::new(),
            Policy::NoDowngrade | Policy::StrictOrigin | Policy::StrictElsewhere | Policy::Unset if is_downgrade => String::new(),
            Policy::Everything | Policy::NoDowngrade => whole.to_string(),
            Policy::SameOrigin => near_or(String::new()),
            Policy::Origin | Policy::StrictOrigin => site,
            Policy::OriginElsewhere | Policy::StrictElsewhere | Policy::Unset => near_or(site),
        }
    }

    fn origin(&self) -> String {
        self.owner.as_ref().map_or("null".to_string(), |owner| owner.origin().ascii_serialization())
    }
}

#[derive(Serialize, Deserialize)]
pub struct Response {
    pub url: Url,
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    pub fn fence(&self) -> Fence {
        if !is_trustworthy(&self.url) {
            return Fence::None;
        }

        let policy = |name: &str| self.header(name).map_or("", |value| value.split(';').next().unwrap_or("").trim());
        if policy("cross-origin-opener-policy") != "same-origin" {
            return Fence::None;
        }

        match policy("cross-origin-embedder-policy") {
            "require-corp" => Fence::Permission,
            "credentialless" => Fence::NoCookies,
            _ => Fence::None,
        }
    }

    pub fn page(url: Url, content_type: &str, body: Vec<u8>) -> Response {
        Response { url, status: 200, content_type: content_type.to_string(), headers: Vec::new(), body }
    }
}

type Task = Box<dyn FnOnce() + Send>;

#[derive(Clone)]
pub struct Pool {
    tasks: Sender<Task>,
}

impl Pool {
    pub fn start() -> Pool {
        let (tasks, queue) = channel::<Task>();
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..WORKERS {
            let queue: Arc<Mutex<Receiver<Task>>> = queue.clone();
            let work = move || {
                loop {
                    let next = queue.lock().unwrap().recv();
                    let Ok(task) = next else {
                        return;
                    };

                    task();
                }
            };
            std::thread::Builder::new().stack_size(WORKER_STACK).spawn(work).expect("worker thread");
        }

        Pool { tasks }
    }

    pub fn run(&self, task: impl FnOnce() + Send + 'static) {
        let _ = self.tasks.send(Box::new(task));
    }
}

const FENCED: &str = "the page only takes files that allow it, and this one doesn't";

type Failure = Box<dyn std::error::Error + Send + Sync>;

fn text_of(headers: &HeaderMap, name: &str) -> String {
    headers.get(name).and_then(|value| value.to_str().ok()).unwrap_or("").to_string()
}

fn background(request: &Request, url: &Url, trail: Trail) -> Vec<(&'static str, String)> {
    if !is_trustworthy(url) {
        return Vec::new();
    }

    let site = match &request.owner {
        Some(_) => DISTANCES[trail.distance],
        None => "none",
    };
    let is_page = matches!(request.kind.as_str(), "document" | "iframe");
    let mode = match (is_page, request.is_blind) {
        (true, _) => "navigate",
        (false, true) => "no-cors",
        (false, false) if request.told_mode.is_empty() => "cors",
        _ => request.told_mode.as_str(),
    };
    let kind = match request.kind.as_str() {
        "" => "empty",
        known => known,
    };

    vec![("Sec-Fetch-Site", site.to_string()), ("Sec-Fetch-Mode", mode.to_string()), ("Sec-Fetch-Dest", kind.to_string())]
}

fn send(request: &Request, url: &Url, method: &str, body: Option<&[u8]>, trail: Trail) -> Result<http::Response<Body>, Failure> {
    let mut builder = http::Request::builder().method(method).uri(url.as_str());
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if !FORBIDDEN_HEADERS.contains(&lower.as_str()) && !lower.starts_with("sec-") && !lower.starts_with("proxy-") {
            builder = builder.header(name, value);
        }
    }

    if request.header("accept").is_empty() {
        let wanted = accepted(request.mode == Mode::Open);
        builder = builder.header("Accept", wanted);
    }

    if request.header("accept-language").is_empty() {
        builder = builder.header("Accept-Language", "en-US,en;q=0.9");
    }

    for (name, value) in background(request, url, trail) {
        builder = builder.header(name, value);
    }

    let referrer = request.referrer_for(url);
    if !referrer.is_empty() {
        builder = builder.header("Referer", referrer);
    }

    if method != "GET" && method != "HEAD" || request.is_foreign(url) {
        builder = builder.header("Origin", match trail.has_strayed { true => "null".to_string(), false => request.origin() });
    }

    let is_visit = request.owner.as_ref().is_some_and(|owner| !same_site(owner, url));
    let cookies = cookie_header(url, is_visit);
    if request.may_send_cookies(url) && !cookies.is_empty() {
        builder = builder.header("Cookie", cookies);
    }

    let answer = match body {
        Some(body) => AGENT.run(builder.body(body)?)?,
        None => AGENT.run(builder.body(())?)?,
    };
    if request.may_send_cookies(url) {
        for value in answer.headers().get_all("set-cookie") {
            keep_cookie(url, &String::from_utf8_lossy(value.as_bytes()), false);
        }
    }

    Ok(answer)
}

fn ask_permission(request: &Request, url: &Url) -> Result<(), Failure> {
    let names: Vec<String> = request.headers.iter().map(|(name, _)| name.to_ascii_lowercase()).collect();
    let question = Request {
        headers: vec![
            ("Access-Control-Request-Method".to_string(), request.method.clone()),
            ("Access-Control-Request-Headers".to_string(), names.join(",")),
        ],
        private: true,
        ..request.clone()
    };
    let answer = send(&question, url, "OPTIONS", None, Trail { distance: request.owner.as_ref().map_or(0, |owner| distance(owner, url)), ..Trail::default() })?;
    let allowed = |name: &str, wanted: &str| {
        text_of(answer.headers(), name).split(',').any(|item| {
            let item = item.trim();

            item == "*" || item.eq_ignore_ascii_case(wanted)
        })
    };
    let method_allowed = matches!(request.method.as_str(), "GET" | "HEAD" | "POST")
        || allowed("access-control-allow-methods", &request.method);
    let headers_allowed = names.iter().all(|name| {
        SIMPLE_HEADERS[..3].contains(&name.as_str()) || allowed("access-control-allow-headers", name)
    });

    match is_shared(request, answer.headers()) && method_allowed && headers_allowed {
        true => Ok(()),
        false => Err("the other site doesn't allow this request".into()),
    }
}

fn is_shared(request: &Request, headers: &HeaderMap) -> bool {
    let allowed = text_of(headers, "access-control-allow-origin");
    if request.trust == Trust::Everyone {
        return allowed == request.origin() && text_of(headers, "access-control-allow-credentials") == "true";
    }

    allowed == "*" || allowed == request.origin()
}

fn header_list(headers: &HeaderMap) -> Vec<(String, String)> {
    let kept = headers.iter().filter(|(name, _)| !matches!(name.as_str(), "set-cookie" | "set-cookie2"));

    kept.map(|(name, value)| (name.to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())).collect()
}

fn visible_headers(request: &Request, foreign: bool, mut headers: Vec<(String, String)>) -> Vec<(String, String)> {
    let named = headers.iter().filter(|(name, _)| name == "access-control-expose-headers");
    let exposed = named.map(|(_, value)| value.to_ascii_lowercase()).collect::<Vec<_>>().join(",");
    let is_exposed = |name: &str| {
        let basic = ["cache-control", "content-language", "content-length", "content-type", "expires", "last-modified"];

        basic.contains(&name) || exposed.split(',').any(|item| matches!(item.trim(), "*") || item.trim() == name)
    };
    let is_script = request.mode == Mode::Script;
    headers.retain(|(name, _)| match name.as_str() {
        "x-frame-options" | "content-security-policy" | "content-disposition" if !foreign => true,
        "cross-origin-opener-policy" | "cross-origin-embedder-policy" if request.mode == Mode::Open => true,
        name => is_script && (!foreign || is_exposed(name)),
    });

    headers
}

pub struct Opened {
    pub url: Url,
    pub answer: http::Response<Body>,
    foreign: bool,
}

pub fn open(request: &Request) -> Result<Opened, Failure> {
    let mut url = request.url.clone();
    let mut method = request.method.to_ascii_uppercase();
    let mut body = request.body.as_deref();
    let mut foreign = false;
    let mut trail = Trail::default();
    for _ in 0..HOP_LIMIT {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!("Tarn can't open {}: addresses", url.scheme()).into());
        }

        foreign |= request.is_foreign(&url);
        if foreign && request.needs_permission() {
            if request.is_blind {
                return Err("this request needs the other site's permission".into());
            }

            ask_permission(request, &url)?;
        }

        let apart = request.owner.as_ref().map_or(0, |owner| distance(owner, &url));
        trail.distance = trail.distance.max(apart);
        let answer = send(request, &url, &method, body, trail)?;
        let target = text_of(answer.headers(), "location");
        let status = answer.status().as_u16();
        let stays = request.stays && !foreign;
        if !matches!(status, 301 | 302 | 303 | 307 | 308) || target.is_empty() || stays {
            if foreign && !request.is_blind && !is_shared(request, answer.headers()) {
                return Err("the other site doesn't share this with other pages".into());
            }

            return Ok(Opened { url, answer, foreign });
        }

        let mut next = url.join(&target)?;
        if next.fragment().is_none() {
            next.set_fragment(url.fragment());
        }

        if status == 303 || matches!(status, 301 | 302) && method == "POST" {
            method = "GET".to_string();
            body = None;
        }

        let is_page = matches!(request.kind.as_str(), "document" | "iframe");
        trail.has_strayed |= next.origin() != url.origin() && (is_page || apart > 0);
        url = next;
    }

    Err("the site sent Tarn around in circles".into())
}

pub fn fetch(request: &Request) -> Result<Response, Failure> {
    match request.url.scheme() {
        "data" => return data_url(&request.url),
        "file" => return local_file(&request.url),
        _ => {}
    }

    let is_plain = request.method == "GET" && request.headers.is_empty() && request.body.is_none();
    let is_bare = request.fence == Fence::NoCookies && request.is_unasked(&request.url);
    let may_cache = is_plain && !request.private && !is_bare && !request.is_foreign(&request.url);
    if may_cache && !request.refresh
        && let Some(cached) = cache_read(&request.url) {
            if !request.may_enter(&cached) {
                return Err(FENCED.into());
            }

            return Ok(Response { headers: visible_headers(request, false, cached.headers), ..cached });
        }

    let mut opened = open(request)?;
    let head = Response { headers: header_list(opened.answer.headers()), ..Response::page(opened.url.clone(), "", Vec::new()) };
    if !request.may_enter(&head) {
        return Err(FENCED.into());
    }

    if request.is_blind && opened.foreign {
        return Ok(Response::page(request.url.clone(), "", Vec::new()));
    }

    let headers = opened.answer.headers();
    let content_type = text_of(headers, "content-type");
    let lifetime = cache_lifetime(&text_of(headers, "cache-control"));
    let headers = head.headers;
    let status = opened.answer.status().as_u16();
    let mut body = Vec::new();
    opened.answer.body_mut().with_config().limit(BODY_LIMIT).reader().read_to_end(&mut body)?;
    body.shrink_to_fit();

    let response = Response { url: opened.url, status, content_type, headers, body };
    if may_cache && !opened.foreign && status == 200 && lifetime > 0 {
        cache_write(&request.url, &response, lifetime);
    }

    Ok(Response { headers: visible_headers(request, opened.foreign, response.headers), ..response })
}

pub fn data_url(url: &Url) -> Result<Response, Failure> {
    let raw = url.path();
    let (head, data) = raw.split_once(',').ok_or("broken data: address")?;
    let query = url.query().map(|query| format!("?{query}")).unwrap_or_default();
    let decoded: Vec<u8> = percent_decode(&format!("{data}{query}"));
    let body = match head.strip_suffix(";base64") {
        Some(_) => base64_decode(&decoded),
        None => decoded,
    };

    Ok(Response::page(url.clone(), &head.replace(";base64", ""), body))
}

fn local_file(url: &Url) -> Result<Response, Failure> {
    let path = url.to_file_path().map_err(|_| "broken file: address")?;
    let content_type = match path.extension().and_then(|extension| extension.to_str()) {
        Some("css") => "text/css",
        Some("txt") => "text/plain",
        Some("svg") => "image/svg+xml",
        Some("js" | "mjs") => "text/javascript",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("wasm") => "application/wasm",
        Some("woff2") => "font/woff2",
        Some("webm") => "video/webm",
        Some("mp4") => "video/mp4",
        _ => "text/html; charset=utf-8",
    };

    Ok(Response::page(url.clone(), content_type, std::fs::read(path)?))
}

pub fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut pos = 0;
    while pos < bytes.len() {
        let code = text.get(pos + 1..pos + 3).and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match code.filter(|_| bytes[pos] == b'%') {
            Some(byte) => {
                out.push(byte);
                pos += 3;
            }
            None => {
                out.push(bytes[pos]);
                pos += 1;
            }
        }
    }

    out
}

fn base64_decode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut bits = 0u32;
    let mut count = 0;
    for byte in data {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => continue,
        };
        bits = bits << 6 | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }

    out
}

fn cache_lifetime(control: &str) -> u64 {
    if control.contains("no-store") || control.contains("no-cache") || control.contains("private") {
        return 0;
    }

    let age = control.split(',').find_map(|part| part.trim().strip_prefix("max-age=")).unwrap_or("0");

    age.parse::<u64>().unwrap_or(0).min(30 * 24 * 3600)
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
}

fn base_dir(variable: &str, fallback: &str) -> PathBuf {
    let base = std::env::var_os(variable).map(PathBuf::from).unwrap_or_else(|| home().join(fallback));

    base.join("tarn")
}

pub fn cache_dir() -> PathBuf {
    base_dir("XDG_CACHE_HOME", ".cache")
}

pub fn data_dir() -> PathBuf {
    base_dir("XDG_DATA_HOME", ".local/share")
}

fn cache_path(url: &Url) -> PathBuf {
    cache_dir().join("http").join(format!("{:016x}", hash_text(url.as_str())))
}

pub fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write(bytes);

    hasher.finish()
}

pub fn hash_text(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);

    hasher.finish()
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs())
}

fn cache_read(url: &Url) -> Option<Response> {
    unpack(url, std::fs::read(cache_path(url)).ok()?)
}

fn unpack(url: &Url, mut data: Vec<u8>) -> Option<Response> {
    let split = data.iter().position(|byte| *byte == 0)?;
    let head = String::from_utf8(data[..split].to_vec()).ok()?;
    let mut lines = head.lines();
    let expires: u64 = lines.next()?.parse().ok()?;
    let requested = lines.next()?;
    let final_url = Url::parse(lines.next()?).ok()?;
    let content_type = lines.next().unwrap_or("").to_string();
    let headers: Vec<_> = lines.filter_map(|line| line.split_once(": ")).map(|(name, value)| (name.to_string(), value.to_string())).collect();
    if headers.is_empty() || expires < now() || requested != url.as_str() {
        return None;
    }

    data.drain(..=split);

    Some(Response { headers, ..Response::page(final_url, &content_type, data) })
}

fn pack(url: &Url, response: &Response, lifetime: u64) -> Vec<u8> {
    let headers: String = response.headers.iter().map(|(name, value)| format!("\n{name}: {value}")).collect();
    let head = format!("{}\n{}\n{}\n{}{headers}\0", now() + lifetime, url, response.url, response.content_type);
    let mut data = head.into_bytes();
    data.extend_from_slice(&response.body);

    data
}

fn cache_write(url: &Url, response: &Response, lifetime: u64) {
    keep_file(&cache_path(url), &pack(url, response, lifetime));
}

pub fn keep_file(path: &Path, data: &[u8]) {
    let temporary = path.with_extension(format!("{:?}", std::thread::current().id()));
    let saved = std::fs::create_dir_all(path.parent().unwrap()).and_then(|_| std::fs::write(&temporary, data));
    if saved.is_ok() {
        let _ = std::fs::rename(temporary, path);
    }
}

pub fn trim_cache(folder: &str, limit: u64) {
    let Ok(entries) = std::fs::read_dir(cache_dir().join(folder)) else {
        return;
    };

    let mut files: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let info = entry.metadata().ok()?;

            Some((info.modified().ok()?, info.len(), entry.path()))
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    let mut total = 0;
    for (_, size, path) in files {
        total += size;
        if total > limit {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub fn decode_text(body: &[u8], content_type: &str) -> String {
    let from_header = content_type.split("charset=").nth(1).map(|label| label.trim_matches(['"', ' ', ';']).to_string());
    let head = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_ascii_lowercase();
    let from_meta = head
        .split("charset=")
        .nth(1)
        .map(|rest| rest.trim_start_matches(['"', '\'']).chars().take_while(|ch| ch.is_alphanumeric() || *ch == '-' || *ch == '_').collect());
    let label = from_header.or(from_meta).unwrap_or_default();
    let encoding = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);

    encoding.decode(body).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_pages_keep_their_headers() {
        let url = Url::parse("https://a.test/").unwrap();
        let headers = vec![("x-frame-options".to_string(), "DENY".to_string()), ("x-own".to_string(), "a: b".to_string())];
        let page = Response { headers: headers.clone(), ..Response::page(url.clone(), "text/html", b"hi\0there".to_vec()) };
        let read = unpack(&url, pack(&url, &page, 60)).unwrap();
        assert_eq!((read.headers.clone(), read.body), (headers, page.body));
        assert_eq!(visible_headers(&Request::get(url.clone()), false, read.headers).len(), 1);

        let bare = Response::page(url.clone(), "text/html", Vec::new());
        assert!(unpack(&url, pack(&url, &bare, 60)).is_none());
    }

    fn answered(address: &str, headers: &[(&str, &str)]) -> Response {
        let headers = headers.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();

        Response { headers, ..Response::page(Url::parse(address).unwrap(), "text/html", Vec::new()) }
    }

    #[test]
    fn isolation_needs_both_headers_and_a_safe_connection() {
        let fence = |address: &str, opener: &str, embedder: &str| {
            answered(address, &[("Cross-Origin-Opener-Policy", opener), ("Cross-Origin-Embedder-Policy", embedder)]).fence()
        };
        assert_eq!(fence("https://a.test/", "same-origin", "require-corp"), Fence::Permission);
        assert_eq!(fence("https://a.test/", "same-origin; report-to=\"x\"", "credentialless"), Fence::NoCookies);
        assert_eq!(fence("http://127.0.0.1:80/", "same-origin", "require-corp"), Fence::Permission);
        assert_eq!(fence("http://a.test/", "same-origin", "require-corp"), Fence::None);
        assert_eq!(fence("https://a.test/", "unsafe-none", "require-corp"), Fence::None);
        assert_eq!(fence("https://a.test/", "same-origin", "unsafe-none"), Fence::None);
    }

    #[test]
    fn isolated_pages_only_load_files_that_agree() {
        let owner = Url::parse("https://www.a.test/").unwrap();
        let ask = |address: &str, fence| Request { owner: Some(owner.clone()), fence, ..Request::embed(Url::parse(address).unwrap()) };
        let enters = |address: &str, headers: &[(&str, &str)]| ask(address, Fence::Permission).may_enter(&answered(address, headers));
        assert!(enters("https://www.a.test/x", &[]));
        assert!(!enters("https://b.test/x", &[]));
        assert!(enters("https://b.test/x", &[("Cross-Origin-Resource-Policy", "cross-origin")]));
        assert!(!enters("https://b.test/x", &[("Cross-Origin-Resource-Policy", "same-site")]));
        assert!(enters("https://files.a.test/x", &[("Cross-Origin-Resource-Policy", "same-site")]));
        assert!(!enters("https://files.a.test/x", &[("Cross-Origin-Resource-Policy", "same-origin")]));
        assert!(ask("https://b.test/x", Fence::None).may_enter(&answered("https://b.test/x", &[])));

        let near = Url::parse("https://files.a.test/x").unwrap();
        assert!(ask(near.as_str(), Fence::None).may_send_cookies(&near));
        assert!(!ask(near.as_str(), Fence::NoCookies).may_send_cookies(&near));
    }

    #[test]
    fn data_addresses() {
        let read = |address: &str| fetch(&Request::get(Url::parse(address).unwrap())).unwrap();
        assert_eq!(read("data:text/plain,a%20b").body, b"a b");
        assert_eq!(read("data:text/plain;base64,VGFybg==").body, b"Tarn");
        assert_eq!(read("data:text/css,p{}").content_type, "text/css");
    }

    #[test]
    fn sites_follow_the_public_suffix_list() {
        let site = |first: &str, second: &str| same_site(&Url::parse(first).unwrap(), &Url::parse(second).unwrap());
        assert!(site("https://en.wikipedia.org", "https://login.wikipedia.org"));
        assert!(!site("https://one.github.io", "https://two.github.io"));
        assert!(!site("https://one.co.uk", "https://two.co.uk"));
        assert!(site("http://127.0.0.1:1", "http://127.0.0.1:2"));
        assert!(!site("file:///a", "file:///a"));
    }

    #[test]
    fn scripts_cannot_touch_protected_cookies() {
        let url = Url::parse("https://shop.example.co.uk/").unwrap();
        keep_cookie(&url, "session=secret; HttpOnly", false);
        set_script_cookie(&url, "session=stolen");
        set_script_cookie(&url, "wide=1; Domain=co.uk");
        set_script_cookie(&url, "theme=dark");
        assert_eq!(script_cookies(&url), "theme=dark");
        assert!(cookie_header(&url, false).contains("session=secret"));
    }

    #[test]
    fn cookies_keep_their_promises() {
        let url = Url::parse("https://promises.example/").unwrap();
        for refused in ["__Host-a=1; Path=/", "__Secure-b=1", "c=1; SameSite=None", "__Host-d=1; Secure; Domain=promises.example; Path=/"] {
            keep_cookie(&url, refused, false);
        }

        keep_cookie(&url, "__Host-good=1; Secure; Path=/", false);
        assert_eq!(cookie_header(&url, false), "__Host-good=1");
        keep_cookie(&url, "strict=1; SameSite=Strict", false);
        assert_eq!(cookie_header(&url, true), "__Host-good=1");

        let owner = Url::parse("https://www.promises.example/").unwrap();
        let ask = |trust| Request { owner: Some(owner.clone()), mode: Mode::Script, trust, ..Request::get(url.clone()) };
        assert!(ask(Trust::Everyone).may_send_cookies(&url));
        assert!(!ask(Trust::Itself).may_send_cookies(&url));
        assert!(ask(Trust::Itself).may_send_cookies(&owner));
        assert!(!ask(Trust::Nobody).may_send_cookies(&owner));
    }

    #[test]
    fn percent_codes() {
        assert_eq!(percent_decode("a%2Fb%zz%"), b"a/b%zz%");
    }
}

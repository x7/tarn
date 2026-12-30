mod draw;
mod input;
pub mod pen;
mod popup;
mod shape;
mod tab;
mod theme;

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use softbuffer::{Context, Surface};
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalSize};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::ModifiersState;
use winit::window::{Fullscreen, Icon as WindowIcon, Window, WindowId};

use crate::canvas::Rect;
use crate::dom::NodeId;
use crate::forge::CODE_CACHE;
use crate::edit::TextEdit;
use crate::host::{Event, Host, may_open};
use crate::memory::{give_back, process_bytes};
use crate::messages::{Action, Choice, FromPage, Input, Opening, SPARE_IDS};
use crate::net::{self, Mode, Request, Response};
use crate::page::can_show;
use crate::embeds::{Echo, Keeper};
use crate::remote::RemotePage;
use crate::sandbox::Zygote;
use crate::storage::Storage;
use crate::store::Store;
use crate::style::Viewport;
use crate::{fonts, images, pages};
use popup::{Command, Kind, Popup, Row};
use shape::Target;
use tab::{Entry, Incoming, Move, Pending, Tab};

const MB: usize = 1024 * 1024;
const LIMITS: [usize; 4] = [64, 128, 256, 512];
const FRAME: Duration = Duration::from_millis(16);
const SWEEP: Duration = Duration::from_secs(5);
const FREEZE_AFTER: Duration = Duration::from_secs(20);
const DISCARD_AFTER: Duration = Duration::from_secs(600);
const NOTICE_TIME: Duration = Duration::from_secs(4);
const HOLD_STEP: Duration = Duration::from_millis(4);
const LONGEST_HOLD: Duration = Duration::from_millis(100);
const BLINK: Duration = Duration::from_millis(550);
const FRAME_PATIENCE: Duration = Duration::from_millis(200);
const GESTURE_TIME: Duration = Duration::from_secs(2);
const CACHE_LIMIT: u64 = 200 * 1024 * 1024;
const ICON: &[u8] = include_bytes!("../../assets/tarn.svg");

pub fn megabytes(bytes: usize) -> String {
    let value = bytes as f32 / MB as f32;
    match value < 10.0 {
        true => format!("{value:.1} MB"),
        false => format!("{value:.0} MB"),
    }
}

pub struct Browser {
    window: Rc<Window>,
    host: Host,
    events: Receiver<Event>,
    tabs: Vec<Tab>,
    current: usize,
    next_page: u64,
    closed: Vec<(Vec<Entry>, usize)>,
    store: Store,
    storage: Storage,
    last_input: Instant,
    waiting: Instant,
    popup: Option<Popup>,
    address: TextEdit,
    address_view: f32,
    typing: bool,
    finder: Option<TextEdit>,
    finding: bool,
    pointer: (f32, f32),
    hover: Target,
    pressed: Option<Target>,
    modifiers: ModifiersState,
    clicks: (Instant, (f32, f32), u32),
    wheel: (f32, f32),
    last_frame: Instant,
    scroll_grab: Option<f32>,
    clipboard: Option<arboard::Clipboard>,
    dark: bool,
    buttons: String,
    scale: f32,
    size: (f32, f32),
    limit: usize,
    redraw: bool,
    held: Option<Instant>,
    notice: Option<(String, Instant)>,
    status: Option<String>,
    window_focused: bool,
    caret_since: Instant,
    last_sweep: Instant,
    was_loading: bool,
    quit: bool,
    filled: Option<u64>,
    was_filled: bool,
}

fn settings_path() -> std::path::PathBuf {
    net::data_dir().join("limit")
}

fn typed_url(typed: &str) -> Url {
    let typed = typed.trim();
    let search = || Url::parse_with_params("https://html.duckduckgo.com/html/", [("q", typed)]).unwrap();
    if typed.contains(char::is_whitespace) {
        return search();
    }

    if typed.starts_with('/') {
        return Url::from_file_path(typed).unwrap_or_else(|_| search());
    }

    let known = Url::parse(typed).ok().filter(|url| matches!(url.scheme(), "http" | "https" | "file" | "tarn" | "data"));
    if let Some(url) = known {
        return url;
    }

    let host = typed.split(['/', '?', '#']).next().unwrap_or("");
    let name = host.split(':').next().unwrap_or("");
    let is_local = name == "localhost" || name.parse::<std::net::Ipv4Addr>().is_ok();
    let is_address = is_local || name.contains('.') && !name.starts_with('.') && !name.ends_with('.');
    let scheme = match is_local {
        true => "http",
        false => "https",
    };

    Url::parse(&format!("{scheme}://{typed}")).ok().filter(|_| is_address).unwrap_or_else(search)
}

impl Browser {
    fn new(window: Rc<Window>, zygote: Zygote, wake: EventLoopProxy<()>, addresses: &[String]) -> Browser {
        let ring = move || {
            let _ = wake.send_event(());
        };
        let (host, events) = Host::new(zygote, Arc::new(ring));
        let saved = std::fs::read_to_string(settings_path()).ok().and_then(|text| text.trim().parse::<usize>().ok());
        let now = Instant::now();
        let mut browser = Browser {
            host,
            events,
            tabs: Vec::new(),
            current: 0,
            next_page: SPARE_IDS,
            closed: Vec::new(),
            store: Store::open(),
            storage: Storage::default(),
            last_input: now.checked_sub(GESTURE_TIME).unwrap_or(now),
            waiting: now,
            popup: None,
            address: TextEdit::default(),
            address_view: 0.0,
            typing: false,
            finder: None,
            finding: false,
            pointer: (-1.0, -1.0),
            hover: Target::None,
            pressed: None,
            modifiers: ModifiersState::empty(),
            clicks: (now, (0.0, 0.0), 0),
            wheel: (0.0, 0.0),
            last_frame: now,
            scroll_grab: None,
            clipboard: None,
            dark: theme::prefers_dark(),
            buttons: theme::window_buttons(),
            scale: 1.0,
            size: (1.0, 1.0),
            limit: saved.filter(|value| LIMITS.contains(value)).unwrap_or(128) * MB,
            redraw: true,
            held: None,
            notice: None,
            status: None,
            window_focused: true,
            caret_since: now,
            last_sweep: now,
            was_loading: false,
            quit: false,
            filled: None,
            was_filled: false,
            window,
        };
        browser.resized(browser.window.inner_size());
        match addresses.is_empty() {
            true => browser.new_tab(),
            false => addresses.iter().for_each(|address| browser.open_tab(Request::get(typed_url(address)), true)),
        }

        browser
    }

    fn resized(&mut self, size: PhysicalSize<u32>) {
        self.scale = self.window.scale_factor() as f32;
        self.size = (size.width as f32 / self.scale, size.height as f32 / self.scale);
        self.popup = None;
        self.redraw = true;
        self.fit_page();
    }

    fn viewport(&self, zoom: f32) -> Viewport {
        let content = self.content();

        Viewport { width: content.w / zoom, height: content.h / zoom, scale: self.scale * zoom, dark: self.dark }
    }

    fn fit_page(&mut self) {
        let Some(tab) = self.tabs.get(self.current) else {
            return;
        };

        let viewport = self.viewport(tab.zoom());
        let area = self.content().scaled(self.scale).snapped();
        let tab = &mut self.tabs[self.current];
        if let Some(page) = &mut tab.page {
            page.fit(viewport);
            page.show(area.w as usize, area.h as usize);
        }

        if let Some(incoming) = &mut tab.incoming {
            incoming.page.fit(viewport);
        }
    }

    fn go(&mut self, index: usize, request: Request, kind: Move) {
        let page = self.next_page;
        self.next_page += SPARE_IDS;
        self.tabs[index].stop();
        self.redraw = true;
        let from = request.owner.as_ref().and_then(net::site_name);
        let referrer = request.referrer();
        if request.url.scheme() == "tarn" {
            if request.url.path() == "clear-data" {
                self.storage.clear();
                crate::records::clear();
                self.host.forget_services();
                net::forget_cookies();
            }

            let response = pages::internal(&request.url, &mut self.store);
            self.receive(index, response, Pending { page, url: request.url, kind, from, referrer });
            return;
        }

        self.tabs[index].pending = Some(Pending { page, url: request.url.clone(), kind, from, referrer });
        self.host.fetch_document(page, request);
        self.show_address();
    }

    fn receive(&mut self, index: usize, response: Response, pending: Pending) {
        let is_attachment = response.headers.iter().any(|(name, value)| {
            name == "content-disposition" && value.trim_start().to_ascii_lowercase().starts_with("attachment")
        });
        if is_attachment || !can_show(&response.content_type) {
            self.download(index, &response);
            return;
        }

        let Pending { page: id, url: _, kind, from, referrer } = pending;
        let tab = &self.tabs[index];
        let scroll = match kind {
            Move::Push => (0.0, 0.0),
            Move::To(at) => tab.entries.get(at).map_or((0.0, 0.0), |entry| entry.scroll),
            Move::Replace => tab.page.as_ref().map(|page| page.status.scroll).unwrap_or_default(),
        };
        let place = match kind {
            Move::Push => tab.entries.len().min(tab.at + 1),
            Move::To(at) => at,
            Move::Replace => tab.at,
        };
        let origin = response.url.origin().ascii_serialization();
        let failed = response.status == pages::FAILED;
        let opening = Opening {
            viewport: self.viewport(tab.zoom()),
            scroll,
            visited: self.store.visited_from(&response.url),
            image_limit: self.limit,
            stored: self.storage.read(&response.url),
            session: tab.session.get(&origin).cloned().unwrap_or_default(),
            place,
            referrer,
            framing: None,
            service: String::new(),
            response,
        };
        let process = match self.host.process_for(&opening.response.url, id) {
            Ok(process) => process,
            Err(error) => {
                self.tell(format!("Tarn couldn't start a page: {error}"));
                return;
            }
        };

        let page = RemotePage::open(id, process, opening);
        self.tabs[index].incoming = Some(Incoming { page, kind, failed, since: Instant::now(), icon: None, from });
        self.commit(index);
    }

    fn commit(&mut self, index: usize) {
        let page = self.tabs[index].page.as_ref().map(|page| page.id);
        let added = self.tabs[index].commit_ready();
        if self.tabs[index].page.as_ref().map(|page| page.id) == page {
            return;
        }

        if let Some((url, title, from)) = added {
            self.store.add(&url, &title, from);
        }

        self.redraw = true;
        if index != self.current {
            return;
        }

        if self.finder.is_some() {
            self.close_finder();
        }

        self.stop_filling();
        self.wheel = (0.0, 0.0);
        self.waiting = Instant::now();
        self.fit_page();
        self.show_address();
        self.retitle();
        self.point_again();
    }

    fn download(&mut self, index: usize, response: &Response) {
        let suggested = response.headers.iter().find(|(name, _)| name == "content-disposition").and_then(|(_, value)| {
            let name = value.split(';').find_map(|part| part.trim().strip_prefix("filename="))?;

            Some(name.trim_matches('"'))
        });
        let address = response.url.path_segments().and_then(|mut parts| parts.next_back()).unwrap_or("");
        let last = suggested.unwrap_or(address);
        let decoded = String::from_utf8_lossy(&net::percent_decode(last)).replace(['/', '\0'], "_");
        let name = match decoded.trim_start_matches('.') {
            "" => "download".to_string(),
            name => name.to_string(),
        };
        let folder = net::home().join("Downloads");
        let (stem, ending) = name.rsplit_once('.').map_or((name.as_str(), String::new()), |(stem, ending)| {
            (stem, format!(".{ending}"))
        });
        let free = (0..1000)
            .map(|count| match count {
                0 => folder.join(&name),
                _ => folder.join(format!("{stem} ({count}){ending}")),
            })
            .find(|path| !path.exists());
        let saved = free.and_then(|path| {
            std::fs::create_dir_all(&folder).and_then(|_| std::fs::write(&path, &response.body)).ok()?;

            path.file_name().map(|name| name.to_string_lossy().into_owned())
        });
        self.tell(match saved {
            Some(name) => format!("Saved {name} to Downloads"),
            None => format!("Couldn't save {name}"),
        });
        if self.tabs[index].page.is_none() && self.tabs.len() > 1 {
            self.close_tab(index);
            return;
        }

        self.show_address();
    }

    fn tell(&mut self, text: String) {
        self.notice = Some((text, Instant::now()));
        self.redraw = true;
    }

    fn start_request() -> Request {
        Request::get(Url::parse("tarn:start").unwrap())
    }

    fn new_tab(&mut self) {
        self.open_tab(Browser::start_request(), true);
        self.address = TextEdit::default();
        self.focus_address();
    }

    fn open_tab(&mut self, request: Request, front: bool) {
        let at = (self.current + 1).min(self.tabs.len());
        self.tabs.insert(at, Tab { hidden: Some(Instant::now()), ..Tab::default() });
        self.go(at, request, Move::Push);
        if front {
            self.switch(at);
        }
    }

    fn switch(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }

        if let Some(old) = self.tabs.get_mut(self.current).filter(|_| index != self.current) {
            old.send(Input::Leave);
            old.hidden = Some(Instant::now());
            old.page.iter_mut().for_each(RemotePage::hide);
        }

        self.stop_filling();
        self.close_finder();
        self.waiting = Instant::now();
        self.current = index;
        self.typing = false;
        self.wheel = (0.0, 0.0);
        let tab = &mut self.tabs[index];
        tab.hidden = None;
        tab.frozen = false;
        let asleep = tab.page.is_none() && tab.pending.is_none() && tab.incoming.is_none();
        let at = tab.at;
        if let Some(request) = tab.request_for(at).filter(|_| asleep) {
            self.go(index, request, Move::To(at));
        }

        self.fit_page();
        self.show_address();
        self.retitle();
        self.redraw = true;
    }

    fn close_tab(&mut self, index: usize) {
        let mut tab = self.tabs.remove(index);
        tab.remember_place();
        if !tab.entries.is_empty() {
            self.closed.push((tab.entries, tab.at));
            let extra = self.closed.len().saturating_sub(20);
            self.closed.drain(..extra);
        }

        drop(tab.page);
        if self.tabs.is_empty() {
            self.quit = true;
            return;
        }

        let next = match index < self.current {
            true => self.current - 1,
            false => self.current.min(self.tabs.len() - 1),
        };
        self.current = next;
        self.switch(next);
        self.point_again();
        self.tidy_memory();
    }

    fn reopen(&mut self) {
        let Some((entries, at)) = self.closed.pop() else {
            return;
        };

        let place = (self.current + 1).min(self.tabs.len());
        self.tabs.insert(place, Tab { entries, at, ..Tab::default() });
        self.switch(place);
    }

    fn travel(&mut self, forward: bool) {
        let tab = &mut self.tabs[self.current];
        if !tab.can_go(forward) {
            return;
        }

        tab.remember_place();
        let at = match forward {
            true => tab.at + 1,
            false => tab.at - 1,
        };
        if tab.is_same_document(at) {
            tab.at = at;
            let url = tab.entries[at].url.clone();
            tab.send(Input::Travel { at, url });
            return;
        }

        if let Some(request) = tab.request_for(at) {
            self.go(self.current, request, Move::To(at));
        }
    }

    fn reload(&mut self) {
        let url = self.tabs[self.current].shown_url().cloned();
        if let Some(url) = url {
            self.go(self.current, Request { refresh: true, ..Request::get(url) }, Move::Replace);
        }
    }

    fn navigate(&mut self, index: usize, asked: Request, new_tab: bool, replace: bool) {
        if let Some(owner) = self.tabs[index].page.as_ref().map(|page| page.url.clone()) {
            self.navigate_for(index, owner, asked, new_tab, replace, new_tab);
        }
    }

    fn act_early(&mut self, index: usize, action: Action) {
        let Some(incoming) = &mut self.tabs[index].incoming else {
            return;
        };

        if let Action::Navigate { request, new_tab: false, .. } = action {
            let (owner, kind) = (incoming.page.url.clone(), incoming.kind);
            if let Some(request) = passed_on(owner, request) {
                self.go(index, request, kind);
            }

            return;
        }

        incoming.page.status.ready = true;
        self.commit(index);
        self.act(index, action);
    }

    fn navigate_for(&mut self, index: usize, owner: Url, asked: Request, new_tab: bool, replace: bool, needs_user: bool) {
        let by_user = index == self.current && self.last_input.elapsed() < GESTURE_TIME;
        if needs_user && !by_user {
            return;
        }

        let Some(request) = passed_on(owner, asked) else {
            return;
        };

        if new_tab {
            self.open_tab(request, false);
            return;
        }

        let kind = match replace {
            true => Move::Replace,
            false => Move::Push,
        };
        self.go(index, request, kind);
    }

    fn act(&mut self, index: usize, action: Action) {
        match action {
            Action::Navigate { request, new_tab, replace, .. } => self.navigate(index, request, new_tab, replace),
            Action::Address { url, replace } => {
                let tab = &mut self.tabs[index];
                if tab.page.as_ref().is_none_or(|page| !page.process.owns_address(&url)) {
                    return;
                }

                tab.add_address(url.clone(), replace);
                if let Some(page) = &mut tab.page {
                    page.relocate(&url);
                }

                self.show_address();
            }
            Action::Travel(steps) if index == self.current => {
                for _ in 0..steps.unsigned_abs().min(50) {
                    self.travel(steps > 0);
                }
            }
            Action::Choose { node, area, options } if index == self.current => {
                let zoom = self.tabs[index].zoom();
                let content = self.content();
                let anchor = area.scaled(zoom).shift(content.x, content.y);
                let page = self.tabs[index].page.as_ref().map_or(0, |page| page.id);
                self.choose_from(page, node, anchor, options);
            }
            Action::Explain { area, text } if index == self.current => {
                let content = self.content();
                self.explain(area.scaled(self.tabs[index].zoom()).shift(content.x, content.y), &text);
            }
            _ => {}
        }
    }

    fn show_address(&mut self) {
        if self.typing {
            return;
        }

        let url = self.tabs[self.current].shown_url().filter(|url| url.as_str() != "tarn:start");
        self.address = TextEdit::new(url.map_or("", Url::as_str));
        self.address_view = 0.0;
        self.redraw = true;
    }

    fn retitle(&self) {
        self.window.set_title(&format!("{} \u{2013} Tarn", self.tabs[self.current].title()));
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::Document { page, result } => self.document_arrived(page, result),
            Event::Page { process, message } => self.page_said(process, message),
            Event::Gone { process } => self.process_gone(process),
        }
    }

    fn document_arrived(&mut self, id: u64, result: Result<Response, String>) {
        let waiting = |tab: &Tab| tab.pending.as_ref().is_some_and(|pending| pending.page == id);
        let Some(index) = self.tabs.iter().position(waiting) else {
            self.with_keeper(|tabs, keeper| {
                let page = tabs.iter_mut().filter_map(|tab| tab.page.as_mut()).find_map(|page| page.awaiting(id));
                if let Some((page, frame)) = page {
                    page.embed_arrived(frame, result, keeper);
                }
            });
            return;
        };

        let Some(pending) = self.tabs[index].pending.take() else {
            return;
        };

        let mut response = result.unwrap_or_else(|reason| pages::failure(&pending.url, &plain_reason(&reason)));
        if response.url.fragment().is_none() {
            response.url.set_fragment(pending.url.fragment());
        }

        net::save_cookies();
        self.receive(index, response, pending);
    }

    fn page_said(&mut self, process: u64, message: FromPage) {
        let Some(id) = message.page() else {
            return;
        };

        let Some(index) = self.tabs.iter_mut().position(|tab| tab.page_with(id, process).is_some()) else {
            self.embed_said(id, process, message);
            return;
        };

        if let FromPage::Frame { frame, order, .. } = message {
            self.with_keeper(|tabs, keeper| {
                if let Some(page) = tabs[index].page_with(id, process) {
                    page.direct(frame, order, keeper);
                }
            });
            return;
        }

        let tab = &mut self.tabs[index];
        let Some(page) = tab.page_with(id, process) else {
            return;
        };

        match message {
            FromPage::Status { status, .. } => {
                page.update(*status);
                self.status_changed(index);
            }
            FromPage::Painted { width, height, .. } => page.painted(width, height),
            FromPage::Icon { side, pixels, .. } => {
                let size = tiny_skia::IntSize::from_wh(side, side);
                tab.set_icon(id, size.and_then(|size| tiny_skia::Pixmap::from_vec(pixels, size)));
                self.redraw = true;
            }
            FromPage::Store { session, change, .. } => {
                let origin = page.url.origin();
                match session {
                    true => change.apply(tab.session.entry(origin.ascii_serialization()).or_default()),
                    false => {
                        let url = page.url.clone();
                        self.storage.change(&url, change);
                    }
                }
            }
            FromPage::Act { action, .. } if tab.page.as_ref().is_some_and(|page| page.id == id) => self.act(index, action),
            FromPage::Act { action, .. } => self.act_early(index, action),
            FromPage::Fullscreen { on, .. } if tab.page.as_ref().is_some_and(|page| page.id == id) => self.fill(index, id, on),
            FromPage::Copied { text, .. } if self.last_input.elapsed() < GESTURE_TIME => self.set_clipboard(text),
            FromPage::Unhandled { key, .. } if index == self.current => self.scroll_key(&key.key, key.shift),
            _ => {}
        }
    }

    fn with_keeper<R>(&mut self, run: impl FnOnce(&mut [Tab], &mut Keeper) -> R) -> R {
        let mut keeper =
            Keeper { host: &mut self.host, next: &mut self.next_page, storage: Some(&mut self.storage), limit: self.limit };

        run(&mut self.tabs, &mut keeper)
    }

    fn embed_said(&mut self, id: u64, process: u64, message: FromPage) {
        let holds = |tab: &mut Tab| tab.page.as_mut().is_some_and(|page| page.holds(id, process));
        let Some(index) = self.tabs.iter_mut().position(holds) else {
            return;
        };

        if matches!(message, FromPage::Status { .. }) && index == self.current {
            self.redraw = true;
        }

        let echo = self.with_keeper(|tabs, keeper| tabs[index].page.as_mut()?.embed_said(id, message, keeper));
        self.show_status();
        match echo {
            Some(Echo::Copied(text)) if self.last_input.elapsed() < GESTURE_TIME => self.set_clipboard(text),
            Some(Echo::Unhandled(key)) if index == self.current => self.scroll_key(&key.key, key.shift),
            Some(Echo::Act { page, action: Action::Choose { node, options, .. }, .. }) if index == self.current => {
                let (x, y) = self.pointer;
                self.choose_from(page, node, Rect::new(x, y, 0.0, 4.0), options);
            }
            Some(Echo::Act { action: Action::Explain { text, .. }, .. }) if index == self.current => {
                let (x, y) = self.pointer;
                self.explain(Rect::new(x, y, 0.0, 4.0), &text);
            }
            Some(Echo::Act { owner, action: Action::Navigate { request, new_tab, replace, .. }, .. }) => {
                self.navigate_for(index, owner, request, new_tab, replace, true);
            }
            _ => {}
        }
    }

    fn fill(&mut self, index: usize, page: u64, on: bool) {
        if !on {
            self.stop_filling();
            return;
        }

        let by_user = index == self.current && self.last_input.elapsed() < GESTURE_TIME;
        if by_user && self.filled.is_none() {
            self.was_filled = self.window.fullscreen().is_some();
            self.window.set_fullscreen(Some(Fullscreen::Borderless(None)));
            self.filled = Some(page);
            self.typing = false;
            self.popup = None;
            let site = self.tabs[index].page.as_ref().and_then(|page| page.url.host_str().map(str::to_string));
            self.tell(format!("{} fills the screen. Press Esc to leave.", site.unwrap_or_else(|| "This page".to_string())));
        }

        self.fit_page();
        self.tabs[index].send(Input::Fullscreen(by_user));
    }

    pub fn stop_filling(&mut self) {
        let Some(page) = self.filled.take() else {
            return;
        };

        if !self.was_filled {
            self.window.set_fullscreen(None);
        }

        self.fit_page();
        for tab in self.tabs.iter().filter(|tab| tab.page.as_ref().is_some_and(|known| known.id == page)) {
            tab.send(Input::Fullscreen(false));
        }

        self.notice = None;
        self.redraw = true;
    }

    fn choose_from(&mut self, page: u64, node: NodeId, anchor: Rect, options: Vec<Choice>) {
        let rows = options.iter().enumerate().map(|(at, choice)| Row {
            marked: choice.is_selected,
            command: (!choice.is_barred).then_some(Command::Choose(page, node, at)),
            ..Row::note(&choice.label, "")
        });
        self.popup = Some(Popup::new(Kind::Select, anchor, anchor.w.max(140.0), rows.collect(), self.size));
        self.redraw = true;
    }

    fn explain(&mut self, anchor: Rect, text: &str) {
        let is_busy = self.typing || self.popup.as_ref().is_some_and(|popup| popup.kind != Kind::Note);
        if is_busy {
            return;
        }

        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let width = draw::note_width(&text).min(self.size.0 - 12.0);
        self.popup = Some(Popup::new(Kind::Note, anchor, width, vec![Row::note(&text, "")], self.size));
        self.redraw = true;
    }

    fn status_changed(&mut self, index: usize) {
        if self.tabs[index].incoming.is_some() {
            self.commit(index);
        }

        if index == self.current {
            self.show_status();
            self.redraw = true;
        }
    }

    fn process_gone(&mut self, process: u64) {
        self.host.forget(process);
        for index in 0..self.tabs.len() {
            let tab = &mut self.tabs[index];
            tab.page.iter_mut().for_each(|page| page.lose(process));
            tab.incoming.take_if(|incoming| incoming.page.process.id == process);
            if !tab.uses(process) {
                continue;
            }

            tab.discard();
            let Some(url) = tab.entry().map(|entry| entry.url.clone()).filter(|_| tab.hidden.is_none()) else {
                continue;
            };

            let page = self.next_page;
            self.next_page += SPARE_IDS;
            let response = pages::failure(&url, "This page stopped working. Other tabs are fine.");
            self.receive(index, response, Pending { page, url, kind: Move::Replace, from: None, referrer: String::new() });
        }
    }

    fn next_wake(&self) -> Instant {
        let now = Instant::now();
        let notice = self.notice.as_ref().map(|(_, since)| *since + NOTICE_TIME);
        let blink = (self.has_caret() && self.window_focused).then_some(now + BLINK);
        let settling = (self.tabs.iter().any(|tab| tab.incoming.is_some())).then_some(now + Duration::from_millis(500));
        let sleepy = |tab: &Tab| tab.page.is_some() && tab.hidden.is_some();
        let sweep = self.tabs.iter().any(sleepy).then_some(self.last_sweep + SWEEP);
        let moving = (self.wheel != (0.0, 0.0)).then_some(self.last_frame + FRAME);
        let patience = self.is_waiting_for_frame().then_some(self.waiting + FRAME_PATIENCE);

        let held = self.held.filter(|since| since.elapsed() < LONGEST_HOLD).map(|_| now + HOLD_STEP);

        [held, patience, notice, blink, settling, sweep, moving].into_iter().flatten().min().unwrap_or(now + Duration::from_secs(60))
    }

    fn has_caret(&self) -> bool {
        self.typing || self.finding || self.tabs[self.current].page.as_ref().is_some_and(RemotePage::is_editing)
    }

    fn is_waiting_for_frame(&self) -> bool {
        let page = self.tabs[self.current].page.as_ref();

        page.is_some_and(|page| page.picture().is_none()) && self.waiting.elapsed() < FRAME_PATIENCE
    }

    fn must_hold(&mut self) -> bool {
        let is_painting = self.tabs[self.current].page.as_ref().is_some_and(RemotePage::is_painting);
        if !is_painting {
            self.held = None;
            return false;
        }

        self.may_hold()
    }

    fn may_hold(&mut self) -> bool {
        self.held.get_or_insert_with(Instant::now).elapsed() < LONGEST_HOLD
    }

    fn caret_on(&self) -> bool {
        (self.caret_since.elapsed().as_millis() / BLINK.as_millis()).is_multiple_of(2)
    }

    fn coast(&mut self) {
        if self.wheel == (0.0, 0.0) || self.last_frame.elapsed() < FRAME {
            return;
        }

        self.last_frame = Instant::now();
        let step = |left: f32| match left.abs() < 1.0 {
            true => left,
            false => left * 0.3,
        };
        let (dx, dy) = (step(self.wheel.0), step(self.wheel.1));
        self.wheel = (self.wheel.0 - dx, self.wheel.1 - dy);
        let (x, y) = self.page_point();
        let zoom = self.tabs[self.current].zoom();
        self.tabs[self.current].send(Input::Wheel { x, y, dx: dx / zoom, dy: dy / zoom });
        self.point_again();
    }

    fn tick(&mut self) -> bool {
        let events: Vec<Event> = self.events.try_iter().collect();
        for event in events {
            self.handle(event);
        }

        for index in 0..self.tabs.len() {
            if self.tabs[index].incoming.is_some() {
                self.commit(index);
            }
        }

        self.coast();
        if self.notice.as_ref().is_some_and(|(_, since)| since.elapsed() > NOTICE_TIME) {
            self.notice = None;
            self.redraw = true;
        }

        let caret = self.caret_on() && !self.typing && self.window_focused;
        self.tabs[self.current].page.iter_mut().for_each(|page| page.show_caret(caret));
        self.watch_title();
        let loading = self.tabs[self.current].is_loading();
        if self.was_loading && !loading {
            self.tidy_memory();
            self.redraw = true;
        }

        self.redraw |= loading != self.was_loading;
        self.was_loading = loading;
        if self.last_sweep.elapsed() > SWEEP {
            self.last_sweep = Instant::now();
            self.storage.save();
            self.sweep();
        }

        let has_news = self.redraw || self.tabs[self.current].page.as_ref().is_some_and(|page| page.fresh);

        has_news && !self.must_hold()
    }

    fn watch_title(&mut self) {
        let tab = &mut self.tabs[self.current];
        let title = tab.page.as_ref().map(|page| page.status.title.clone());
        let known = tab.entries.get_mut(tab.at);
        if let (Some(title), Some(entry)) = (title, known)
            && entry.title != title {
                entry.title = title;
                self.retitle();
                self.redraw = true;
            }
    }

    fn tidy_memory(&self) {
        fonts::with(|fonts| fonts.trim());
        give_back();
    }

    fn sweep(&mut self) {
        let mut changed = false;
        let limit = self.limit;
        for tab in &mut self.tabs {
            let Some(hidden) = tab.hidden.filter(|_| tab.page.is_some() && !tab.is_loading()) else {
                continue;
            };

            let edited = tab.page.as_ref().is_some_and(|page| page.status.edited);
            let too_big = tab.frozen && tab.memory() > limit / 2;
            if !edited && (too_big || hidden.elapsed() > DISCARD_AFTER) {
                tab.discard();
                changed = true;
                continue;
            }

            if !tab.frozen && hidden.elapsed() > FREEZE_AFTER {
                tab.freeze();
                changed = true;
            }
        }

        if changed {
            self.tidy_memory();
            self.redraw = true;
        }
    }

    fn set_limit(&mut self, megabytes: usize) {
        self.limit = megabytes * MB;
        for tab in &self.tabs {
            tab.send(Input::ImageLimit(megabytes * MB));
        }

        let _ = net::write_private(&settings_path(), megabytes.to_string().as_bytes());
    }

    fn memory_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            let used = tab.memory();
            let detail = match (tab.frozen, tab.page.is_some()) {
                (true, true) => format!("asleep, {}", megabytes(used)),
                (true, false) => "asleep, not in memory".to_string(),
                _ => megabytes(used),
            };
            rows.push(Row {
                marked: index == self.current,
                share: Some(used as f32 / self.limit as f32),
                ..Row::new(&tab.title(), &detail, Command::Switch(index))
            });
        }

        rows.push(Row::note("All of Tarn, window and shared code included", &megabytes(process_bytes(None) + self.host.bytes())).after_gap());
        let choices = LIMITS.map(|limit| (format!("{limit}"), Command::Limit(limit), limit * MB == self.limit));
        rows.push(Row { choices: choices.to_vec(), ..Row::note("Limit per tab, MB", "") });

        rows
    }

    fn open_memory(&mut self) {
        let anchor = self.bar_buttons()[3].1;
        let anchor = Rect::new(anchor.right() - 340.0, anchor.y, 340.0, anchor.h + 2.0);
        self.popup = Some(Popup::new(Kind::Memory, anchor, 340.0, self.memory_rows(), self.size));
        self.redraw = true;
    }
}

fn plain_reason(reason: &str) -> String {
    let lower = reason.to_lowercase();
    let known = [
        ("dns", "The address doesn't exist, or this computer is offline."),
        ("lookup", "The address doesn't exist, or this computer is offline."),
        ("resolve", "The address doesn't exist, or this computer is offline."),
        ("host not found", "The address doesn't exist, or this computer is offline."),
        ("refused", "The site refused the connection."),
        ("certificate", "The site's security certificate can't be trusted, so Tarn didn't open it."),
        ("timeout", "The site took too long to answer."),
    ];
    let found = known.iter().find(|(sign, _)| lower.contains(sign));

    found.map_or_else(|| reason.to_string(), |(_, text)| text.to_string())
}

struct App {
    wake: EventLoopProxy<()>,
    addresses: Vec<String>,
    zygote: Option<Zygote>,
    browser: Option<Browser>,
    surface: Option<Surface<Rc<Window>, Rc<Window>>>,
}

impl App {
    fn draw(&mut self) {
        let (Some(browser), Some(surface)) = (&mut self.browser, &mut self.surface) else {
            return;
        };

        let size = browser.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };

        if browser.is_waiting_for_frame() || browser.must_hold() {
            browser.redraw = true;
            return;
        }

        surface.resize(width, height).expect("a window surface");
        let mut buffer = surface.buffer_mut().expect("a window buffer");
        let everything = browser.redraw || browser.popup.is_some() || buffer.age() != 1;
        let is_whole = browser.paint(&mut buffer, size.width as usize, size.height as usize, everything);
        if !is_whole && browser.may_hold() {
            browser.redraw = true;
            return;
        }

        buffer.present().expect("the window to update");
    }
}

fn window_icon() -> Option<WindowIcon> {
    let image = images::decode(ICON, 64, 64)?;
    let pixels = image.pixels().iter().flat_map(|pixel| {
        let color = pixel.demultiply();

        [color.red(), color.green(), color.blue(), color.alpha()]
    });

    WindowIcon::from_rgba(pixels.collect(), 64, 64).ok()
}

impl ApplicationHandler<()> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        use winit::platform::wayland::WindowAttributesExtWayland;
        use winit::platform::x11::WindowAttributesExtX11;

        if self.browser.is_some() {
            return;
        }

        let attributes = Window::default_attributes()
            .with_title("Tarn")
            .with_decorations(false)
            .with_window_icon(window_icon())
            .with_inner_size(LogicalSize::new(1280.0, 860.0))
            .with_min_inner_size(LogicalSize::new(480.0, 320.0));
        let attributes = WindowAttributesExtX11::with_name(attributes, "tarn", "tarn");
        let attributes = WindowAttributesExtWayland::with_name(attributes, "tarn", "tarn");
        let window = Rc::new(event_loop.create_window(attributes).expect("a window"));
        window.set_ime_allowed(true);
        let context = Context::new(window.clone()).expect("a display connection");
        self.surface = Some(Surface::new(&context, window.clone()).expect("a window surface"));
        let zygote = self.zygote.take().expect("the page process starter");
        self.browser = Some(Browser::new(window, zygote, self.wake.clone(), &self.addresses));
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {}

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if event == WindowEvent::RedrawRequested {
            self.draw();
            return;
        }

        let Some(browser) = &mut self.browser else {
            return;
        };

        browser.input(event);
        if browser.quit {
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(browser) = self.browser.as_mut().filter(|browser| !browser.quit) else {
            return;
        };

        if browser.tick() {
            browser.window.request_redraw();
        }

        event_loop.set_control_flow(ControlFlow::WaitUntil(browser.next_wake()));
    }
}

pub fn run(zygote: Zygote, addresses: Vec<String>) {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| ["http", CODE_CACHE].into_iter().for_each(|folder| net::trim_cache(folder, CACHE_LIMIT)))
        .expect("cache cleaning thread");
    let event_loop = EventLoop::<()>::with_user_event().build().unwrap_or_else(|error| {
        eprintln!("Tarn can't open a window: {error}");
        std::process::exit(1);
    });
    let mut app = App { wake: event_loop.create_proxy(), addresses, zygote: Some(zygote), browser: None, surface: None };
    event_loop.run_app(&mut app).expect("the window to run");
    if let Some(browser) = &mut app.browser {
        browser.storage.save();
    }

    net::save_cookies();
}

#[cfg(test)]
mod tests {
    use super::{Request, Url, passed_on, typed_url};

    #[test]
    fn typed_text_becomes_an_address_or_a_search() {
        let cases = [
            ("en.wikipedia.org/wiki/Tarn", "https://en.wikipedia.org/wiki/Tarn"),
            ("http://example.com", "http://example.com/"),
            ("localhost:8080/a", "http://localhost:8080/a"),
            ("127.0.0.1", "http://127.0.0.1/"),
            ("tarn lake", "https://html.duckduckgo.com/html/?q=tarn+lake"),
            ("tarn", "https://html.duckduckgo.com/html/?q=tarn"),
            ("what is 3.5?", "https://html.duckduckgo.com/html/?q=what+is+3.5%3F"),
            ("/etc/hostname", "file:///etc/hostname"),
        ];
        for (typed, wanted) in cases {
            assert_eq!(typed_url(typed).as_str(), wanted, "{typed}");
        }
    }

    #[test]
    fn a_reload_skips_the_cache() {
        let here = Url::parse("https://example.com/#part").unwrap();
        for refresh in [true, false] {
            let request = passed_on(here.clone(), Request { refresh, ..Request::get(here.clone()) }).unwrap();
            assert_eq!(request.refresh, refresh);
        }
    }
}

fn passed_on(owner: Url, asked: Request) -> Option<Request> {
    if !may_open(&owner, &asked.url) {
        return None;
    }

    let mut request = Request { refresh: asked.refresh, ..Request::get(asked.url) };
    if asked.method == "POST" {
        request.method = asked.method;
        request.headers = asked.headers.into_iter().filter(|(name, _)| name == "Content-Type").collect();
        request.body = asked.body;
    }

    request.owner = Some(owner).filter(|owner| owner.scheme() != "tarn");
    request.mode = Mode::Open;

    Some(request)
}

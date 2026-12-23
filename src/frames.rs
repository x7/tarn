use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::rc::Rc;
use std::time::Duration;

use url::Url;

use crate::broker;
use crate::canvas::{Canvas, Rect};
use crate::embeds::{MOST_DEPTH, MOST_EMBEDS};
use crate::dom::{Element, NodeId, ROOT};
use rquickjs::TypedArray;

use crate::messages::{Action, FrameNews, FrameOrder, FrameSource, Framing, FromPage, Input, KeyPress, Opening, Parcel};
use crate::natives::{define, on_node, view};
use crate::net::{Request, Response, hash_text};
use crate::page::Page;
use crate::realms::{self, Seat, on_page};
use crate::style::Viewport;
use crate::surface::Surface;

const LEAST: f32 = 4.0;
const CALM: Duration = Duration::from_millis(8);

#[derive(Default)]
pub struct Frame {
    key: u64,
    is_open: bool,
    is_own: bool,
    is_done: bool,
    is_shown: bool,
    size: (f32, f32),
    screen: Option<Surface>,
}

#[derive(Default)]
pub struct Frames {
    entered: HashSet<NodeId>,
    list: HashMap<NodeId, Frame>,
    over: Option<NodeId>,
    grabbed: Option<NodeId>,
    focused: Option<NodeId>,
}

fn is_blank(address: &str) -> bool {
    let address = address.trim();

    address.is_empty() || address.starts_with("about:") || address.to_ascii_lowercase().starts_with("javascript:")
}

fn source_of(element: &Element) -> Option<(bool, &str)> {
    if let Some(markup) = element.attr("srcdoc") {
        return Some((true, markup));
    }

    element.attr("src").filter(|address| !is_blank(address)).map(|address| (false, address))
}

const FRAME_PATIENCE: Duration = Duration::from_secs(10);

fn is_lazy(element: &Element) -> bool {
    element.attr("loading").is_some_and(|value| value.eq_ignore_ascii_case("lazy"))
}

impl Frames {
    pub fn paint(&self, canvas: &mut Canvas, node: NodeId, device: &Rect) {
        let Some(screen) = self.list.get(&node).and_then(|frame| frame.screen.as_ref()) else {
            return;
        };

        let pixels = screen.steady_copy(CALM);
        let whole = Rect::new(device.x.round(), device.y.round(), screen.width as f32, screen.height as f32);
        canvas.with_clip(*device, |canvas| canvas.stamp(&whole, &pixels, tiny_skia::BlendMode::SourceOver));
    }

    pub fn over(&self) -> Option<u32> {
        self.over.map(NodeId::raw)
    }

    pub fn focused(&self) -> Option<u32> {
        self.focused.map(NodeId::raw)
    }
}

impl Page {
    pub fn is_framed(&self) -> bool {
        self.framing.is_some()
    }

    pub(crate) fn frame_order(&self, node: NodeId, order: FrameOrder) {
        self.outbox.tell(FromPage::Frame { page: self.id, frame: node.raw(), order });
    }

    fn frame_area(&self, node: NodeId) -> Option<Rect> {
        let layout = self.layout.as_ref()?;
        let id = layout.box_for(node)?;
        let content = layout.get(id).content_rect();
        let area = self.client_box(id)?;

        Some(Rect::new(area.x + content.x, area.y + content.y, content.w, content.h))
    }

    pub(crate) fn tend_frames(&mut self) {
        let is_frame = |node: &NodeId| self.dom.node(*node).tag() == "iframe";
        let nodes: Vec<NodeId> = self.dom.whole(ROOT).into_iter().filter(is_frame).collect();
        let gone: Vec<NodeId> = self.frames.list.keys().copied().filter(|node| !nodes.contains(node)).collect();
        gone.into_iter().for_each(|node| self.close_frame(node));
        for node in nodes {
            self.tend_frame(node);
        }
    }

    fn tend_frame(&mut self, node: NodeId) {
        let Some(element) = self.dom.element(node) else {
            return;
        };

        let is_lazy = is_lazy(element);
        let source = source_of(element);
        let is_near = source.is_some_and(|(is_markup, address)| is_markup || self.is_own_address(address)) && !is_lazy;
        let key = source.map_or(0, frame_key);
        let is_known = self.frames.list.contains_key(&node);
        let is_own = self.frames.list.get(&node).is_some_and(|frame| frame.is_own);
        if source.is_none() && !(is_own && is_known) {
            self.close_frame(node);
            self.frames.list.insert(node, Frame::default());
            if !is_known {
                self.tell(node, "load");
            }

            return;
        }

        let area = self.frame_area(node).filter(|area| area.w >= LEAST && area.h >= LEAST);
        let is_seen = self.visible && area.is_some() && self.near_view(node);
        if self.frames.list.get(&node).is_none_or(|frame| !frame.is_open || frame.key != key) {
            if !is_seen && !(is_near && self.visible) {
                return;
            }

            let Some(source) = self.frame_source(node) else {
                return;
            };

            self.open_frame(node, source, key, false);
        }

        let Some(frame) = self.frames.list.get_mut(&node).filter(|frame| frame.is_open) else {
            return;
        };

        let (width, height) = area.map_or(frame.size, |area| (area.w, area.h));
        let was_shown = std::mem::replace(&mut frame.is_shown, is_seen);
        if was_shown == is_seen && frame.size == (width, height) {
            return;
        }

        frame.size = (width, height);
        frame.screen.take_if(|_| !is_seen);
        self.frame_order(node, FrameOrder::Fit { width, height, is_shown: is_seen });
    }

    fn is_own_address(&self, address: &str) -> bool {
        self.join(address).is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.origin() == self.home().origin())
    }

    pub fn awaits_frames(&self) -> bool {
        self.opened.elapsed() < FRAME_PATIENCE && self.frames.list.values().any(|frame| frame.is_open && !frame.is_done)
    }

    pub fn holds_frame(&self, node: NodeId) -> bool {
        self.dom.contains(node) && self.is_connected(node)
    }

    pub fn is_entered(&self) -> bool {
        let holder = self.holder().and_then(|(holder, node)| Some((realms::by_id(holder)?, node)));

        holder.is_some_and(|(seat, node)| unsafe { &*seat.page }.frames.entered.contains(&node))
    }

    fn enter_frame(&mut self, node: NodeId) -> Option<Rc<Seat>> {
        self.frames.entered.insert(node);
        if let Some(seat) = realms::framed(self.id, node) {
            return Some(seat);
        }

        let element = self.dom.element(node).filter(|element| source_of(element).is_none())?;
        let is_open = element.attr("sandbox").is_none_or(|rules| rules.split_whitespace().any(|rule| rule == "allow-same-origin"));
        let depth = self.framing.as_ref().map_or(0, |framing| framing.depth);
        if !is_open || !self.holds_frame(node) || depth >= MOST_DEPTH || self.frames.list.len() >= MOST_EMBEDS {
            return None;
        }

        let name = element.attr("name").unwrap_or_default().to_string();
        self.open_blank(node, name, depth);

        realms::framed(self.id, node)
    }

    fn open_blank(&mut self, node: NodeId, name: String, depth: u8) {
        self.update();
        let (width, height) = self.frame_area(node).map_or((300.0, 150.0), |area| (area.w.max(1.0), area.h.max(1.0)));
        let page = realms::spare_id(self.id);
        let may_fill = self.may_frame_fill(node);
        self.outbox.flush();
        broker::send(&FromPage::Frame { page: self.id, frame: node.raw(), order: FrameOrder::Adopt { page, name: name.clone(), may_fill } });
        let framing = Framing {
            name,
            base: self.base.clone(),
            may_script: true,
            is_foreign: self.framing.as_ref().is_some_and(|framing| framing.is_foreign),
            may_fill,
            depth: depth + 1,
            holder: Some((self.id, node.raw())),
        };
        let blank = Opening::blank(Url::parse("about:blank").expect("a fixed address"), self.service.clone());
        let opening = Opening {
            viewport: Viewport { width, height, ..self.viewport() },
            image_limit: self.image_limit / 4,
            referrer: self.url.to_string(),
            framing: Some(framing),
            ..blank
        };
        let frame = self.frames.list.entry(node).or_default();
        (frame.is_open, frame.is_own, frame.is_done, frame.key) = (true, true, true, 0);
        let mut page = Page::new(page, opening, self.outbox.clone());
        page.be_complete();
        realms::born(page);
    }

    fn frame_source(&self, node: NodeId) -> Option<FrameSource> {
        let (is_markup, text) = source_of(self.dom.element(node)?)?;
        let page = |url: Url, kind: &str, body: Vec<u8>| FrameSource::Document(Response::page(url, kind, body));
        if is_markup {
            return Some(page(Url::parse("about:srcdoc").ok()?, "text/html; charset=utf-8", text.as_bytes().to_vec()));
        }

        let url = self.join(text)?;
        match url.scheme() {
            "blob" => self.blobs.get(url.as_str()).map(|(kind, bytes)| page(url.clone(), kind, bytes.clone())),
            "data" => crate::net::data_url(&url).ok().map(FrameSource::Document),
            _ => Some(FrameSource::Address(Request { policy: self.policy_of(node), ..Request::get(url) })),
        }
    }

    pub(crate) fn aim_frame(&mut self, node: NodeId, request: Request) {
        let source = self.dom.element(node).and_then(source_of);
        let key = source.map_or(0, frame_key);
        self.open_frame(node, FrameSource::Address(request), key, source.is_none());
    }

    fn open_frame(&mut self, node: NodeId, source: FrameSource, key: u64, is_own: bool) {
        let attr = |name: &str| self.dom.element(node).and_then(|element| element.attr(name)).map(str::to_string);
        let (name, sandbox) = (attr("name").unwrap_or_default(), attr("sandbox"));
        let may_fill = self.may_frame_fill(node);
        self.frame_order(node, FrameOrder::Open { source, name, sandbox, may_fill });
        let frame = self.frames.list.entry(node).or_default();
        (frame.key, frame.is_open, frame.is_own, frame.is_done) = (key, true, is_own, false);
    }

    fn close_frame(&mut self, node: NodeId) {
        self.frames.entered.remove(&node);
        let was_open = self.frames.list.remove(&node).is_some_and(|frame| frame.is_open);
        if was_open {
            self.frame_order(node, FrameOrder::Close);
            self.needs_paint = true;
        }

        for place in [&mut self.frames.over, &mut self.frames.grabbed, &mut self.frames.focused] {
            place.take_if(|current| *current == node);
        }
    }

    pub(crate) fn drop_frames(&mut self) {
        let gone: Vec<NodeId> = self.frames.list.keys().copied().filter(|node| !self.dom.contains(*node)).collect();
        gone.into_iter().for_each(|node| self.close_frame(node));
    }

    pub fn frame_news(&mut self, name: u32, news: FrameNews, file: Option<OwnedFd>) {
        let node = NodeId::from_raw(name);
        if let FrameNews::Post { data, origin } = news {
            self.posted(name, data, origin);
            return;
        }

        let Some((node, frame)) = node.and_then(|node| Some((node, self.frames.list.get_mut(&node)?))) else {
            return;
        };

        match news {
            FrameNews::Screen { width, height } => frame.screen = file.and_then(|file| Surface::map(&file, width, height).ok()),
            FrameNews::Painted => self.needs_paint = true,
            FrameNews::Loaded => {
                frame.is_done = true;
                self.tell(node, "load");
            }
            FrameNews::Overscroll { dx, dy } => {
                if !self.wheel_from(Some(node), dx, dy) {
                    self.overscrolled(dx, dy);
                }
            }
            FrameNews::Fullscreen(on) => self.frame_fullscreen(node, on),
            FrameNews::Post { .. } => {}
        }
    }

    pub fn overscrolled(&mut self, dx: f32, dy: f32) {
        if self.is_framed() {
            self.outbox.tell(FromPage::Overscroll { page: self.id, dx, dy });
        }
    }

    fn frame_at(&self, x: f32, y: f32) -> Option<NodeId> {
        if self.frames.list.is_empty() {
            return None;
        }

        let node = self.element_under(x, y)?;
        let is_inside = |frame: &Frame| frame.is_shown && self.frame_area(node).is_some_and(|area| area.contains(x, y));

        self.frames.list.get(&node).is_some_and(is_inside).then_some(node)
    }

    fn inner_point(&self, node: NodeId, x: f32, y: f32) -> (f32, f32) {
        let area = self.frame_area(node).unwrap_or_default();

        (x - area.x, y - area.y)
    }

    pub(crate) fn hover_frame(&mut self, x: f32, y: f32) {
        let over = self.frames.grabbed.or_else(|| self.frame_at(x, y));
        let before = std::mem::replace(&mut self.frames.over, over);
        if let Some(node) = before.filter(|_| before != over) {
            self.frame_order(node, FrameOrder::Input(Input::Leave));
        }

        if let Some(node) = over {
            let (x, y) = self.inner_point(node, x, y);
            self.frame_order(node, FrameOrder::Input(Input::Hover(x, y)));
        }
    }

    pub(crate) fn leave_frame(&mut self) {
        if let Some(node) = self.frames.over.take() {
            self.frame_order(node, FrameOrder::Input(Input::Leave));
        }
    }

    pub(crate) fn press_frame(&mut self, x: f32, y: f32, clicks: u32, extend: bool, button: u8) -> bool {
        let node = self.frame_at(x, y);
        self.focus_frame(node);
        let Some(node) = node else {
            return false;
        };

        self.set_focus(None);
        self.selection = None;
        self.needs_paint = true;
        self.frames.grabbed = Some(node);
        let (x, y) = self.inner_point(node, x, y);
        self.frame_order(node, FrameOrder::Input(Input::Press { x, y, clicks, extend, button }));

        true
    }

    pub(crate) fn release_frame(&mut self, x: f32, y: f32, new_tab: bool) -> bool {
        let Some(node) = self.frames.grabbed.take() else {
            return false;
        };

        let (x, y) = self.inner_point(node, x, y);
        self.frame_order(node, FrameOrder::Input(Input::Release { x, y, new_tab }));

        true
    }

    pub(crate) fn wheel_frame(&mut self, x: f32, y: f32, dx: f32, dy: f32) -> bool {
        let Some(node) = self.frame_at(x, y) else {
            return false;
        };

        let (x, y) = self.inner_point(node, x, y);
        self.frame_order(node, FrameOrder::Input(Input::Wheel { x, y, dx, dy }));

        true
    }

    pub(crate) fn focus_frame(&mut self, node: Option<NodeId>) {
        let before = std::mem::replace(&mut self.frames.focused, node);
        if let Some(old) = before.filter(|_| before != node) {
            self.frame_order(old, FrameOrder::Input(Input::Blur));
        }
    }

    pub fn pass_to_frame(&self, input: Input) -> Option<Input> {
        let Some(node) = self.frames.focused else {
            return Some(input);
        };

        self.frame_order(node, FrameOrder::Input(input));

        None
    }

    pub(crate) fn key_to_frame(&self, press: &KeyPress, is_up: bool) -> bool {
        let input = match is_up {
            true => Input::KeyUp(press.clone()),
            false => Input::Key(press.clone()),
        };

        self.pass_to_frame(input).is_none()
    }

    pub(crate) fn frame_named(&self, name: &str) -> Option<NodeId> {
        let mut nodes = self.dom.descendants(ROOT);

        nodes.find(|node| self.dom.element(*node).is_some_and(|element| element.tag() == "iframe" && element.attr("name") == Some(name)))
    }
}

fn frame_key((is_markup, text): (bool, &str)) -> u64 {
    hash_text(text) ^ is_markup as u64
}

fn post(target: i32, text: String, parts: Vec<TypedArray<u8>>, port: String, wanted: String) {
    let data = Parcel { text, parts: parts.iter().map(|part| view(part).to_vec()).collect(), port };
    on_page(|page| {
        let message = match u32::try_from(target) {
            Ok(frame) => FromPage::Frame { page: page.id, frame, order: FrameOrder::Post { data, target: wanted } },
            Err(_) => FromPage::Post { page: page.id, to_top: target < -1, data, target: wanted },
        };
        page.outbox.tell(message);
    });
}

fn navigate_up(address: String) {
    on_page(|page| {
        if let Some(url) = page.join(&address).filter(|url| matches!(url.scheme(), "http" | "https")) {
            page.scripting.actions.push(Action::Navigate { request: Request::get(url), new_tab: false, replace: false, up: true });
        }
    });
}

fn enter_frame(id: u32) -> u32 {
    let seat = on_node(id, |page, node| page.enter_frame(node));
    let is_awake = seat.as_ref().is_some_and(|seat| unsafe { &mut *seat.page }.wake().is_some());

    seat.filter(|_| is_awake).map_or(0, |seat| seat.tag)
}

pub fn define_frames(native: &rquickjs::Object) {
    define(native, "enterFrame", enter_frame);
    define(native, "holder", || on_page(|page| page.holder().map_or(0, |(_, node)| node.raw())));
    define(native, "post", post);
    define(native, "navigateUp", navigate_up);
    define(native, "framing", || {
        on_page(|page| page.framing.as_ref().map_or(Vec::new(), |framing| vec![framing.depth.to_string(), framing.name.clone()]))
    });
}

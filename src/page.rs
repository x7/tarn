use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use html5ever::LocalName;
use style::stylesheets::{DocumentStyleSheet, Origin};
use stylo_dom::ElementState;
use tiny_skia::Pixmap;
use url::Url;

use crate::bridge::Scripting;
use crate::broker::{DecodeJob, Outbox};
use crate::canvas::{Canvas, Color, Rect};
use crate::webapi::Align;
use crate::dom::{Dom, NodeId, ROOT};
use crate::fonts;
use crate::drawing::Surfaces;
use crate::films::Films;
use crate::frames::Frames;
use crate::edit::{Motion, TextEdit, erasure_for, motion_for, word_at};
use crate::images::ImageStore;
use crate::layout::{self, BoxId, Kind, Layout};
use crate::host::may_open;
use crate::messages::{Action, Choice, Framing, KeyPress, Opening, Pointer, Purpose};
use crate::net::{self, Fence, Mode, Policy, Request, Response, Trust};
use crate::realms::{self, Family, by_id};
use crate::paint::{Highlight, Painter, caret_spot};
use crate::scene::{self, Offsets, Part, Scene, TextPoint};
use crate::vectors::Sprites;
use crate::style::{Damage, PendingImport, StyleEngine, Viewport};
use crate::fullscreen::Fullscreen;
use crate::streams::Streams;
use crate::webgl::Glass;
use crate::workers::Workers;

const SELECTION: Color = [80, 140, 220, 110];
const MATCH: Color = [255, 200, 40, 150];
const CURRENT_MATCH: Color = [255, 130, 20, 190];
const PREFETCH: f32 = 600.0;
const MOST_IMPORTS: usize = 64;
const MATCH_LIMIT: usize = 5000;

pub fn url_key(url: &Url) -> u64 {
    let mut plain = url.clone();
    plain.set_fragment(None);
    let mut hasher = DefaultHasher::new();
    plain.as_str().hash(&mut hasher);

    hasher.finish()
}

pub(crate) struct SheetSlot {
    pub(crate) node: NodeId,
    pending: bool,
    address: String,
    pub(crate) sheet: Option<DocumentStyleSheet>,
    pub(crate) stamp: u32,
}

pub(crate) enum Sending {
    Dialog(NodeId, Option<String>),
    Request(String, Box<Request>),
}

pub(crate) struct Focus {
    node: NodeId,
    edit: Option<TextEdit>,
    start: String,
}

pub(crate) struct PressedButton {
    button: u8,
    clicks: u32,
    node: Option<NodeId>,
}

#[derive(Default)]
struct Search {
    query: String,
    matches: Vec<(BoxId, Range<usize>)>,
    current: usize,
}

pub struct Page {
    pub id: u64,
    pub family: Rc<Family>,
    pub url: Url,
    pub dom: Dom,
    pub title: String,
    pub scroll: (f32, f32),
    pub icon: Option<Pixmap>,
    pub pointer: Pointer,
    pub edited: bool,
    pub needs_paint: bool,
    pub hide_caret: bool,
    pub image_limit: usize,
    pub bytes: Rc<Cell<isize>>,
    pub opened: Instant,
    pub visible: bool,
    pub place: usize,
    pub referrer: String,
    policy: Policy,
    content_type: String,
    arrival: (usize, u16),
    loads: Vec<Load>,
    under_way: HashMap<String, (Url, f64)>,
    pub framing: Option<Framing>,
    pub is_isolated: bool,
    pub frames: Frames,
    pub workers: Workers,
    pub service: String,
    pub(crate) streams: Streams,
    pub(crate) fullscreen: Fullscreen,
    pub blobs: HashMap<String, (String, Vec<u8>)>,
    pub(crate) stored: Vec<(String, String)>,
    pub(crate) session: Vec<(String, String)>,
    pub(crate) settled_images: Vec<(String, bool)>,
    pub(crate) base: Url,
    pub(crate) styles: StyleEngine,
    pub(crate) sheets: Vec<SheetSlot>,
    pub(crate) sheets_changed: bool,
    shared_sheets: HashMap<u64, DocumentStyleSheet>,
    adopted: HashMap<NodeId, Vec<DocumentStyleSheet>>,
    changed_slots: Vec<NodeId>,
    sheet_stamps: u32,
    led_by_keys: bool,
    pub(crate) sprites: Sprites,
    pub(crate) vectors_stale: bool,
    fonts_changed: bool,
    pub(crate) surfaces: Surfaces,
    pub(crate) glasses: HashMap<NodeId, Glass>,
    pub(crate) films: Films,
    imports: Vec<Option<PendingImport>>,
    pub(crate) images: ImageStore,
    pub(crate) layout: Option<Layout>,
    pub(crate) offsets: Offsets,
    viewport: Viewport,
    pub(crate) damage: Damage,
    pub(crate) added: Vec<NodeId>,
    pub(crate) restyle: bool,
    pending_requests: usize,
    requests_made: usize,
    pub(crate) hover: Option<NodeId>,
    pub(crate) active: Option<NodeId>,
    pub(crate) focus: Option<Focus>,
    pub(crate) selection: Option<(TextPoint, TextPoint)>,
    press: Option<(f32, f32)>,
    pressed: Option<PressedButton>,
    search: Search,
    pending_scroll: Option<(f32, f32)>,
    fragment: Option<String>,
    visited: HashSet<u64>,
    pub(crate) scripting: Scripting,
    pub(crate) outbox: Outbox,
}

fn join_family(opening: &mut Opening) -> (Rc<Family>, u32) {
    let framing = opening.framing.as_mut();
    let above = framing.as_ref().and_then(|framing| by_id(framing.holder?.0));
    let family = above.map(|seat| unsafe { &*seat.page }.family.clone());
    if let Some((family, tag)) = family.and_then(|family| family.take_tag().map(|tag| (family, tag))) {
        return (family, tag);
    }

    if let Some(framing) = framing {
        framing.holder = None;
    }

    let family = Rc::new(Family::default());
    let tag = family.take_tag().unwrap_or(1);

    (family, tag)
}

impl Drop for Page {
    fn drop(&mut self) {
        realms::leave(self);
    }
}

fn shown_type(response: &Response) -> String {
    let kind = response.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();

    match kind.is_empty() {
        true => "text/html".to_string(),
        false => kind,
    }
}

fn document_markup(response: &Response) -> String {
    let kind = response.content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let text = |body: &[u8]| net::decode_text(body, &response.content_type);
    let is_html = kind.is_empty() || kind.contains("html") || kind.contains("xml") && !kind.contains("svg");
    if is_html {
        return text(&response.body);
    }

    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let name = response.url.path_segments().and_then(|mut parts| parts.next_back()).unwrap_or("");
    let title = escape(&String::from_utf8_lossy(&net::percent_decode(name)));
    if kind.starts_with("image/") {
        let source = escape(response.url.as_str());

        return format!(
            "<!doctype html><title>{title}</title><body style='margin:0;background:#1c1c1e;text-align:center'>\
             <img src=\"{source}\" style='max-width:100%'>"
        );
    }

    let body = escape(&text(&response.body));

    format!("<!doctype html><title>{title}</title><pre style='white-space:pre-wrap;margin:12px'>{body}</pre>")
}

pub fn can_show(content_type: &str) -> bool {
    let kind = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();

    kind.is_empty()
        || kind.starts_with("text/")
        || kind.starts_with("image/")
        || ["json", "xml", "javascript"].iter().any(|name| kind.contains(name))
}

fn best_candidate(srcset: &str, scale: f32) -> Option<String> {
    let mut best: Option<(f32, &str)> = None;
    for candidate in srcset.split(", ").flat_map(|part| part.split(",\n")) {
        let mut words = candidate.trim().trim_end_matches(',').split_ascii_whitespace();
        let Some(url) = words.next() else {
            continue;
        };

        let density = match words.next() {
            Some(word) => word.strip_suffix('x').and_then(|value| value.parse::<f32>().ok()),
            None => Some(1.0),
        };
        let Some(density) = density else {
            continue;
        };

        let better = best.is_none_or(|(known, _)| match known < scale {
            true => density > known,
            false => density >= scale && density < known,
        });
        if better {
            best = Some((density, url));
        }
    }

    best.map(|(_, url)| url.to_string())
}

fn declared_base(dom: &Dom, url: &Url) -> Url {
    let declared = dom.find(ROOT, "base").and_then(|node| dom.element(node)?.attr("href"));

    declared.and_then(|href| url.join(href).ok()).unwrap_or_else(|| url.clone())
}

pub struct Load {
    pub url: String,
    pub kind: &'static str,
    pub from: f64,
    pub to: f64,
    pub size: usize,
    pub status: u16,
}

const MOST_LOADS: usize = 250;

fn kind_of(purpose: &Purpose) -> &'static str {
    match purpose {
        Purpose::Sheet(_) => "link",
        Purpose::Import(_) | Purpose::Font(_) => "css",
        Purpose::Script(_) | Purpose::Module(_) => "script",
        Purpose::Image(_) => "img",
        Purpose::Sprites(_) => "use",
        Purpose::Icon | Purpose::Film | Purpose::Request(_) | Purpose::Errand(_) => "",
    }
}

fn holds_load(purpose: &Purpose) -> bool {
    !matches!(purpose, Purpose::Icon | Purpose::Request(_))
}

fn is_active(attr: &str) -> bool {
    attr.starts_with("on") || matches!(attr, "popovertarget" | "commandfor")
}

fn has_handlers(dom: &Dom) -> bool {
    let mut elements = dom.descendants(ROOT).filter_map(|node| dom.element(node));

    elements.any(|element| element.attrs.iter().any(|attr| is_active(&attr.name)))
}

impl Page {
    pub fn new(id: u64, mut opening: Opening, outbox: Outbox) -> Box<Page> {
        let (family, tag) = join_family(&mut opening);
        let Opening { response, viewport, scroll, .. } = opening;
        let dom = Dom::parse_as(&document_markup(&response), tag);
        let is_isolated = opening.framing.is_none() && response.fence() != Fence::None;
        let refresh = response.header("refresh").map(str::to_string);
        let policy = Policy::named(response.header("referrer-policy").unwrap_or(""));
        let content_type = shown_type(&response);
        let url = response.url;
        let home = opening.framing.as_ref().map_or(&url, |framing| &framing.base);
        let base = declared_base(&dom, home);
        let styles = StyleEngine::new(&base, dom.quirks, viewport);
        let fragment = url.fragment().map(|name| String::from_utf8_lossy(&net::percent_decode(name)).into_owned());
        let mut page = Box::new(Page {
            id,
            family,
            title: dom.title().unwrap_or_default(),
            url,
            base,
            dom,
            styles,
            scroll: (0.0, 0.0),
            icon: None,
            pointer: Pointer::Arrow,
            edited: false,
            needs_paint: true,
            hide_caret: false,
            image_limit: opening.image_limit,
            bytes: Rc::default(),
            opened: Instant::now(),
            visible: true,
            place: opening.place,
            referrer: opening.referrer,
            policy,
            content_type,
            arrival: (response.body.len(), response.status),
            loads: Vec::new(),
            under_way: HashMap::new(),
            framing: opening.framing,
            is_isolated,
            frames: Frames::default(),
            workers: Workers::default(),
            service: opening.service,
            streams: Streams::default(),
            fullscreen: Fullscreen::default(),
            blobs: HashMap::new(),
            stored: opening.stored,
            session: opening.session,
            settled_images: Vec::new(),
            sheets: Vec::new(),
            sheets_changed: true,
            shared_sheets: HashMap::new(),
            adopted: HashMap::new(),
            changed_slots: Vec::new(),
            sheet_stamps: 0,
            led_by_keys: false,
            sprites: Sprites::default(),
            vectors_stale: false,
            fonts_changed: false,
            surfaces: Surfaces::default(),
            glasses: HashMap::new(),
            films: Films::default(),
            imports: Vec::new(),
            images: ImageStore::default(),
            layout: None,
            offsets: Offsets::new(),
            viewport,
            damage: Damage::Relayout,
            added: Vec::new(),
            restyle: true,
            pending_requests: 0,
            requests_made: 0,
            hover: None,
            active: None,
            focus: None,
            selection: None,
            press: None,
            pressed: None,
            search: Search::default(),
            pending_scroll: Some(scroll).filter(|scroll| *scroll != (0.0, 0.0)),
            fragment,
            visited: opening.visited.into_iter().collect(),
            scripting: Scripting::default(),
            outbox,
        });
        page.read_policy();
        realms::sit(&mut page);
        page.adopt_subtree(ROOT);
        page.scripting.wanted = has_handlers(&page.dom);
        page.start_scripts(ROOT);
        page.plan_refresh(refresh);

        page.request_icon();
        page.advance_scripts();

        page
    }

    pub fn holder(&self) -> Option<(u64, NodeId)> {
        let (page, node) = self.framing.as_ref()?.holder?;

        Some((page, NodeId::from_raw(node)?))
    }

    pub(crate) fn home(&self) -> &Url {
        match &self.framing {
            Some(framing) if self.url.scheme() == "about" => &framing.base,
            _ => &self.url,
        }
    }

    pub(crate) fn read_base(&mut self) {
        let home = self.framing.as_ref().map_or(&self.url, |framing| &framing.base);
        self.base = declared_base(&self.dom, home);
    }

    fn read_policy(&mut self) {
        let is_policy = |node: &NodeId| self.dom.element(*node).is_some_and(|meta| meta.tag() == "meta" && meta.attr("name").is_some_and(|name| name.eq_ignore_ascii_case("referrer")));
        let told = self.dom.descendants(ROOT).filter(is_policy).last().and_then(|node| self.dom.element(node)?.attr("content")).map_or(Policy::Unset, Policy::named);
        self.policy = told.or(self.policy);
    }

    pub(crate) fn policy_of(&self, node: NodeId) -> Policy {
        let element = self.dom.element(node);
        let is_silent = element.and_then(|element| element.attr("rel")).is_some_and(|rel| rel.split_whitespace().any(|word| word.eq_ignore_ascii_case("noreferrer")));
        if is_silent {
            return Policy::Nothing;
        }

        element.and_then(|element| element.attr("referrerpolicy")).map_or(Policy::Unset, Policy::named).or(self.policy)
    }

    pub fn take_loads(&mut self) -> Vec<Load> {
        std::mem::take(&mut self.loads)
    }

    pub fn arrival(&self) -> (usize, u16) {
        self.arrival
    }

    fn note_load(&mut self, purpose: &Purpose, result: &Result<Response, String>) {
        let Some((url, from)) = self.under_way.remove(&format!("{purpose:?}")).filter(|_| self.loads.len() < MOST_LOADS) else {
            return;
        };

        let (size, status) = result.as_ref().map_or((0, 0), |response| (response.body.len(), response.status));
        let to = self.opened.elapsed().as_secs_f64() * 1000.0;
        self.loads.push(Load { url: url.to_string(), kind: kind_of(purpose), from, to, size, status });
    }

    pub(crate) fn apply_sources(&mut self, scope: NodeId) {
        let images: Vec<_> = self.dom.whole(scope).into_iter().filter(|node| self.dom.node(*node).tag() == "img").collect();
        for image in images {
            let picture = self.dom.node(image).parent.filter(|parent| self.dom.node(*parent).tag() == "picture");
            let is_usable = |source: &&crate::dom::Element| {
                let kind = source.attr("type").unwrap_or("");
                let media = source.attr("media").unwrap_or("");

                source.tag() == "source"
                    && !matches!(kind, "image/avif" | "image/jxl" | "image/heic")
                    && (media.is_empty() || self.styles.media_matches(media))
            };
            let source = picture.and_then(|picture| {
                self.dom.children(picture).filter_map(|child| self.dom.element(child)).find(is_usable)
            });
            let Some(chosen) = source.or_else(|| self.dom.element(image)) else {
                continue;
            };

            let address = chosen.attr("srcset").and_then(|list| best_candidate(list, self.viewport.scale));
            let changes = [
                ("src", address),
                ("width", source.and_then(|source| source.attr("width").map(str::to_string))),
                ("height", source.and_then(|source| source.attr("height").map(str::to_string))),
            ];
            for (name, value) in changes {
                if let Some(value) = value {
                    self.dom.set_attr(image, LocalName::from(name), &value);
                }
            }
        }
    }

    pub fn adopt_subtree(&mut self, scope: NodeId) {
        self.apply_sources(scope);
        self.styles.prepare_subtree(&mut self.dom, scope);
        for node in self.dom.whole(scope) {
            match self.dom.node(node).tag() {
                "a" | "area" => self.mark_visited(node),
                "style" | "link" => self.adopt_sheet(node),
                _ => {}
            }
        }
    }

    fn mark_visited(&mut self, node: NodeId) {
        let target = self.dom.element(node).and_then(|element| self.base.join(element.attr("href")?).ok());
        let seen = target.is_some_and(|url| self.visited.contains(&url_key(&url)));
        if let Some(element) = self.dom.element_mut(node).filter(|_| seen) {
            element.state.remove(ElementState::UNVISITED);
            element.state.insert(ElementState::VISITED);
        }
    }

    pub(crate) fn adopt_sheet(&mut self, node: NodeId) {
        let Some(element) = self.dom.element(node) else {
            return;
        };

        let known = self.sheets.iter().position(|slot| slot.node == node);
        let media = element.attr("media").unwrap_or("").to_string();
        if element.tag() == "style" {
            let css = self.dom.text_content(node);
            let sheet = match self.dom.scope_of(node) {
                Some(_) => self.shared_sheet(&css, &media),
                None => self.styles.parse_sheet(&css, &self.base, Origin::Author, &media),
            };
            self.keep_sheet(known, SheetSlot { node, pending: false, address: String::new(), sheet: Some(sheet), stamp: 0 });
            self.sheets_changed = true;
            self.fetch_imports();
            return;
        }

        let rel = element.attr("rel").unwrap_or("").to_ascii_lowercase();
        let is_sheet = rel.split_ascii_whitespace().any(|word| word == "stylesheet") && !rel.contains("alternate");
        let target = element.attr("href").and_then(|href| self.base.join(href).ok());
        let is_used = is_sheet && media != "print" && !element.has_attr("disabled");
        let Some(url) = target.filter(|_| is_used) else {
            if let Some(index) = known {
                self.sheets_changed |= self.sheets[index].sheet.take().is_some();
            }

            return;
        };

        let is_same = |slot: &SheetSlot| slot.address == url.as_str() && (slot.pending || slot.sheet.is_some());
        if known.is_some_and(|index| is_same(&self.sheets[index])) {
            return;
        }

        let slot = SheetSlot { node, pending: true, address: url.to_string(), sheet: None, stamp: 0 };
        let index = self.keep_sheet(None, slot);
        self.fetch(Purpose::Sheet(index), url);
    }

    fn keep_sheet(&mut self, index: Option<usize>, mut slot: SheetSlot) -> usize {
        self.sheet_stamps += 1;
        slot.stamp = self.sheet_stamps;
        if let Some(index) = index {
            self.sheets[index] = slot;
            return index;
        }

        for old in self.sheets.iter_mut().filter(|old| old.node == slot.node) {
            old.sheet = None;
            old.address.clear();
        }

        self.sheets.push(slot);

        self.sheets.len() - 1
    }

    fn shared_sheet(&mut self, css: &str, media: &str) -> DocumentStyleSheet {
        let mut hasher = DefaultHasher::new();
        (css, media).hash(&mut hasher);
        let key = hasher.finish();
        if let Some(sheet) = self.shared_sheets.get(&key) {
            return sheet.clone();
        }

        let sheet = self.styles.parse_sheet(css, &self.base, Origin::Author, media);
        self.shared_sheets.insert(key, sheet.clone());

        sheet
    }

    pub fn adopt_texts(&mut self, root: NodeId, texts: &[String]) {
        let sheets: Vec<_> = texts.iter().map(|css| self.shared_sheet(css, "")).collect();
        self.adopted.insert(root, sheets);
        self.sheets_changed = true;
        self.moved();
        self.fetch_imports();
    }

    fn sheets_by_root(&mut self) -> HashMap<NodeId, Vec<DocumentStyleSheet>> {
        let mut sheets: Vec<_> = self.sheets.iter().filter(|slot| slot.sheet.is_some()).collect();
        let is_owner = |node: &NodeId| matches!(self.dom.node(*node).tag(), "style" | "link");
        let owners = self.dom.whole(ROOT).into_iter().filter(is_owner);
        let order: HashMap<NodeId, usize> = owners.enumerate().map(|(at, node)| (node, at)).collect();
        sheets.sort_by_key(|slot| order.get(&slot.node).copied().unwrap_or(usize::MAX));

        let mut roots: HashMap<NodeId, Vec<DocumentStyleSheet>> = HashMap::new();
        for slot in sheets {
            let root = self.dom.scope_of(slot.node).unwrap_or(ROOT);
            roots.entry(root).or_default().extend(slot.sheet.clone());
        }

        self.adopted.retain(|root, _| self.dom.contains(*root));
        for (root, extra) in &self.adopted {
            roots.entry(*root).or_default().extend(extra.iter().cloned());
        }

        roots
    }

    pub fn settle_slots(&mut self) {
        if !self.dom.slots_stale {
            return;
        }

        for (host, slots) in self.dom.assign_slots() {
            self.styles.note_subtree(&self.dom, host);
            self.changed_slots.extend(slots);
            self.changed_slots.sort_unstable_by_key(|slot| slot.raw());
            self.changed_slots.dedup();
            self.restyle = true;
            self.damage = Damage::Relayout;
        }
    }

    pub fn report_slots(&mut self) {
        for slot in std::mem::take(&mut self.changed_slots) {
            if self.dom.contains(slot) {
                self.tell(slot, "slotchange");
            }
        }
    }

    fn request_icon(&mut self) {
        let link = self.dom.descendants(ROOT).filter_map(|node| self.dom.element(node)).find(|element| {
            let rel = element.attr("rel").unwrap_or("");

            element.tag() == "link" && rel.split_ascii_whitespace().any(|word| word.eq_ignore_ascii_case("icon"))
        });
        let href = link.and_then(|link| link.attr("href")).unwrap_or("/favicon.ico").to_string();
        if let Ok(url) = self.base.join(&href) {
            self.fetch(Purpose::Icon, url);
        }
    }

    pub fn fetch(&mut self, purpose: Purpose, url: Url) {
        self.fetch_as(purpose, Request::embed(url));
    }

    fn fetch_as(&mut self, purpose: Purpose, request: Request) {
        self.pending_requests += holds_load(&purpose) as usize;
        self.requests_made += 1;
        self.send_request(purpose, request);
    }

    pub(crate) fn local_response(&self, url: &Url) -> Option<Result<Response, String>> {
        match url.scheme() {
            "data" => Some(net::data_url(url).map_err(|error| error.to_string())),
            "blob" => {
                let blob = self.blobs.get(url.as_str()).map(|(kind, bytes)| Response::page(url.clone(), kind, bytes.clone()));

                Some(blob.ok_or_else(|| "this address is gone".to_string()))
            }
            _ => None,
        }
    }

    pub(crate) fn send_request(&mut self, purpose: Purpose, request: Request) {
        let request = Request { policy: request.policy.or(self.policy), ..request };
        if !kind_of(&purpose).is_empty() {
            self.under_way.insert(format!("{purpose:?}"), (request.url.clone(), self.opened.elapsed().as_secs_f64() * 1000.0));
        }

        match self.local_response(&request.url) {
            Some(result) => self.outbox.arrive(self.id, purpose, result),
            None => self.outbox.fetch(self.id, purpose, request),
        }
    }

    pub(crate) fn join(&self, address: &str) -> Option<Url> {
        self.base.join(address.trim()).ok()
    }

    pub(crate) fn focused(&self) -> Option<NodeId> {
        self.focus.as_ref().map(|focus| focus.node)
    }

    pub(crate) fn refocus(&mut self, node: NodeId) {
        if self.focused() == Some(node) {
            self.focus = None;
            self.set_focus(Some(node));
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn memory(&self) -> usize {
        let reserved = self.reserved_bytes();

        (self.bytes.get().max(0) as usize).saturating_sub(reserved) + self.heap_bytes()
    }

    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.scripting.actions)
    }

    pub fn progress(&self) -> f32 {
        1.0 - self.pending_requests as f32 / (self.requests_made.max(1) + 1) as f32
    }

    pub fn hovered_image(&self) -> Option<Url> {
        let element = self.dom.element(self.hover?).filter(|element| element.tag() == "img")?;

        self.join(element.attr("src")?)
    }

    pub fn is_loading(&self) -> bool {
        let is_unseen = self.is_framed() && !self.visible;

        self.pending_requests > 0 || self.layout.is_none() && !is_unseen
    }

    fn adopt_bytes(&self, count: usize) {
        self.bytes.set(self.bytes.get() + count as isize);
    }

    pub fn fetched(&mut self, purpose: Purpose, result: Result<Response, String>) {
        if let Purpose::Errand(caller) = purpose {
            self.answer_worker(caller, result.ok());
            return;
        }

        self.note_load(&purpose, &result);
        self.pending_requests -= holds_load(&purpose) as usize;
        if let Purpose::Request(id) = purpose {
            self.script_response(id, result.ok());
            return;
        }

        let response = result.ok().filter(|response| response.status < 400);
        self.adopt_bytes(response.as_ref().map_or(0, |response| response.body.capacity()));

        match purpose {
            Purpose::Sheet(index) => {
                self.sheets[index].pending = false;
                self.sheets[index].sheet = response.map(|response| {
                    let css = net::decode_text(&response.body, &response.content_type);
                    let media = self.dom.element(self.sheets[index].node).and_then(|link| link.attr("media"));

                    self.styles.parse_sheet(&css, &response.url, Origin::Author, media.unwrap_or(""))
                });
                self.sheets_changed = true;
                self.fetch_imports();
                let kind = match self.sheets[index].sheet.is_some() { true => "load", false => "error" };
                self.tell(self.sheets[index].node, kind);
            }
            Purpose::Image(key) => {
                match response {
                    Some(response) => {
                        if self.may_read(&response) || self.images.shared(&key).is_some() {
                            self.images.set_open(&key);
                        }

                        self.images.supply(&key, response.body);
                    }
                    None => self.images.fail(&key),
                }

                self.image_arrived(&key);
                self.settled_images.push((key.clone(), !layout::ImageSizes::has_failed(&self.images, &key)));
            }
            Purpose::Icon => {
                self.icon = response.and_then(|response| crate::images::decode(&response.body, 32, 32));
                self.needs_paint = true;
            }
            Purpose::Script(index) => {
                let source = response.map(|response| net::decode_text(&response.body, &response.content_type));
                self.script_source(index, source);
            }
            Purpose::Module(name) => {
                let source = response.map(|response| net::decode_text(&response.body, &response.content_type));
                self.module_arrived(&name, source);
            }
            Purpose::Sprites(address) => {
                let markup = response.map(|response| net::decode_text(&response.body, &response.content_type));
                self.sprites_arrived(address, &markup.unwrap_or_default());
            }
            Purpose::Import(index) => {
                let import = self.imports[index].take();
                if let Some((import, response)) = import.zip(response) {
                    let css = net::decode_text(&response.body, &response.content_type);
                    self.styles.fill_import(&import, &css, &response.url);
                    self.sheets_changed = true;
                }

                self.fetch_imports();
            }
            Purpose::Font(index) => self.font_arrived(index, response.as_ref().map(|response| &response.body[..])),
            Purpose::Film | Purpose::Request(_) | Purpose::Errand(_) => {}
        }

        self.report_images();
        self.advance_scripts();
    }

    fn may_read(&self, response: &Response) -> bool {
        let allowed = response.header("access-control-allow-origin");

        matches!(response.url.scheme(), "data" | "blob")
            || response.url.origin() == self.url.origin()
            || allowed.is_some_and(|value| value == "*" || value == self.url.origin().ascii_serialization())
    }

    pub(crate) fn report_images(&mut self) {
        for (key, has_loaded) in std::mem::take(&mut self.settled_images) {
            self.image_settled(&key, has_loaded);
        }
    }

    fn image_arrived(&mut self, key: &str) {
        self.needs_paint = true;
        let Some(layout) = &self.layout else {
            return;
        };

        let depends = |entry: &layout::LayoutBox| match &entry.kind {
            Kind::Image(url) => &**url == key && !layout::has_fixed_size(&entry.style),
            _ => false,
        };
        if layout.boxes.iter().any(depends) {
            self.damage = Damage::Relayout;
        }
    }

    pub fn decoded(&mut self, key: &str, width: u32, height: u32, image: Option<Pixmap>) {
        self.adopt_bytes(image.as_ref().map_or(0, |image| image.data().len()));
        self.images.decoded(key, width, height, image);
        self.needs_paint = true;
    }

    pub fn set_viewport(&mut self, viewport: Viewport) {
        if self.viewport == viewport {
            return;
        }

        let ratio = self.scroll.1 / self.layout.as_ref().map_or(1.0, |layout| layout.height);
        self.viewport = viewport;
        self.styles.set_viewport(&self.dom, viewport);
        self.sheets_changed |= !self.dom.hosts.is_empty();
        self.damage = Damage::Relayout;
        self.restyle = true;
        self.update();
        if let Some(layout) = &self.layout {
            self.scroll.1 = ratio * layout.height;
        }

        self.clamp_scroll();
        self.resized();
    }

    pub fn is_ready(&self) -> bool {
        self.sheets.iter().all(|slot| !slot.pending) && self.imports.iter().all(Option::is_none)
    }

    pub fn update(&mut self) {
        if self.layout.is_none() && !self.is_ready() {
            return;
        }

        if self.sheets_changed {
            self.sheets_changed = false;
            let mut roots = self.sheets_by_root();
            self.styles.set_author_sheets(roots.remove(&ROOT).unwrap_or_default());
            self.styles.set_shadow_sheets(&mut self.dom, roots);
            self.restyle = true;
            self.fonts_changed = true;
        }

        self.settle_slots();

        if self.restyle {
            self.restyle = false;
            #[cfg(feature = "profile")]
            let start = std::time::Instant::now();
            let (damage, has_new_vectors) = self.styles.restyle(&self.dom);
            #[cfg(feature = "profile")]
            eprintln!("U restyle {:.1} {}", start.elapsed().as_secs_f64() * 1000.0, damage as u8);
            self.damage = self.damage.max(damage);
            self.vectors_stale |= has_new_vectors;
            let added = std::mem::take(&mut self.added);
            if added.into_iter().any(|node| self.dom.contains(node) && self.is_connected(node) && self.is_shown(node)) {
                self.damage = Damage::Relayout;
            }
        }

        if std::mem::take(&mut self.fonts_changed) {
            let rules = self.styles.font_rules();
            let is_new = fonts::with(|fonts| fonts.adopt_rules(rules));
            self.damage = match is_new { true => Damage::Relayout, false => self.damage };
        }

        if let (Damage::Repaint, Some(layout)) = (self.damage, &mut self.layout) {
            layout.restyle(&self.dom, &self.styles, &self.images);
        }

        if self.damage == Damage::Relayout {
            #[cfg(feature = "profile")]
            let start = std::time::Instant::now();
            self.relayout();
            #[cfg(feature = "profile")]
            eprintln!("U layout {:.1} {}", start.elapsed().as_secs_f64() * 1000.0, self.layout.as_ref().map_or(0, |layout| layout.boxes.len()));
        }

        if std::mem::take(&mut self.vectors_stale) {
            self.supply_vectors();
            self.needs_paint = true;
        }

        self.needs_paint |= self.damage != Damage::None;
        self.damage = Damage::None;
        self.fetch_fonts();
    }

    pub(crate) fn fetch_fonts(&mut self) {
        for (index, url) in fonts::with(|fonts| fonts.take_wanted()) {
            self.fetch(Purpose::Font(index), url);
        }
    }

    fn font_arrived(&mut self, index: usize, bytes: Option<&[u8]>) {
        self.damage = Damage::Relayout;
        if let Some(url) = fonts::with(|fonts| fonts.supply(index, bytes)) {
            self.fetch(Purpose::Font(index), url);
        }
    }

    pub(crate) fn fetch_imports(&mut self) {
        for import in self.styles.take_imports() {
            let Some(url) = import.url.clone().filter(|_| self.imports.len() < MOST_IMPORTS) else {
                continue;
            };

            self.imports.push(Some(import));
            self.fetch(Purpose::Import(self.imports.len() - 1), url);
        }
    }

    fn relayout(&mut self) {
        self.supply_frames();
        self.vectors_stale = false;
        self.supply_vectors();
        self.layout = None;
        self.layout = layout::run(&self.dom, &self.styles, &self.images, self.viewport);
        self.selection = None;
        self.run_search();
        if let Some(scroll) = self.pending_scroll.take() {
            self.scroll = scroll;
            self.fragment = None;
        }

        if let Some(name) = self.fragment.take() {
            self.scroll_to_fragment(&name);
        }

        self.clamp_scroll();
        self.reveal_caret();
        self.want_images();
        self.moved();
        self.needs_paint = true;
    }

    fn supply_frames(&mut self) {
        let canvases: Vec<_> = self.dom.whole(ROOT).into_iter().filter(|node| self.dom.node(*node).tag() == "canvas").collect();
        for node in canvases {
            self.images.set_frame_size(&format!("canvas:{}", node.raw()), self.canvas_size(node));
        }

        self.size_films();
    }

    pub fn page_size(&self) -> (f32, f32) {
        self.layout.as_ref().map_or((0.0, 0.0), |layout| (layout.width, layout.height))
    }

    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    fn clamp_scroll(&mut self) {
        let (width, height) = self.page_size();
        self.scroll.0 = self.scroll.0.min(width - self.viewport.width).max(0.0);
        self.scroll.1 = self.scroll.1.min(height - self.viewport.height).max(0.0);
    }

    pub fn scroll_to(&mut self, x: f32, y: f32) {
        let before = self.scroll;
        self.scroll = (x, y);
        self.clamp_scroll();
        if self.scroll != before {
            self.needs_paint = true;
            self.scripting.page_scrolled = true;
            self.moved();
            self.want_images();
        }
    }

    pub(crate) fn scene(&self, margin: f32) -> Option<Scene<'_>> {
        let area = Rect::new(0.0, 0.0, self.viewport.width, self.viewport.height);
        let area = area.inset(-margin, 0.0, -margin, 0.0);

        Some(Scene::collect(self.layout.as_ref()?, &self.offsets, self.scroll, area))
    }

    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        if self.wheel_frame(x, y, dx, dy) {
            return;
        }

        let start = self.scene(0.0).and_then(|scene| scene.hit(x, y)?.node);
        if !self.wheel_from(start, dx, dy) {
            self.overscrolled(dx, dy);
        }
    }

    pub(crate) fn wheel_from(&mut self, start: Option<NodeId>, dx: f32, dy: f32) -> bool {
        let Some((node, limit)) = start.and_then(|start| self.scroller_from(start, dx, dy)) else {
            let before = self.scroll;
            self.scroll_to(self.scroll.0 + dx, self.scroll.1 + dy);

            return self.scroll != before;
        };

        let offset = self.offsets.entry(node).or_default();
        offset.0 = (offset.0 + dx).clamp(0.0, limit.0);
        offset.1 = (offset.1 + dy).clamp(0.0, limit.1);
        self.box_scrolled(node);

        true
    }

    fn scroller_from(&self, start: NodeId, dx: f32, dy: f32) -> Option<(NodeId, (f32, f32))> {
        let layout = self.layout.as_ref()?;
        let mut current = layout.box_for(start);
        while let Some(id) = current {
            let entry = layout.get(id);
            current = entry.parent;
            let Some(node) = entry.node.filter(|_| layout.scrolls(id) && !entry.generated) else {
                continue;
            };

            let port = entry.padding_rect();
            let limit = (entry.scrollable.0 - port.right(), entry.scrollable.1 - port.bottom());
            let offset = self.offsets.get(&node).copied().unwrap_or((0.0, 0.0));
            let moves = |delta: f32, at: f32, limit: f32| {
                limit > 1.0 && ((delta > 0.0 && at < limit - 0.5) || (delta < 0.0 && at > 0.5))
            };
            if moves(dy, offset.1, limit.1) || moves(dx, offset.0, limit.0) {
                return Some((node, (limit.0.max(0.0), limit.1.max(0.0))));
            }
        }

        None
    }

    pub fn scroll_to_node(&mut self, node: NodeId) -> bool {
        let has_box = |node: &NodeId| self.layout.as_ref().is_some_and(|layout| layout.box_for(*node).is_some());
        let shown = std::iter::once(node).chain(self.dom.descendants(node)).find(has_box);
        if let Some(node) = shown {
            self.bring_into_view(node, Align::Start, Align::Nearest);
        }

        shown.is_some()
    }

    pub(crate) fn scroll_to_fragment(&mut self, name: &str) {
        let named = |node: &NodeId| self.dom.element(*node).is_some_and(|element| element.attr("name") == Some(name));
        let target = self.dom.by_id(name).or_else(|| self.dom.descendants(ROOT).find(named));
        let found = target.is_some_and(|node| self.scroll_to_node(node));
        if !found && (name.is_empty() || name == "top") {
            self.scroll_to(0.0, 0.0);
        }
    }

    fn want_images(&mut self) {
        let Some(scene) = self.scene(PREFETCH) else {
            return;
        };

        let seen: Vec<(Option<NodeId>, Rc<str>)> = scene.items.iter().filter(|item| item.part == Part::Frame).filter_map(|item| {
            let shown = self.layout.as_ref()?.get(item.id);

            match &shown.kind {
                Kind::Image(url) => Some((shown.node, url.clone())),
                _ => None,
            }
        }).collect();
        for (node, url) in seen {
            if let Some(node) = node {
                self.share_image(node, &url);
            }

            self.images.note(&url);
        }

        self.send_image_jobs();
    }

    pub(crate) fn share_image(&mut self, node: NodeId, source: &str) {
        let Some(rule) = self.dom.element(node).and_then(|element| element.attr("crossorigin")) else {
            return;
        };

        let with_cookies = rule.eq_ignore_ascii_case("use-credentials");
        self.images.share(source, with_cookies);
    }

    fn fetch_image(&mut self, key: String, url: Url) {
        let Some(with_cookies) = self.images.shared(&key).filter(|_| matches!(url.scheme(), "http" | "https")) else {
            self.fetch(Purpose::Image(key), url);
            return;
        };

        let trust = match with_cookies { true => Trust::Everyone, false => Trust::Itself };
        self.fetch_as(Purpose::Image(key), Request { mode: Mode::Script, trust, told_mode: "cors".to_string(), ..Request::get(url) });
    }

    pub(crate) fn send_image_jobs(&mut self) {
        if self.memory() > self.image_limit && !self.images.evict(1) {
            return;
        }

        for key in self.images.take_missing() {
            let Ok(url) = self.base.join(&key) else {
                self.images.fail(&key);
                continue;
            };

            self.images.request(&key);
            self.fetch_image(key, url);
        }

        for wanted in self.images.take_wanted() {
            self.outbox.decode(DecodeJob {
                page: self.id,
                url: wanted.url,
                bytes: wanted.bytes,
                width: wanted.width,
                height: wanted.height,
            });
        }
    }

    pub fn paint(&mut self, canvas: &mut Canvas, area: Rect) {
        self.needs_paint = false;
        self.look_through_all();
        self.show_surfaces();
        self.show_films();
        self.paint_scene(canvas, area);
        self.images.put_frames_away();
        self.send_image_jobs();
    }

    fn paint_scene(&mut self, canvas: &mut Canvas, area: Rect) {
        self.images.tick();
        let (Some(scene), Some(layout)) = (self.scene(0.0), &self.layout) else {
            canvas.fill(&area, [255; 4]);
            return;
        };

        let highlights = self.highlights(layout);
        let painter = Painter {
            dom: &self.dom,
            layout,
            images: &self.images,
            scale: self.viewport.scale,
            origin: (area.x, area.y),
            highlights: &highlights,
            caret: self.caret().filter(|_| !self.hide_caret),
            films: &self.films,
            frames: &self.frames,
            is_clear: self.is_framed(),
            hover: self.hover,
        };
        painter.paint(canvas, &scene, &area);
    }

    fn highlights(&self, layout: &Layout) -> Vec<Highlight> {
        let mut highlights = Vec::new();
        if !self.search.matches.is_empty() {
            let current = self.search.matches[self.search.current].clone();
            highlights.push(Highlight { spans: self.search.matches.clone(), color: MATCH });
            highlights.push(Highlight { spans: vec![current], color: CURRENT_MATCH });
        }

        if let Some((start, end)) = self.selection {
            highlights.push(Highlight { spans: scene::spans_between(layout, start, end), color: SELECTION });
        }

        let edit = self.focus.as_ref().and_then(|focus| Some((focus.node, focus.edit.as_ref()?)));
        if let Some((node, edit)) = edit.filter(|(_, edit)| !edit.selected().is_empty()) {
            let spans = self.field_box(node).map(|id| (id, self.shown_range(node, edit.selected())));
            highlights.push(Highlight { spans: spans.into_iter().collect(), color: SELECTION });
        }

        highlights
    }

    fn field_box(&self, node: NodeId) -> Option<BoxId> {
        self.layout.as_ref()?.field_box(node)
    }

    fn is_password(&self, node: NodeId) -> bool {
        self.dom.element(node).is_some_and(|element| element.input_type() == "password")
    }

    fn shown_offset(&self, node: NodeId, offset: usize) -> usize {
        let value = self.dom.element(node).map_or("", |element| element.field_value());
        match self.is_password(node) {
            true => value[..offset.min(value.len())].chars().count() * '\u{2022}'.len_utf8(),
            false => offset,
        }
    }

    fn shown_range(&self, node: NodeId, range: Range<usize>) -> Range<usize> {
        self.shown_offset(node, range.start)..self.shown_offset(node, range.end)
    }

    fn caret(&self) -> Option<(NodeId, usize)> {
        let focus = self.focus.as_ref()?;
        let edit = focus.edit.as_ref()?;

        Some((focus.node, self.shown_offset(focus.node, edit.caret)))
    }

    fn reveal_caret(&mut self) {
        let Some((node, offset)) = self.caret() else {
            return;
        };

        let (Some(id), Some(layout)) = (self.field_box(node), &self.layout) else {
            return;
        };

        let entry = layout.get(id);
        let content = entry.content_rect();
        let Some(inline) = &entry.inline else {
            return;
        };

        let (x, (top, height)) = caret_spot(inline, offset);
        let offset = self.offsets.entry(node).or_default();
        offset.0 = offset.0.min(x - content.x).max(x - content.right() + 2.0).max(0.0);
        offset.1 = offset.1.min(top - content.y).max(top + height - content.bottom()).max(0.0);
        self.needs_paint = true;
    }

    pub(crate) fn set_state(&mut self, node: NodeId, flag: ElementState, on: bool) {
        let changes = self.dom.element(node).is_some_and(|element| element.state.contains(flag) != on);
        if !changes {
            return;
        }

        self.styles.snapshot(&self.dom, node, None);
        if let Some(element) = self.dom.element_mut(node) {
            element.state.set(flag, on);
        }

        self.restyle = true;
        self.needs_paint = true;
    }

    pub(crate) fn settle_sections(&mut self, scope: NodeId) {
        for node in self.dom.section_changes(scope) {
            self.styles.snapshot(&self.dom, node, None);
            self.dom.flip_shut(node);
            self.restyle = true;
        }
    }

    fn set_chain(&mut self, old: Option<NodeId>, new: Option<NodeId>, flag: ElementState) {
        let chain = |node: Option<NodeId>| -> Vec<NodeId> {
            node.map(|node| self.dom.flat_ancestors(node).collect()).unwrap_or_default()
        };
        let before = chain(old);
        let after = chain(new);
        for node in before.iter().filter(|node| !after.contains(node)) {
            self.set_state(*node, flag, false);
        }

        for node in after.iter().filter(|node| !before.contains(node)) {
            self.set_state(*node, flag, true);
        }
    }

    pub fn hover(&mut self, x: f32, y: f32) {
        self.hover_frame(x, y);
        let hit = self.scene(0.0).and_then(|scene| scene.hit(x, y));
        let node = hit.as_ref().and_then(|hit| hit.node);
        if self.active.is_some() && self.press.is_some() && !self.drag_film(x) {
            self.drag(x, y);
        }

        let element = node.and_then(|node| self.dom.closest(node, |_| true));
        let before = self.hover.and_then(|node| self.dom.closest(node, |_| true));
        if node != self.hover {
            self.needs_paint |= !self.films.list.is_empty();
            self.set_chain(self.hover, node, ElementState::HOVER);
            self.hover = node;
            self.update();
        }

        self.send_hover(before, element, x, y);
        self.update();
        let node = node.filter(|node| self.dom.contains(*node));
        let over_text = hit.is_some_and(|hit| hit.text);
        self.pointer = node.map_or(Pointer::Arrow, |node| self.pointer_for(node, over_text));
    }

    fn pointer_for(&self, node: NodeId, over_text: bool) -> Pointer {
        use style::values::specified::ui::CursorKind;

        let element = std::iter::once(node).chain(self.dom.ancestors(node)).find_map(|node| self.dom.element(node));
        let Some(style) = element.and_then(crate::style::computed) else {
            return Pointer::Arrow;
        };

        match style.get_inherited_ui().cursor.keyword {
            CursorKind::Pointer => Pointer::Hand,
            CursorKind::Text => Pointer::Text,
            CursorKind::Auto if over_text => Pointer::Text,
            _ => Pointer::Arrow,
        }
    }

    pub fn leave(&mut self) {
        self.leave_frame();
        let before = self.hover.and_then(|node| self.dom.closest(node, |_| true));
        self.set_chain(self.hover, None, ElementState::HOVER);
        self.hover = None;
        self.send_hover(before, None, -1.0, -1.0);
        self.update();
    }

    fn link_at(&self, node: Option<NodeId>) -> Option<Url> {
        let node = self.dom.closest(node?, |element| element.is_link())?;

        self.base.join(self.dom.element(node)?.attr("href")?.trim()).ok()
    }

    pub fn hovered_link(&self) -> Option<Url> {
        self.link_at(self.hover)
    }

    pub fn hovered_title(&self) -> Option<&str> {
        let node = self.dom.closest(self.hover?, |element| element.has_attr("title"))?;

        self.dom.element(node)?.attr("title").filter(|title| !title.trim().is_empty())
    }

    pub(crate) fn element_under(&self, x: f32, y: f32) -> Option<NodeId> {
        let node = self.scene(0.0)?.hit(x, y)?.node?;

        self.dom.closest(node, |_| true)
    }

    pub fn press(&mut self, x: f32, y: f32, clicks: u32, extend: bool, button: u8) {
        self.led_by_keys = false;
        self.films.had_gesture = true;
        if self.press_frame(x, y, clicks, extend, button) {
            return;
        }

        let hit = self.element_under(x, y);
        self.pressed = Some(PressedButton { button, clicks, node: hit });
        if button == 0 {
            self.set_chain(self.active, hit, ElementState::ACTIVE);
            self.active = hit;
            self.press = Some((x, y));
        }

        if let Some(node) = hit {
            self.send_mouse(node, "pointerdown", (x, y), button, clicks);
            let node = self.element_under(x, y).unwrap_or(node);
            if !self.send_mouse(node, "mousedown", (x, y), button, clicks) {
                self.press = None;
                self.update();
                return;
            }

            self.update();
        }

        if button == 0 && !self.press_film(x, y, clicks) {
            self.begin_selection(x, y, clicks, extend);
        }
    }

    fn begin_selection(&mut self, x: f32, y: f32, clicks: u32, extend: bool) {
        let hit = self.element_under(x, y);
        let is_field = |element: &crate::dom::Element| {
            element.is_text_field() && !element.state.contains(ElementState::DISABLED)
        };
        let field = hit.and_then(|node| self.dom.closest(node, is_field));
        let target = field.or_else(|| hit.and_then(|node| self.dom.closest(node, |element| element.is_focusable())));
        self.move_focus(target);
        if let Some(node) = field {
            self.selection = None;
            self.place_caret(node, x, y, clicks, extend);
            self.update();
            return;
        }

        let point = self.scene(0.0).and_then(|scene| scene.text_point(x, y));
        self.selection = match (clicks, point) {
            (1, Some(point)) if extend => self.selection.map(|(start, _)| (start, point)),
            (2, Some(point)) => self.word_around(point),
            (3, Some(point)) => {
                let length = self.text_length(point.id);

                Some((TextPoint { offset: 0, ..point }, TextPoint { offset: length, ..point }))
            }
            _ => None,
        };
        self.needs_paint = true;
        self.update();
    }

    fn text_length(&self, id: BoxId) -> usize {
        self.layout.as_ref().and_then(|layout| layout.get(id).inline.as_ref()).map_or(0, |inline| inline.text.len())
    }

    fn word_around(&self, point: TextPoint) -> Option<(TextPoint, TextPoint)> {
        let inline = self.layout.as_ref()?.get(point.id).inline.as_ref()?;
        let word = word_at(&inline.text, point.offset);

        Some((TextPoint { offset: word.start, ..point }, TextPoint { offset: word.end, ..point }))
    }

    fn place_caret(&mut self, node: NodeId, x: f32, y: f32, clicks: u32, extend: bool) {
        let point = self.scene(0.0).and_then(|scene| scene.text_point(x, y));
        let id = self.field_box(node);
        let Some(shown) = point.filter(|point| Some(point.id) == id).map(|point| point.offset) else {
            return;
        };

        let offset = match self.is_password(node) {
            true => {
                let value = self.dom.element(node).map_or("", |element| element.field_value());

                value.char_indices().nth(shown / '\u{2022}'.len_utf8()).map_or(value.len(), |(at, _)| at)
            }
            false => shown,
        };
        let Some(edit) = self.focus.as_mut().and_then(|focus| focus.edit.as_mut()) else {
            return;
        };

        match clicks {
            2 => edit.select_word(offset),
            3 => edit.select_all(),
            _ => edit.place(offset, extend),
        }
        self.needs_paint = true;
    }

    fn drag(&mut self, x: f32, y: f32) {
        let Some(start) = self.press else {
            return;
        };

        let field = self.focus.as_ref().filter(|focus| focus.edit.is_some()).map(|focus| focus.node);
        if let Some(node) = field {
            self.place_caret(node, x, y, 1, true);
            return;
        }

        let moved = (start.0 - x).abs() + (start.1 - y).abs() > 4.0;
        if self.selection.is_none() && !moved {
            return;
        }

        let Some(scene) = self.scene(0.0) else {
            return;
        };

        let from = self.selection.map(|(from, _)| from).or_else(|| scene.text_point(start.0, start.1));
        if let (Some(from), Some(to)) = (from, scene.text_point(x, y)) {
            self.selection = Some((from, to));
            self.needs_paint = true;
        }
    }

    pub fn release(&mut self, x: f32, y: f32, new_tab: bool) {
        if self.release_frame(x, y, new_tab) {
            return;
        }

        let down = self.pressed.take().unwrap_or(PressedButton { button: 1, clicks: 1, node: self.element_under(x, y) });
        let had_press = self.press.take().is_some();
        self.let_go_of_film();
        self.set_chain(self.active, None, ElementState::ACTIVE);
        self.active = None;
        if let Some(node) = self.element_under(x, y) {
            self.send_mouse(node, "pointerup", (x, y), down.button, down.clicks);
            self.send_mouse(node, "mouseup", (x, y), down.button, down.clicks);
        }

        self.update();
        let hit = self.element_under(x, y);
        let selecting = had_press && self.selection.is_some_and(|(start, end)| start != end);
        let start = down.node.filter(|node| self.dom.contains(*node));
        let target = start.zip(hit).and_then(|(down, up)| {
            if down == up || self.dom.is_ancestor(up, down) {
                return Some(up);
            }

            self.dom.is_ancestor(down, up).then_some(down)
        });
        if let Some(node) = target.filter(|_| !selecting) {
            self.click(node, (x, y), &down, new_tab);
        }

        self.update();
    }

    fn click(&mut self, node: NodeId, at: (f32, f32), down: &PressedButton, new_tab: bool) {
        match down.button {
            2 => {
                self.send_mouse(node, "contextmenu", at, 2, 0);
                return;
            }
            1 => {
                let action = match self.send_mouse(node, "auxclick", at, 1, 1) {
                    true => self.link_at(Some(node)).and_then(|url| self.follow(url, true, false)),
                    false => None,
                };
                self.scripting.actions.extend(action);
                return;
            }
            _ => {}
        }

        let is_box = |element: &crate::dom::Element| element.is_checkable() && !element.state.contains(ElementState::DISABLED);
        if let Some(control) = self.dom.closest(node, is_box) {
            self.click_box(control, at, down.clicks);
            return;
        }

        let action = match self.send_mouse(node, "click", at, 0, down.clicks) {
            true if self.dom.contains(node) => self.activate(node, new_tab),
            _ => None,
        };
        self.scripting.actions.extend(action);
        if down.clicks == 2 && self.dom.contains(node) {
            self.send_mouse(node, "dblclick", at, 0, 2);
        }
    }

    fn click_box(&mut self, node: NodeId, at: (f32, f32), clicks: u32) {
        let old: Vec<u32> = self.toggle(node).into_iter().map(NodeId::raw).collect();
        if !self.send_mouse(node, "click", at, 0, clicks) {
            self.untoggle(node, &old);
            return;
        }

        self.tell_change(node, "input");
        self.tell_change(node, "change");
    }

    pub(crate) fn activate(&mut self, node: NodeId, new_tab: bool) -> Option<Action> {
        let target = self.dom.closest(node, |element| {
            element.is_link()
                || matches!(element.tag(), "button" | "select" | "summary" | "label")
                || element.is_checkable()
                || element.is_submit_button()
                || element.is_reset_button()
        })?;
        let element = self.dom.element(target)?;
        if element.state.contains(ElementState::DISABLED) {
            return None;
        }

        if element.is_link() {
            let aim = element.attr("target").unwrap_or("").to_string();
            let url = self.link_at(Some(target))?;

            let policy = self.policy_of(target);

            return self.follow_into(&aim, url, policy, new_tab);
        }

        if element.is_checkable() {
            self.click_box(target, (0.0, 0.0), 1);
            return None;
        }

        match element.tag() {
            "select" => return self.open_select(target),
            "summary" => {
                let details = self.dom.node(target).parent?;
                let open = self.dom.element(details)?.has_attr("open");
                self.change_attr(details, "open", (!open).then_some(""));
                self.tell(details, "toggle");
                return None;
            }
            "label" => {
                let wanted = element.attr("for").map(str::to_string);
                let inside = |node: &NodeId| matches!(self.dom.node(*node).tag(), "input" | "select" | "textarea");
                let control = match wanted {
                    Some(id) => self.dom.by_id(&id),
                    None => self.dom.descendants(target).find(inside),
                }?;
                if control == node || self.dom.is_ancestor(control, node) {
                    return None;
                }

                if self.dom.element(control)?.is_text_field() {
                    self.move_focus(Some(control));
                    return None;
                }

                let is_box = self.dom.element(control)?.is_checkable();

                return match is_box || self.send_mouse(control, "click", (0.0, 0.0), 0, 1) {
                    true => self.activate(control, new_tab),
                    false => None,
                };
            }
            _ => {}
        }

        if element.is_submit_button() {
            let form = self.form_of(target)?;

            return self.submit(form, Some(target));
        }

        if element.is_reset_button() {
            let form = self.form_of(target)?;
            let detail = serde_json::json!({ "bubbles": true, "cancelable": true });
            if self.send_event(Some(form), "Event", "reset", detail) && self.dom.contains(form) {
                self.reset_form(form);
            }
        }

        None
    }

    pub fn fields_of(&self, form: NodeId) -> Vec<NodeId> {
        let root = self.dom.root_of(form);
        let is_field = |node: &NodeId| {
            matches!(self.dom.node(*node).tag(), "input" | "select" | "textarea") && self.form_of(*node) == Some(form)
        };

        self.dom.descendants(root).filter(is_field).collect()
    }

    pub fn reset_form(&mut self, form: NodeId) {
        for field in self.fields_of(form) {
            for node in self.options(field).into_iter().chain([field]) {
                if let Some(element) = self.dom.element_mut(node) {
                    element.forget_answer();
                }
            }

            let checked = self.dom.element(field).is_some_and(|element| element.is_checkable() && element.has_attr("checked"));
            self.set_state(field, ElementState::CHECKED, checked);
            self.refocus(field);
            if self.is_connected(field) {
                self.styles.note_inline_style(&self.dom, field);
            }
        }

        self.restyle = true;
        self.damage = Damage::Relayout;
    }

    fn follow_into(&mut self, aim: &str, url: Url, policy: Policy, new_tab: bool) -> Option<Action> {
        let is_plain = matches!(url.scheme(), "http" | "https");
        let frame = self.frame_named(aim).filter(|_| !new_tab && !aim.is_empty());
        if let Some(frame) = frame.filter(|_| !is_plain) {
            self.change_attr(frame, "src", Some(url.as_str()));
            return None;
        }

        let request = match frame {
            Some(_) => Request::get(url),
            None => match self.follow(url, new_tab || aim == "_blank", false)? {
                Action::Navigate { request, .. } => request,
                other => return Some(other),
            },
        };

        self.send_to(aim, Request { policy, ..request }, new_tab)
    }

    fn send_to(&mut self, aim: &str, request: Request, new_tab: bool) -> Option<Action> {
        let frame = self.frame_named(aim).filter(|_| !new_tab && !aim.is_empty());
        if let Some(frame) = frame {
            self.aim_frame(frame, request);
            return None;
        }

        let up = self.is_framed() && matches!(aim, "_top" | "_parent");

        Some(Action::Navigate { request, new_tab: new_tab || aim == "_blank", replace: false, up })
    }

    pub(crate) fn content_type(&self) -> String {
        self.content_type.clone()
    }

    pub(crate) fn follow(&mut self, url: Url, new_tab: bool, replace: bool) -> Option<Action> {
        if url.scheme() == "javascript" {
            let source = String::from_utf8_lossy(&net::percent_decode(&url.as_str()["javascript:".len()..])).into_owned();
            self.run_source(&source);
            return None;
        }

        let mut here = self.url.clone();
        here.set_fragment(url.fragment());
        if here == url && url.fragment().is_some() && !new_tab {
            self.jump(&url, replace);
            return None;
        }

        may_open(&self.url, &url).then(|| Action::Navigate { request: Request { policy: self.policy, ..Request::get(url) }, new_tab, replace, up: false })
    }

    pub(crate) fn reload(&self) -> Option<Action> {
        let request = Request { refresh: true, policy: self.policy, ..Request::get(self.url.clone()) };

        may_open(&self.url, &self.url).then_some(Action::Navigate { request, new_tab: false, replace: true, up: false })
    }

    fn jump(&mut self, url: &Url, replace: bool) {
        let old = self.url.to_string();
        let has_moved = old != url.as_str();
        self.url = url.clone();
        let name = String::from_utf8_lossy(&net::percent_decode(url.fragment().unwrap_or(""))).into_owned();
        self.scroll_to_fragment(&name);
        if has_moved {
            self.place += !replace as usize;
            self.scripting.actions.push(Action::Address { url: url.clone(), replace });
            self.tell_travel(true, old);
        }
    }

    pub(crate) fn toggle(&mut self, node: NodeId) -> Vec<NodeId> {
        let Some(element) = self.dom.element(node) else {
            return Vec::new();
        };

        let checked = element.state.contains(ElementState::CHECKED);
        if element.input_type() != "radio" {
            self.set_state(node, ElementState::CHECKED, !checked);
            return checked.then_some(node).into_iter().collect();
        }

        let name = element.attr("name").map(str::to_string);
        let form = self.form_of(node);
        let scope = form.or_else(|| self.dom.ancestors(node).last()).unwrap_or(ROOT);
        let is_rival = |other: &NodeId| {
            self.dom.element(*other).is_some_and(|element| {
                element.is_checkable() && element.input_type() == "radio" && element.attr("name") == name.as_deref()
            })
        };
        let rivals: Vec<NodeId> = self.dom.descendants(scope).filter(is_rival).collect();
        let before = rivals.iter().copied().filter(|other| self.is_checked(*other)).collect();
        for other in rivals.into_iter().filter(|other| *other != node) {
            self.set_state(other, ElementState::CHECKED, false);
        }

        self.set_state(node, ElementState::CHECKED, true);

        before
    }

    fn open_select(&mut self, node: NodeId) -> Option<Action> {
        let area = self.scene(0.0)?.node_rect(node)?;
        let selected = layout::selected_options(&self.dom, node);
        let options = self
            .options(node)
            .into_iter()
            .map(|option| {
                let label = self.dom.text_content(option).split_whitespace().collect::<Vec<_>>().join(" ");

                Choice { label, is_selected: selected.contains(&option), is_barred: layout::is_barred(&self.dom, option) }
            })
            .collect();

        Some(Action::Choose { node, area, options })
    }

    pub(crate) fn takes_many(&self, node: NodeId) -> bool {
        self.dom.element(node).is_some_and(|element| element.takes_many())
    }

    pub(crate) fn options(&self, select: NodeId) -> Vec<NodeId> {
        self.dom.descendants(select).filter(|node| self.dom.node(*node).tag() == "option").collect()
    }

    pub(crate) fn option_value(&self, option: NodeId) -> String {
        layout::option_value(&self.dom, option)
    }

    pub fn choose(&mut self, select: NodeId, index: usize) {
        let Some(option) = self.options(select).get(index).copied().filter(|option| !layout::is_barred(&self.dom, *option)) else {
            return;
        };

        match self.takes_many(select) {
            true => self.pick(option, !self.is_selected(option)),
            false => self.pick_only(select, Some(option)),
        }

        self.edited = true;
        self.damage = Damage::Relayout;
        self.tell_change(select, "input");
        self.tell_change(select, "change");
        self.update();
    }

    pub fn change_attr(&mut self, node: NodeId, name: &str, value: Option<&str>) {
        self.films.is_due |= self.dom.node(node).tag() == "iframe";
        if name == "disabled" && matches!(self.dom.node(node).tag(), "option" | "optgroup") {
            self.keep_choice(node);
        }

        self.styles.snapshot(&self.dom, node, Some(name));
        self.set_plain_attr(node, name, value);
        if name == "disabled" {
            self.settle_sections(node);
        }

        let restyles_itself = matches!(name, "style" | "width" | "height" | "align" | "bgcolor" | "color" | "size");
        if matches!(name, "checked" | "type") {
            let checked = self.dom.element(node).is_some_and(|element| element.is_checkable() && element.has_attr("checked"));
            self.set_state(node, ElementState::CHECKED, checked);
        }

        if name == "href" {
            self.mark_visited(node);
        }

        if restyles_itself {
            self.styles.prepare(&mut self.dom, node);
            self.styles.note_inline_style(&self.dom, node);
        }

        if matches!(name, "src" | "value" | "colspan" | "rowspan" | "alt" | "start" | "type" | "placeholder" | "rows" | "cols" | "size" | "selected") && self.is_shown(node) {
            self.damage = Damage::Relayout;
        }

        self.restyle = true;
    }

    fn form_of(&self, node: NodeId) -> Option<NodeId> {
        let named = self.dom.element(node)?.attr("form").and_then(|id| self.dom.by_id(id));

        named.or_else(|| self.dom.closest(node, |element| element.tag() == "form"))
    }

    pub(crate) fn form_entries(&self, form: NodeId, submitter: Option<NodeId>) -> Vec<(String, String)> {
        let mut entries = Vec::new();
        for node in self.dom.descendants(ROOT) {
            let Some(element) = self.dom.element(node) else {
                continue;
            };

            let is_control = matches!(element.tag(), "input" | "select" | "textarea" | "button");
            if !is_control || element.state.contains(ElementState::DISABLED) || self.form_of(node) != Some(form) {
                continue;
            }

            let Some(name) = element.attr("name").filter(|name| !name.is_empty()) else {
                continue;
            };

            if element.tag() == "select" {
                let chosen = layout::selected_options(&self.dom, node).into_iter().filter(|option| !layout::is_barred(&self.dom, *option));
                entries.extend(chosen.map(|option| (name.to_string(), self.option_value(option))));
                continue;
            }

            let checked = element.state.contains(ElementState::CHECKED);
            let value = match element.tag() {
                "textarea" => self.textarea_value(node).replace('\n', "\r\n"),
                _ if element.is_checkable() && !checked => continue,
                _ if element.is_checkable() => element.attr("value").unwrap_or("on").to_string(),
                "button" if submitter != Some(node) => continue,
                _ if matches!(element.input_type(), "submit" | "image" | "button" | "reset") && submitter != Some(node) => {
                    continue;
                }
                _ => element.field_value().to_string(),
            };
            entries.push((name.to_string(), value));
        }

        entries
    }

    pub(crate) fn textarea_value(&self, node: NodeId) -> String {
        let typed = self.dom.element(node).and_then(|element| element.form_value.as_deref());

        typed.map(str::to_string).unwrap_or_else(|| self.dom.text_content(node))
    }

    fn may_submit(&mut self, form: NodeId, submitter: Option<NodeId>) -> bool {
        let has = |node: NodeId, name: &str| self.dom.element(node).is_some_and(|element| element.has_attr(name));
        if has(form, "novalidate") || submitter.is_some_and(|button| has(button, "formnovalidate")) {
            return true;
        }

        let has_rule = |field: &NodeId| {
            let is_typed = self.dom.element(*field).is_some_and(|element| matches!(element.input_type(), "email" | "url"));

            is_typed || has(*field, "required") || has(*field, "pattern")
        };
        let has_rules = self.fields_of(form).iter().any(has_rule);

        self.review_form(form, has_rules)
    }

    pub(crate) fn submit(&mut self, form: NodeId, submitter: Option<NodeId>) -> Option<Action> {
        if !self.may_submit(form, submitter) {
            return None;
        }

        let detail = serde_json::json!({ "bubbles": true, "cancelable": true, "submitter": submitter.map_or(0, NodeId::raw) });
        match self.send_event(Some(form), "SubmitEvent", "submit", detail) {
            true => self.send_form(form, submitter),
            false => None,
        }
    }

    pub(crate) fn send_form(&mut self, form: NodeId, submitter: Option<NodeId>) -> Option<Action> {
        let sending = self.fill_form(form, submitter)?;

        self.send_out(sending)
    }

    pub(crate) fn send_out(&mut self, sending: Sending) -> Option<Action> {
        match sending {
            Sending::Dialog(form, value) => {
                self.finish_dialog(form, value);
                None
            }
            Sending::Request(aim, request) => self.send_to(&aim, *request, false),
        }
    }

    pub(crate) fn fill_form(&self, form: NodeId, submitter: Option<NodeId>) -> Option<Sending> {
        let element = self.dom.element(form)?;
        let button = submitter.and_then(|node| self.dom.element(node));
        let chosen = |own: &str, usual: &str| button.and_then(|button| button.attr(own)).or(element.attr(usual)).unwrap_or("");
        let method = chosen("formmethod", "method").to_ascii_lowercase();
        if method == "dialog" {
            let value = button.and_then(|button| button.attr("value")).map(str::to_string);
            return Some(Sending::Dialog(form, value));
        }

        let aim = chosen("formtarget", "target").to_string();
        let mut url = match chosen("formaction", "action") {
            "" => self.url.clone(),
            action => self.base.join(action).ok()?,
        };
        if !may_open(&self.url, &url) || url.scheme() == "javascript" {
            return None;
        }

        let posts = method == "post";
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(self.form_entries(form, submitter))
            .finish();
        if !posts {
            url.set_query(Some(&body));
            url.set_fragment(None);
        }

        let request = match posts {
            true => Request::post(url, body),
            false => Request::get(url),
        };

        Some(Sending::Request(aim, Box::new(Request { policy: self.policy_of(form), ..request })))
    }

    pub(crate) fn set_focus(&mut self, node: Option<NodeId>) {
        let current = self.focus.as_ref().map(|focus| focus.node);
        if current == node {
            return;
        }

        if let Some(old) = current {
            self.set_state(old, ElementState::FOCUS | ElementState::FOCUSRING, false);
            self.offsets.remove(&old);
        }

        self.focus = node.map(|node| {
            let is_field = self.dom.element(node).is_some_and(|element| element.is_text_field());
            let value = match self.dom.node(node).tag() {
                "textarea" => self.textarea_value(node),
                _ => self.dom.element(node).map_or(String::new(), |element| element.field_value().to_string()),
            };

            Focus { node, edit: is_field.then_some(TextEdit::new(&value)), start: value }
        });
        if let Some(new) = node {
            let is_field = self.focus.as_ref().is_some_and(|focus| focus.edit.is_some());
            let ring = match self.led_by_keys || is_field {
                true => ElementState::FOCUSRING,
                false => ElementState::empty(),
            };
            self.set_state(new, ElementState::FOCUS | ring, true);
        }

        self.needs_paint = true;
    }

    pub(crate) fn move_focus(&mut self, node: Option<NodeId>) {
        let old = self.focused();
        if old == node {
            return;
        }

        self.report_change();
        self.set_focus(node.filter(|node| self.dom.contains(*node)));
        self.focus_moved(old);
    }

    fn report_change(&mut self) {
        let Some(focus) = self.focus.as_mut() else {
            return;
        };

        let node = focus.node;
        let text = focus.edit.as_ref().map(|edit| edit.text.clone());
        if let Some(text) = text.filter(|text| *text != focus.start) {
            focus.start = text;
            self.tell_change(node, "change");
        }
    }

    pub(crate) fn editing(&self, node: NodeId) -> Option<&TextEdit> {
        self.focus.as_ref().filter(|focus| focus.node == node)?.edit.as_ref()
    }

    pub(crate) fn place_selection(&mut self, node: NodeId, start: usize, end: usize) {
        let focus = self.focus.as_mut().filter(|focus| focus.node == node);
        if let Some(edit) = focus.and_then(|focus| focus.edit.as_mut()) {
            edit.place(start, false);
            edit.place(end, true);
            self.needs_paint = true;
        }
    }

    pub(crate) fn clear_selection(&mut self) {
        self.selection = None;
        self.needs_paint = true;
    }

    pub fn blur(&mut self) {
        self.focus_frame(None);
        self.move_focus(None);
        self.update();
    }

    pub fn is_editing(&self) -> bool {
        self.focus.as_ref().is_some_and(|focus| focus.edit.is_some())
    }

    fn edit(&mut self, change: impl FnOnce(&mut TextEdit)) {
        let Some((node, edit)) = self.focus.as_mut().and_then(|focus| Some((focus.node, focus.edit.as_mut()?))) else {
            return;
        };

        let before = edit.text.clone();
        change(edit);
        let text = edit.text.clone();
        let readonly = self.dom.element(node).is_some_and(|element| element.state.contains(ElementState::READONLY));
        if text == before || readonly {
            self.reveal_caret();
            self.needs_paint = true;
            return;
        }

        self.edited = true;
        self.styles.snapshot(&self.dom, node, None);
        if let Some(element) = self.dom.element_mut(node) {
            element.set_field_value(&text);
        }

        self.restyle = true;
        self.needs_paint = true;
        let layout = self.layout.as_mut().filter(|_| before.is_empty() == text.is_empty());
        let refreshed = layout.is_some_and(|layout| layout.refresh_field(&self.dom, &self.styles, &self.images, node));
        if !refreshed {
            self.damage = Damage::Relayout;
        }

        self.reveal_caret();
        self.send_event(Some(node), "InputEvent", "input", serde_json::json!({ "bubbles": true, "inputType": "insertText" }));
        self.update();
    }

    pub fn insert_text(&mut self, text: &str) {
        let multiline = self.focus.as_ref().is_some_and(|focus| self.dom.node(focus.node).tag() == "textarea");
        let text = match multiline {
            true => text.replace("\r\n", "\n"),
            false => text.replace(['\r', '\n'], " "),
        };
        self.edit(|edit| edit.insert(&text));
    }

    pub fn key(&mut self, press: &KeyPress) -> bool {
        self.led_by_keys = true;
        self.films.had_gesture = true;
        if self.key_to_frame(press, false) {
            return true;
        }

        if !self.send_key("keydown", press) {
            self.update();
            return true;
        }

        let types = press.text.is_some() && !press.control || press.key == "Enter";
        if types && !self.send_key("keypress", press) {
            self.update();
            return true;
        }

        self.update();

        self.act_on_key(press)
    }

    pub fn key_up(&mut self, press: &KeyPress) {
        if self.key_to_frame(press, true) {
            return;
        }

        self.send_key("keyup", press);
        self.update();
    }

    fn act_on_key(&mut self, press: &KeyPress) -> bool {
        match press.key.as_str() {
            "Enter" => {
                let action = self.enter();
                self.scripting.actions.extend(action);
                self.update();
                return true;
            }
            "Tab" => {
                self.focus_next(press.shift);
                return true;
            }
            "Escape" => {
                self.blur();
                return true;
            }
            _ => {}
        }

        if self.film_key(press) {
            return true;
        }

        if !self.is_editing() {
            return press.key == " " && self.press_space();
        }

        if matches!(press.key.as_str(), "ArrowUp" | "ArrowDown") {
            self.move_line(press.key == "ArrowUp", press.shift);
            return true;
        }

        if let Some(motion) = motion_for(&press.key, press.control) {
            self.edit(|edit| edit.step(motion, press.shift));
            return true;
        }

        if let Some(motion) = erasure_for(&press.key, press.control) {
            self.erase(motion);
            return true;
        }

        if let Some(text) = press.text.as_ref().filter(|_| !press.control) {
            self.insert_text(text);
        }

        true
    }

    fn press_space(&mut self) -> bool {
        let is_button = |node: &NodeId| {
            self.dom.element(*node).is_some_and(|element| matches!(element.tag(), "button" | "summary" | "select") || element.is_checkable())
        };
        let Some(node) = self.focused().filter(is_button) else {
            return false;
        };

        self.press_key_on(node);

        true
    }

    fn press_key_on(&mut self, node: NodeId) {
        let is_box = self.dom.element(node).is_some_and(|element| element.is_checkable());
        let action = match is_box || self.send_mouse(node, "click", (0.0, 0.0), 0, 0) {
            true => self.activate(node, false),
            false => None,
        };
        self.scripting.actions.extend(action);
        self.update();
    }

    fn erase(&mut self, motion: Motion) {
        self.edit(|edit| {
            edit.erase(motion);
        });
    }

    fn move_line(&mut self, up: bool, extend: bool) {
        let Some((node, offset)) = self.caret() else {
            return;
        };

        let Some(entry) = self.field_box(node).and_then(|id| Some(self.layout.as_ref()?.get(id))) else {
            return;
        };

        let shift = self.offsets.get(&node).copied().unwrap_or_default();
        let place = entry.inline.as_ref().map(|inline| caret_spot(inline, offset));
        let area = self.scene(0.0).and_then(|scene| scene.node_rect(node));
        let (Some((x, (top, height))), Some(area)) = (place, area) else {
            return;
        };

        let y = match up {
            true => top - height / 2.0,
            false => top + height * 1.5,
        };
        self.place_caret(node, area.x + x - shift.0, area.y + y - shift.1, 1, extend);
        self.reveal_caret();
    }

    fn enter(&mut self) -> Option<Action> {
        let node = self.focus.as_ref()?.node;
        if !self.is_editing() {
            self.press_key_on(node);
            return None;
        }

        if self.dom.node(node).tag() == "textarea" {
            self.insert_text("\n");
            return None;
        }

        self.report_change();
        let form = self.form_of(node)?;
        let is_submitter = |other: &NodeId| {
            self.dom.element(*other).is_some_and(|element| element.is_submit_button()) && self.form_of(*other) == Some(form)
        };
        let submitter = self.dom.descendants(ROOT).find(is_submitter);

        self.submit(form, submitter)
    }

    fn focus_next(&mut self, backwards: bool) {
        let is_stop = |node: &NodeId| {
            let element = self.dom.element(*node);

            element.is_some_and(|element| element.is_focusable() && element.attr("tabindex") != Some("-1"))
        };
        let has_box = |node: &NodeId| self.layout.as_ref().is_some_and(|layout| layout.box_for(*node).is_some());
        let fields: Vec<NodeId> = self.dom.whole(ROOT).into_iter().filter(is_stop).filter(has_box).collect();
        if fields.is_empty() {
            return;
        }

        let current = self.focus.as_ref().and_then(|focus| fields.iter().position(|node| *node == focus.node));
        let next = match (current, backwards) {
            (Some(index), true) => (index + fields.len() - 1) % fields.len(),
            (Some(index), false) => (index + 1) % fields.len(),
            (None, true) => fields.len() - 1,
            (None, false) => 0,
        };
        self.move_focus(Some(fields[next]));
        self.edit(TextEdit::select_all);
        if let Some(node) = self.focused() {
            self.bring_into_view(node, Align::Needed, Align::Nearest);
        }

        self.update();
    }

    fn reveal(&mut self, rect: Rect) {
        let visible = rect.y >= self.scroll.1 + 40.0 && rect.bottom() <= self.scroll.1 + self.viewport.height - 40.0;
        if !visible {
            self.scroll_to(self.scroll.0, rect.y - self.viewport.height / 3.0);
        }
    }

    pub fn select_all(&mut self) {
        if self.is_editing() {
            self.edit(TextEdit::select_all);
            return;
        }

        let Some(layout) = &self.layout else {
            return;
        };

        let order = scene::text_order(layout);
        if let (Some(first), Some(last)) = (order.first(), order.last()) {
            let end = TextPoint { id: *last, offset: self.text_length(*last) };
            self.selection = Some((TextPoint { id: *first, offset: 0 }, end));
            self.needs_paint = true;
        }
    }

    pub fn selected_text(&self) -> String {
        if let Some(edit) = self.focus.as_ref().and_then(|focus| focus.edit.as_ref()) {
            return edit.selected_text().to_string();
        }

        let (Some(layout), Some((start, end))) = (&self.layout, self.selection) else {
            return String::new();
        };

        let mut parts = Vec::new();
        for (id, range) in scene::spans_between(layout, start, end) {
            let text = layout.get(id).inline.as_ref().and_then(|inline| inline.text.get(range));
            let text = text.unwrap_or("").replace('\u{fffc}', "");
            if !text.trim().is_empty() {
                parts.push(text.trim_end().to_string());
            }
        }

        parts.join("\n")
    }

    pub fn cut(&mut self) -> String {
        let text = self.selected_text();
        if self.is_editing() && !text.is_empty() {
            self.erase(Motion::Left);
        }

        text
    }

    pub fn find(&mut self, query: &str) {
        self.search.query = query.to_lowercase();
        self.search.current = 0;
        self.run_search();
        let below = self.search.matches.iter().position(|(id, _)| {
            self.layout.as_ref().is_some_and(|layout| layout.page_rect(*id).bottom() > self.scroll.1)
        });
        self.search.current = below.unwrap_or(0);
        self.reveal_match();
    }

    fn run_search(&mut self) {
        self.search.matches.clear();
        self.needs_paint = true;
        let query = &self.search.query;
        let Some(layout) = self.layout.as_ref().filter(|_| !query.is_empty()) else {
            return;
        };

        for id in scene::text_order(layout) {
            let Some(inline) = &layout.get(id).inline else {
                continue;
            };

            let lower = inline.text.to_lowercase();
            if lower.len() != inline.text.len() {
                continue;
            }

            self.search.matches.extend(lower.match_indices(query.as_str()).map(|(at, _)| (id, at..at + query.len())));
            if self.search.matches.len() > MATCH_LIMIT {
                break;
            }
        }

        self.search.current = self.search.current.min(self.search.matches.len().saturating_sub(1));
    }

    pub fn find_next(&mut self, backwards: bool) {
        let count = self.search.matches.len();
        if count == 0 {
            return;
        }

        self.search.current = match backwards {
            true => (self.search.current + count - 1) % count,
            false => (self.search.current + 1) % count,
        };
        self.reveal_match();
    }

    fn reveal_match(&mut self) {
        let Some((id, range)) = self.search.matches.get(self.search.current).cloned() else {
            return;
        };

        let Some(layout) = &self.layout else {
            return;
        };

        let page = layout.page_rect(id);
        let line = layout.get(id).inline.as_ref().map_or((0.0, 0.0), |inline| caret_spot(inline, range.start).1);
        self.reveal(Rect::new(page.x, page.y + line.0, page.w, line.1));
        self.needs_paint = true;
    }

    pub fn find_status(&self) -> (usize, usize) {
        let count = self.search.matches.len();

        ((self.search.current + 1).min(count), count)
    }

    pub fn describe_boxes(&self) -> String {
        use std::fmt::Write;

        let mut out = String::new();
        let elements = self.dom.whole(ROOT).into_iter().filter_map(|node| Some((node, self.dom.element(node)?)));
        for (index, (node, element)) in elements.enumerate() {
            let known = self.layout.as_ref().and_then(|layout| self.client_box(layout.box_for(node)?));
            let rect = known.unwrap_or_default();
            let _ = writeln!(out, "{index} {} {:.1} {:.1} {:.1} {:.1}", element.tag(), rect.x, rect.y, rect.w, rect.h);
        }

        out
    }

    pub fn freeze(&mut self) {
        self.rest_films();
        self.leave();
        self.layout = None;
        self.styles.forget(&self.dom);
        self.restyle = true;
        self.damage = Damage::Relayout;
        self.pending_scroll = Some(self.scroll);
        self.images.evict(0);
    }
}

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use rquickjs::{Object, Persistent};
use url::Url;

use crate::broker;
use crate::canvas::Rect;
use crate::dom::{Element, NodeId, ROOT};
use crate::messages::{Action, Answer, FromPage, KeyPress, Parcel, Purpose, Question};
use crate::natives::{Bytes, Reply, reply, script_call};
use crate::net::{Request, Response, percent_decode};
use crate::page::{Page, Sending};
use crate::realms;
use crate::script::Engine;
use crate::workers::Inbound;

const TIMER_LIMIT: usize = 10_000;
const FRAME: Duration = Duration::from_millis(16);
const UNSEEN_FRAME: Duration = Duration::from_millis(400);
const MOTION_MARGIN: f32 = 100.0;
const SWEEP_AFTER: usize = 3000;

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Blocking,
    Deferred,
    Chained,
    Loose,
}

#[derive(Clone, Copy, PartialEq)]
enum Progress {
    Waiting,
    Ready,
    Done,
}

pub struct ScriptSlot {
    node: NodeId,
    name: String,
    source: Option<String>,
    is_module: bool,
    is_linked: bool,
    order: Order,
    progress: Progress,
}

#[derive(Clone, Copy, PartialEq, PartialOrd, Default)]
enum Stage {
    #[default]
    Loading,
    Interactive,
    Complete,
}

enum Queued {
    Click(NodeId),
    Send(Sending),
    Navigate(String, bool),
    Reload,
}

#[derive(Default)]
pub struct Scripting {
    imports: Vec<PendingImport>,
    engine: Option<Rc<Engine>>,
    pub(crate) wanted: bool,
    slots: Vec<ScriptSlot>,
    current: Option<NodeId>,
    inserted: Vec<(NodeId, String)>,
    pub(crate) started: HashSet<NodeId>,
    modules: HashMap<String, Option<String>>,
    modules_waiting: usize,
    json_modules: HashSet<String>,
    import_map: Vec<(String, String)>,
    stage: Stage,
    is_rewritten: bool,
    timers: Vec<(Instant, u32)>,
    refresh: Option<(Instant, Url)>,
    frame_wanted: bool,
    motion_seen: bool,
    last_frame: Option<Instant>,
    watching: bool,
    pub(crate) page_scrolled: bool,
    pub(crate) boxes_scrolled: Vec<NodeId>,
    pub(crate) images: Vec<(NodeId, String)>,
    queue: Vec<Queued>,
    pub actions: Vec<Action>,
}

fn is_script_type(kind: &str) -> bool {
    let kind = kind.trim().to_ascii_lowercase();

    matches!(
        kind.split(';').next().unwrap_or(""),
        "" | "text/javascript" | "application/javascript" | "application/x-javascript" | "text/ecmascript" | "application/ecmascript"
    )
}

pub struct PendingImport {
    pub address: String,
    pub token: Persistent<Object<'static>>,
}

fn static_imports(source: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for keyword in ["from", "import"] {
        for (at, _) in source.match_indices(keyword) {
            let rest = source[at + keyword.len()..].trim_start();
            let Some(mark) = rest.chars().next().filter(|mark| matches!(mark, '"' | '\'')) else {
                continue;
            };

            let name = rest[1..].split(mark).next().unwrap_or("");
            let is_address = ["./", "../", "/", "https://", "http://"].iter().any(|start| name.starts_with(start));
            if is_address && name.len() < 500 && !name.contains(char::is_whitespace) {
                found.push(name);
            }
        }
    }

    found
}

impl Page {
    pub fn add_script(&mut self, node: NodeId) {
        let Some(element) = self.dom.element(node).filter(|element| element.tag() == "script") else {
            return;
        };

        let kind = element.attr("type").unwrap_or("").to_string();
        let is_module = kind.trim() == "module";
        if kind.trim() == "importmap" {
            self.read_import_map(&self.dom.text_content(node));
            return;
        }

        let is_skipped = !is_module && (!is_script_type(&kind) || element.has_attr("nomodule"));
        let source = element.attr("src").map(str::to_string);
        let (is_async, is_deferred) = (element.has_attr("async"), element.has_attr("defer"));
        let text = self.dom.text_content(node);
        if is_skipped || source.is_none() && text.trim().is_empty() || !self.scripting.started.insert(node) {
            return;
        }

        let is_dynamic = self.scripting.current.is_some() || self.scripting.stage != Stage::Loading || self.family.is_running();
        if is_dynamic && !is_module && source.is_none() {
            self.scripting.inserted.push((node, text));
            return;
        }

        let order = match (is_async || is_dynamic, is_module || is_deferred && source.is_some()) {
            (true, _) => Order::Loose,
            (false, true) => Order::Deferred,
            (false, false) => Order::Blocking,
        };
        let is_chained = is_dynamic && self.dom.element(node).and_then(|element| element.attr("async")) == Some("false");
        let index = self.scripting.slots.len();
        let target = source.as_deref().map(|source| self.join(source));
        let name = match &target {
            Some(Some(url)) => url.to_string(),
            Some(None) => return,
            None => format!("{}#script-{index}", self.resolve("").split('#').next().unwrap_or("")),
        };
        self.scripting.slots.push(ScriptSlot {
            node,
            name: name.clone(),
            source: None,
            is_module,
            is_linked: target.is_some(),
            order: match is_chained { true => Order::Chained, false => order },
            progress: Progress::Waiting,
        });
        match target {
            Some(Some(url)) => self.fetch(Purpose::Script(index), url),
            _ => self.script_source(index, Some(text)),
        }
    }

    fn read_import_map(&mut self, text: &str) {
        let parsed: Option<serde_json::Value> = serde_json::from_str(text).ok();
        let imports = parsed.as_ref().and_then(|map| map.get("imports")).and_then(|imports| imports.as_object());
        for (name, target) in imports.into_iter().flatten() {
            let target = target.as_str().map(|target| self.resolve(target)).unwrap_or_default();
            self.scripting.import_map.push((name.clone(), target));
        }

        self.scripting.import_map.sort_by_key(|(name, _)| std::cmp::Reverse(name.len()));
    }

    pub fn resolve_module(&self, base: &str, name: &str) -> Option<Url> {
        for (key, target) in &self.scripting.import_map {
            if key == name {
                return Url::parse(target).ok();
            }

            if let Some(rest) = name.strip_prefix(key.as_str()).filter(|_| key.ends_with('/')) {
                return Url::parse(target).and_then(|target| target.join(rest)).ok();
            }
        }

        let is_relative = name.starts_with('.') || name.starts_with('/');
        if !is_relative {
            return Url::parse(name).ok();
        }

        let base = Url::parse(base).ok().unwrap_or_else(|| self.url.clone());

        base.join(name).ok()
    }

    pub fn module_source(&mut self, name: &str) -> Option<String> {
        if let Some(source) = self.scripting.modules.get_mut(name).and_then(Option::take) {
            return Some(source);
        }

        let request = self.join(name).map(|url| script_call(url, "GET".to_string(), Vec::new(), None, "same-origin".to_string()));
        let (status, _, _, body) = self.request_now(request);
        self.scripting.modules.insert(name.to_string(), None);

        (200..300).contains(&status).then(|| String::from_utf8_lossy(&body).into_owned())
    }

    pub fn want_import(&mut self, base: &str, name: &str, is_json: bool) -> Option<String> {
        let url = self.resolve_module(base, name)?;
        if is_json {
            self.scripting.json_modules.insert(url.to_string());
        }

        self.want_module(&url);

        Some(url.into())
    }

    pub fn has_ready_imports(&self) -> bool {
        self.scripting.modules_waiting == 0 && !self.scripting.imports.is_empty()
    }

    pub fn is_json_module(&self, name: &str) -> bool {
        self.scripting.json_modules.contains(name)
    }

    pub fn hold_import(&mut self, import: PendingImport) {
        self.scripting.imports.push(import);
    }

    pub fn finish_imports(&mut self) {
        if !self.has_ready_imports() {
            return;
        }

        let ready = std::mem::take(&mut self.scripting.imports);
        self.with_engine(false, |engine, page| engine.finish_imports(page, ready));
    }

    fn want_module(&mut self, url: &Url) {
        if self.scripting.modules.contains_key(url.as_str()) {
            return;
        }

        self.scripting.modules.insert(url.to_string(), None);
        self.scripting.modules_waiting += 1;
        self.fetch(Purpose::Module(url.to_string()), url.clone());
    }

    fn want_modules(&mut self, base: &str, source: &str) {
        for name in static_imports(source) {
            let Some(url) = self.resolve_module(base, name) else {
                continue;
            };

            self.want_module(&url);
        }
    }

    pub fn module_arrived(&mut self, name: &str, source: Option<String>) {
        self.scripting.modules_waiting -= 1;
        if let Some(source) = &source {
            self.want_modules(name, source);
        }

        self.scripting.modules.insert(name.to_string(), source);
    }

    pub fn script_source(&mut self, index: usize, source: Option<String>) {
        if self.scripting.slots[index].is_module {
            let name = self.scripting.slots[index].name.clone();
            self.want_modules(&name, source.as_deref().unwrap_or(""));
        }

        let slot = &mut self.scripting.slots[index];
        slot.source = source;
        slot.progress = Progress::Ready;
    }

    fn next_script(&self) -> Option<usize> {
        let scripting = &self.scripting;
        let is_ready = |slot: &ScriptSlot| slot.progress == Progress::Ready && (!slot.is_module || scripting.modules_waiting == 0);
        let first = |order: Order| {
            let index = scripting.slots.iter().position(|slot| slot.order == order && slot.progress != Progress::Done)?;

            Some((index, is_ready(&scripting.slots[index])))
        };
        let loose = scripting.slots.iter().position(|slot| slot.order == Order::Loose && is_ready(slot));
        if loose.is_some() {
            return loose;
        }

        if let Some((index, true)) = first(Order::Chained) {
            return Some(index);
        }

        match first(Order::Blocking) {
            Some((index, is_ready)) => is_ready.then_some(index),
            None => first(Order::Deferred).filter(|(_, is_ready)| *is_ready).map(|(index, _)| index),
        }
    }

    fn has_ordered_scripts(&self) -> bool {
        let is_ordered = |slot: &ScriptSlot| matches!(slot.order, Order::Blocking | Order::Deferred);

        self.scripting.slots.iter().any(|slot| is_ordered(slot) && slot.progress != Progress::Done)
    }

    fn run_slot(&mut self, index: usize) {
        let slot = &mut self.scripting.slots[index];
        slot.progress = Progress::Done;
        let (node, name, source) = (slot.node, slot.name.clone(), slot.source.take());
        let (is_module, is_linked) = (slot.is_module, slot.is_linked);
        let has_loaded = source.is_some();
        if let Some(source) = source {
            self.scripting.current = Some(node).filter(|_| !is_module);
            self.with_engine(true, |engine, page| match is_module {
                true => engine.run_module(page, source, &name),
                false => engine.run(page, &source, &name),
            });
            self.scripting.current = None;
        }

        if is_linked {
            self.tell(node, match has_loaded { true => "load", false => "error" });
        }
    }

    pub fn advance_scripts(&mut self) {
        while let Some(index) = self.next_script() {
            self.run_slot(index);
        }

        self.finish_imports();
        if self.scripting.stage == Stage::Loading && !self.has_ordered_scripts() {
            self.scripting.stage = Stage::Interactive;
            self.with_engine(self.scripting.wanted, |engine, page| engine.hook::<(), _>(page, "ready", ("interactive",)));
        }

        if self.scripting.stage == Stage::Interactive && !self.is_loading() {
            self.tend_frames();
        }

        if self.scripting.stage == Stage::Interactive && !self.is_loading() && !self.awaits_frames() {
            self.scripting.stage = Stage::Complete;
            self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "ready", ("complete",)));
            self.tell_holder();
        }
    }

    pub fn settle(&mut self) {
        if self.scripting.stage != Stage::Complete && !self.is_loading() {
            self.advance_scripts();
        }
    }

    pub fn enter_script(&mut self, node: Option<NodeId>) -> Option<NodeId> {
        std::mem::replace(&mut self.scripting.current, node)
    }

    pub fn current_script(&self) -> Option<NodeId> {
        self.scripting.current
    }

    pub fn next_inserted(&mut self) -> Option<(NodeId, String)> {
        match self.scripting.inserted.is_empty() {
            true => None,
            false => Some(self.scripting.inserted.remove(0)),
        }
    }

    fn with_engine<R>(&mut self, start: bool, run: impl FnOnce(&Engine, &mut Page) -> R) -> Option<R> {
        if self.framing.as_ref().is_some_and(|framing| !framing.may_script) {
            return None;
        }

        if self.family.is_running() {
            return None;
        }

        let engine = match start {
            true => self.wake()?,
            false => self.scripting.engine.clone()?,
        };
        let result = run(&engine, self);
        self.settle_queue();

        Some(result)
    }

    pub fn wake(&mut self) -> Option<Rc<Engine>> {
        if self.scripting.engine.is_none() {
            self.scripting.engine = Engine::start(self);
        }

        self.scripting.engine.clone()
    }

    pub fn is_held_open(&self) -> bool {
        let holder = self.holder().and_then(|(holder, _)| realms::by_id(holder));

        holder.is_some_and(|seat| unsafe { &*seat.page }.visible)
    }

    pub fn start_engine(&mut self) {
        self.with_engine(true, |_, _| {});
    }

    pub fn be_complete(&mut self) {
        self.scripting.stage = Stage::Complete;
    }

    pub fn finish_writing(&mut self) {
        self.scripting.stage = Stage::Loading;
        self.scripting.is_rewritten = true;
    }

    fn tell_holder(&mut self) {
        let is_due = std::mem::take(&mut self.scripting.is_rewritten);
        let holder = self.holder().filter(|_| is_due).and_then(|(holder, node)| Some((realms::by_id(holder)?, node)));
        if let Some((seat, node)) = holder {
            unsafe { &mut *seat.page }.tell(node, "load");
        }
    }

    pub fn stage_name(&self) -> &'static str {
        match self.scripting.stage {
            Stage::Loading => "loading",
            Stage::Interactive => "interactive",
            Stage::Complete => "complete",
        }
    }

    pub fn farewell(&mut self) {
        let holder = self.holder().and_then(|(holder, node)| Some((realms::by_id(holder)?, node)));
        let stays = holder.is_some_and(|(seat, node)| unsafe { &*seat.page }.holds_frame(node));
        self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "closing", (stays,)));
    }

    pub fn posted(&mut self, from: u32, data: Parcel, origin: String) {
        let parts: Vec<Bytes> = data.parts.into_iter().map(Bytes).collect();
        let arguments = (from, data.text, parts, data.port, origin);
        self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "posted", arguments));
    }

    pub fn hear(&mut self, inbound: Inbound) {
        self.with_engine(false, |engine, page| engine.receive(page, inbound));
    }

    pub fn report_streams(&mut self) {
        for (stream, is_open) in std::mem::take(&mut self.streams.news) {
            self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "streamMoved", (stream, is_open)));
        }
    }

    pub fn tell_fullscreen(&mut self, node: Option<NodeId>) {
        let node = node.map_or(0, NodeId::raw);
        self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "fullscreen", (node,)));
    }

    pub fn run_source(&mut self, source: &str) {
        self.with_engine(true, |engine, page| engine.run(page, source, "command line"));
    }

    pub fn settle_queue(&mut self) {
        for queued in std::mem::take(&mut self.scripting.queue) {
            let action = match queued {
                Queued::Click(node) => self.activate(node, false),
                Queued::Send(sending) => self.send_out(sending),
                Queued::Navigate(address, replace) => {
                    self.join(&address).and_then(|url| self.follow(url, false, replace))
                }
                Queued::Reload => self.reload(),
            };
            self.scripting.actions.extend(action);
        }
    }

    pub fn send_event(&mut self, node: Option<NodeId>, class: &str, kind: &str, detail: serde_json::Value) -> bool {
        let target = node.map_or(0, NodeId::raw);
        let start = self.scripting.wanted;
        let answer = self.with_engine(start, |engine, page| {
            engine.hook::<bool, _>(page, "dispatch", (target, class, kind, detail.to_string()))
        });

        answer.flatten().unwrap_or(true)
    }

    pub fn review_form(&mut self, form: NodeId, has_rules: bool) -> bool {
        let start = self.scripting.wanted || has_rules;
        let answer = self.with_engine(start, |engine, page| engine.hook::<bool, _>(page, "reviewForm", (form.raw(),)));

        answer.flatten().unwrap_or(true)
    }

    pub fn finish_dialog(&mut self, form: NodeId, value: Option<String>) {
        self.with_engine(true, |engine, page| engine.hook::<(), _>(page, "finishDialog", (form.raw(), value)));
    }

    pub fn tell(&mut self, node: NodeId, kind: &str) {
        self.send_event(Some(node), "Event", kind, serde_json::json!({}));
    }

    pub fn tell_change(&mut self, node: NodeId, kind: &str) {
        self.send_event(Some(node), "Event", kind, serde_json::json!({ "bubbles": true }));
    }

    pub fn send_key(&mut self, kind: &str, press: &KeyPress) -> bool {
        let target = self.focused().or_else(|| self.dom.find(ROOT, "body"));
        let detail = serde_json::json!({
            "bubbles": true, "cancelable": true, "composed": true, "key": press.key, "code": press.code,
            "ctrlKey": press.control, "shiftKey": press.shift, "altKey": press.alt,
        });

        self.send_event(target, "KeyboardEvent", kind, detail)
    }

    pub fn send_mouse(&mut self, node: NodeId, kind: &str, at: (f32, f32), button: u8, clicks: u32) -> bool {
        let is_press = matches!(kind, "mousedown" | "mouseup" | "click" | "auxclick" | "dblclick");
        if is_press && self.dom.closest(node, Element::is_greyed_out).is_some() {
            return kind == "mousedown";
        }

        let class = match kind.starts_with("pointer") || matches!(kind, "click" | "auxclick" | "contextmenu") {
            true => "PointerEvent",
            false => "MouseEvent",
        };
        let is_down = kind.ends_with("down");
        let held = [1, 4, 2][button.min(2) as usize];
        let detail = serde_json::json!({
            "bubbles": true, "cancelable": true, "composed": true, "clientX": at.0, "clientY": at.1,
            "screenX": at.0, "screenY": at.1, "button": button, "buttons": match is_down { true => held, false => 0 }, "detail": clicks,
        });

        self.send_event(Some(node), class, kind, detail)
    }

    pub fn send_hover(&mut self, old: Option<NodeId>, new: Option<NodeId>, x: f32, y: f32) {
        let buttons = self.active.is_some() as u8;
        let detail = serde_json::json!({ "clientX": x, "clientY": y, "screenX": x, "screenY": y, "buttons": buttons });
        let raw = |node: Option<NodeId>| node.map_or(0, NodeId::raw);
        let arguments = (raw(old), raw(new), detail.to_string());
        self.with_engine(self.scripting.wanted, |engine, page| engine.hook::<(), _>(page, "hover", arguments));
    }

    pub fn focus_moved(&mut self, old: Option<NodeId>) {
        let raw = |node: Option<NodeId>| node.map_or(0, NodeId::raw);
        let arguments = (raw(old), raw(self.focused()));
        if arguments.0 != arguments.1 {
            self.with_engine(self.scripting.wanted, |engine, page| engine.hook::<(), _>(page, "focusMoved", arguments));
        }
    }

    pub fn heap_bytes(&self) -> usize {
        self.scripting.engine.as_ref().map_or(0, |engine| engine.heap_bytes()) + self.workers.bytes()
    }

    pub fn reserved_bytes(&self) -> usize {
        self.scripting.engine.as_ref().map_or(0, |engine| engine.reserved_bytes())
    }

    pub fn start_timer(&mut self, id: u32, delay: f64) {
        if self.scripting.timers.len() < TIMER_LIMIT {
            let delay = Duration::from_micros((delay.clamp(0.0, 1e9) * 1000.0) as u64);
            self.scripting.timers.push((Instant::now() + delay, id));
        }
    }

    pub fn next_timer(&self) -> Option<Instant> {
        if self.has_ready_imports() {
            return Some(Instant::now());
        }

        let refresh = self.scripting.refresh.as_ref().map(|(due, _)| *due);

        self.scripting.timers.iter().map(|(due, _)| *due).chain(refresh).min()
    }

    pub(crate) fn plan_refresh(&mut self, header: Option<String>) {
        let is_refresh = |element: &&crate::dom::Element| {
            element.tag() == "meta" && element.attr("http-equiv").is_some_and(|name| name.eq_ignore_ascii_case("refresh"))
        };
        let declared = self.dom.descendants(ROOT).filter_map(|node| self.dom.element(node)).find(is_refresh);
        let asked = declared.and_then(|element| element.attr("content")).map(str::to_string).or(header);
        let Some((delay, address)) = asked.as_deref().and_then(read_refresh) else {
            return;
        };

        let target = self.join(address).filter(|url| url.scheme() != "javascript");
        self.scripting.refresh = target.map(|url| (Instant::now() + delay, url));
    }

    fn run_refresh(&mut self) {
        let due = self.scripting.refresh.take_if(|(due, _)| *due <= Instant::now());
        if let Some((_, url)) = due {
            let action = self.follow(url, false, true);
            self.scripting.actions.extend(action);
        }
    }

    pub fn run_timers(&mut self) {
        self.finish_imports();
        self.run_refresh();
        let now = Instant::now();
        let (mut due, later): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.scripting.timers).into_iter().partition(|(due, _)| *due <= now);
        self.scripting.timers = later;
        due.sort_by_key(|(due, _)| *due);
        for (_, id) in due {
            self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "timer", (id,)));
        }
    }

    pub fn want_frame(&mut self) {
        self.scripting.frame_wanted = true;
    }

    pub fn moved(&mut self) {
        self.films.is_due = true;
        self.scripting.frame_wanted |= self.scripting.watching;
    }

    fn wants_frame(&self) -> bool {
        let scripting = &self.scripting;
        let is_wanted = scripting.frame_wanted || scripting.page_scrolled || !scripting.boxes_scrolled.is_empty();

        is_wanted && scripting.engine.is_some()
    }

    pub fn next_frame(&self) -> Option<Instant> {
        self.layout.as_ref()?;
        let pause = match (self.wants_frame(), self.styles.is_moving()) {
            (true, _) => FRAME,
            (false, true) if self.scripting.motion_seen => FRAME,
            (false, true) => UNSEEN_FRAME,
            (false, false) => return None,
        };

        Some(self.scripting.last_frame.map_or_else(Instant::now, |last| last + pause))
    }

    pub fn run_frame(&mut self) {
        self.scripting.last_frame = Some(Instant::now());
        self.advance_motion();
        if !self.wants_frame() {
            return;
        }

        self.scripting.frame_wanted = false;
        let is_page_scrolled = std::mem::take(&mut self.scripting.page_scrolled);
        let boxes: Vec<u32> = self.scripting.boxes_scrolled.drain(..).map(NodeId::raw).collect();
        let answer = self.with_engine(false, |engine, page| {
            engine.hook::<bool, _>(page, "frame", (is_page_scrolled, boxes))
        });
        self.scripting.watching = answer.flatten().unwrap_or(false);
    }

    fn advance_motion(&mut self) {
        if !self.styles.is_moving() {
            return;
        }

        let events = self.styles.advance(&self.dom);
        self.restyle = true;
        let view = self.viewport();
        let seen = Rect::new(0.0, 0.0, view.width, view.height).grow(MOTION_MARGIN);
        let is_seen = |node: NodeId| {
            let id = self.layout.as_ref().and_then(|layout| layout.box_for(node));

            id.and_then(|id| self.client_box(id)).is_none_or(|rect| rect.intersects(&seen))
        };
        self.scripting.motion_seen = self.styles.moving_nodes().into_iter().any(is_seen);
        for event in events.into_iter().filter(|event| !event.name.starts_with("tarn-motion-")) {
            let (class, label) = match event.kind.starts_with("animation") {
                true => ("AnimationEvent", "animationName"),
                false => ("TransitionEvent", "propertyName"),
            };
            let detail = serde_json::json!({
                "bubbles": true, "cancelable": true, label: event.name, "elapsedTime": event.elapsed,
                "pseudoElement": event.pseudo,
            });
            self.send_event(Some(event.node), class, event.kind, detail);
        }
    }

    pub fn resized(&mut self) {
        self.moved();
        self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "resized", ()));
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            self.films.is_due = true;
            self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "shown", (visible,)));
        }
    }

    pub fn sweep(&mut self) {
        if self.dom.fresh < SWEEP_AFTER {
            return;
        }

        self.dom.fresh = 0;
        self.update();
        self.with_engine(false, |engine, page| engine.collect(page));
        self.drop_surfaces();
        self.drop_glasses();
        self.drop_films();
        self.drop_frames();
        self.keep_fullscreen_right();
        let kept = |node: &NodeId, page: &Page| page.dom.contains(*node);
        let started = std::mem::take(&mut self.scripting.started);
        self.scripting.started = started.into_iter().filter(|node| kept(node, self)).collect();
        let images = std::mem::take(&mut self.scripting.images);
        self.scripting.images = images.into_iter().filter(|(node, _)| kept(node, self)).collect();
        self.drop_lost_sheets();
    }

    pub fn tidy_scripts(&mut self) {
        if let Some(engine) = &self.scripting.engine {
            engine.tidy();
        }
    }

    pub fn script_request(&mut self, id: u32, request: Option<Request>) {
        let purpose = Purpose::Request(id);
        match request {
            Some(request) => self.send_request(purpose, request),
            None => self.outbox.arrive(self.id, purpose, Err("this address makes no sense".to_string())),
        }
    }

    pub fn request_now(&mut self, request: Option<Request>) -> Reply {
        let answer = request.and_then(|request| match self.local_response(&request.url) {
            Some(result) => result.ok(),
            None => match broker::ask(Question::Fetch { page: self.id, request })?.0 {
                Answer::Fetched(result) => result.ok(),
                _ => None,
            },
        });

        reply(answer)
    }

    pub fn script_response(&mut self, id: u32, response: Option<Response>) {
        self.hear(Inbound::Answer { id, reply: reply(response) });
    }

    pub fn image_settled(&mut self, key: &str, has_loaded: bool) {
        if self.scripting.engine.is_none() && !self.scripting.wanted {
            return;
        }

        let kind = match has_loaded { true => "load", false => "error" };
        let (mut nodes, rest): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.scripting.images).into_iter().partition(|(_, wanted)| wanted == key);
        self.scripting.images = rest;
        let shown = self.dom.descendants(ROOT).filter(|node| {
            let element = self.dom.element(*node);

            element.is_some_and(|element| element.tag() == "img" && element.attr("src").map(str::trim) == Some(key))
        });
        nodes.extend(shown.map(|node| (node, String::new())));
        nodes.sort_by_key(|(node, _)| *node);
        nodes.dedup_by_key(|(node, _)| *node);
        for (node, _) in nodes {
            self.tell(node, kind);
        }
    }

    pub fn cookies(&self) -> String {
        match broker::ask(Question::Cookies { page: self.id }) {
            Some((Answer::Cookies(text), _)) => text,
            _ => String::new(),
        }
    }

    pub fn set_cookie(&self, text: String) {
        broker::send(&FromPage::Cookie { page: self.id, text });
    }

    pub fn travelled(&mut self, at: usize, url: Url) {
        let old = self.url.to_string();
        self.place = at;
        let is_hash = old.split('#').next() == url.as_str().split('#').next() && old != url.as_str();
        self.url = url;
        if is_hash {
            let name = String::from_utf8_lossy(&percent_decode(self.url.fragment().unwrap_or(""))).into_owned();
            self.scroll_to_fragment(&name);
        }

        self.tell_travel(is_hash, old);
    }

    pub(crate) fn tell_travel(&mut self, is_hash: bool, old: String) {
        let arguments = (is_hash, old, self.url.to_string());
        self.with_engine(false, |engine, page| engine.hook::<(), _>(page, "travel", arguments));
    }

    pub fn queue_click(&mut self, node: NodeId) {
        self.scripting.queue.push(Queued::Click(node));
    }

    pub fn queue_submit(&mut self, node: NodeId, submitter: Option<NodeId>) {
        let sending = self.fill_form(node, submitter.filter(|button| self.dom.contains(*button)));
        self.scripting.queue.extend(sending.map(Queued::Send));
    }

    pub fn queue_navigation(&mut self, address: &str, replace: bool) {
        self.scripting.queue.push(Queued::Navigate(address.to_string(), replace));
    }

    pub fn explain(&mut self, node: NodeId, text: String) {
        let [x, y, w, h] = self.client_rect(node)[..] else {
            return;
        };

        let area = Rect::new(x as f32, y as f32, w as f32, h as f32);
        self.scripting.actions.push(Action::Explain { area, text });
    }

    pub fn queue_reload(&mut self) {
        self.scripting.queue.push(Queued::Reload);
    }

    pub fn queue_travel(&mut self, steps: i32) {
        self.scripting.actions.push(Action::Travel(steps));
    }

    pub fn open_tab(&mut self, address: &str) {
        let target = self.join(address).filter(|url| crate::host::may_open(&self.url, url));
        if let Some(url) = target {
            self.scripting.actions.push(Action::Navigate { request: Request::get(url), new_tab: true, replace: false, up: false });
        }
    }

    pub fn copy_text(&self, text: String) {
        self.outbox.tell(FromPage::Copied { page: self.id, text });
    }
}

fn read_refresh(text: &str) -> Option<(Duration, &str)> {
    let text = text.trim();
    let end = text.find([';', ',', ' ']).unwrap_or(text.len());
    let seconds: f32 = text[..end].parse().ok().filter(|seconds| (0.0..1e6).contains(seconds))?;
    let rest = text[end..].trim_start_matches([';', ',', ' ']);
    let is_named = rest.get(..3).is_some_and(|name| name.eq_ignore_ascii_case("url"));
    let address = match is_named {
        true => rest[3..].trim_start().strip_prefix('=').unwrap_or(rest),
        false => rest,
    };

    Some((Duration::from_secs_f32(seconds), address.trim().trim_matches(['"', '\''])))
}

#[cfg(test)]
mod tests {
    use super::read_refresh;
    use std::time::Duration;

    #[test]
    fn refresh_notes_are_read() {
        let read = |text| read_refresh(text).map(|(delay, address)| (delay.as_secs(), address));

        assert_eq!(read("0;URL=/next"), Some((0, "/next")));
        assert_eq!(read("5; url = 'https://a.test/?url=1'"), Some((5, "https://a.test/?url=1")));
        assert_eq!(read("30"), Some((30, "")));
        assert_eq!(read("0.5;/plain"), Some((0, "/plain")));
        assert_eq!(read_refresh("soon"), None::<(Duration, &str)>);
    }
}

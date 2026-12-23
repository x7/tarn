use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use rquickjs::Object;
use tiny_skia::{IntSize, Pixmap};

use crate::canvas::{Canvas, Color, Rect};
use crate::dom::{Element, NodeId, ROOT};
use crate::media::{News, SLOTS};
use crate::messages::{FilmSource, FromPage, KeyPress, Order};
use crate::natives::define;
use crate::page::Page;
use crate::sandbox::Shared;
use crate::script::on_page;
use crate::ui::pen;

const BAR: f32 = 36.0;
const NARROW: f32 = 170.0;
const MOST_FILMS: usize = 8;
const NEARBY: f32 = 400.0;
const UNSEEN_WIDTH: f32 = 960.0;
const JUMP: f64 = 5.0;
const WHITE: Color = [255, 255, 255, 255];
const FAINT: Color = [255, 255, 255, 90];
const SHADE: Color = [20, 20, 22, 205];
const PLAYABLE: [&str; 20] = [
    "video/mp4", "video/webm", "video/ogg", "video/quicktime", "video/x-m4v", "video/mpeg", "video/x-matroska", "audio/mpeg", "audio/mp3",
    "audio/mp4", "audio/aac", "audio/ogg", "audio/webm", "audio/wav", "audio/x-wav", "audio/flac", "audio/x-m4a", "audio/opus",
    "application/vnd.apple.mpegurl", "application/x-mpegurl",
];

pub struct Film {
    is_open: bool,
    is_loaded: bool,
    has_failed: bool,
    is_paused: bool,
    has_ended: bool,
    is_seeking: bool,
    is_moving: bool,
    is_started: bool,
    is_muted: bool,
    is_shared: bool,
    ready: u8,
    choice: usize,
    time: f64,
    since: Instant,
    ahead: f64,
    duration: f64,
    size: (u32, u32),
    rate: f64,
    volume: f32,
    fitted: (u32, u32),
    screen: Option<(Shared, u32, u32)>,
    picture: Option<Rc<Pixmap>>,
    second: u64,
    stream: Option<u32>,
}

#[derive(Default)]
pub struct Films {
    pub list: HashMap<NodeId, Film>,
    grabbed: Option<NodeId>,
    pub had_gesture: bool,
    pub is_due: bool,
    events: Vec<(NodeId, &'static str)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Play,
    Track,
    Mute,
    Fill,
    Picture,
}

struct Bar {
    whole: Rect,
    track: Rect,
    mute: Rect,
    fill: Option<Rect>,
}

impl Film {
    fn new(element: &Element) -> Film {
        Film {
            is_open: false,
            is_loaded: false,
            has_failed: false,
            is_paused: true,
            has_ended: false,
            is_seeking: false,
            is_moving: false,
            is_started: false,
            is_muted: element.has_attr("muted"),
            is_shared: true,
            ready: 0,
            choice: 0,
            time: 0.0,
            since: Instant::now(),
            ahead: 0.0,
            duration: f64::NAN,
            size: (0, 0),
            rate: 1.0,
            volume: 1.0,
            fitted: (0, 0),
            screen: None,
            picture: None,
            second: 0,
            stream: None,
        }
    }

    fn now(&self) -> f64 {
        let passed = match self.is_moving {
            true => self.since.elapsed().as_secs_f64() * self.rate,
            false => 0.0,
        };

        (self.time + passed).min(match self.duration.is_nan() { true => f64::INFINITY, false => self.duration })
    }

    fn set_time(&mut self, time: f64) {
        self.time = time;
        self.since = Instant::now();
    }

    fn loudness(&self) -> f32 {
        match self.is_muted {
            true => 0.0,
            false => self.volume,
        }
    }

    fn part(&self) -> f32 {
        match self.duration.is_finite() && self.duration > 0.0 {
            true => (self.now() / self.duration).clamp(0.0, 1.0) as f32,
            false => 0.0,
        }
    }
}

fn frame_name(node: NodeId) -> String {
    format!("film:{}", node.raw())
}

fn is_film(element: &Element) -> bool {
    matches!(element.tag(), "video" | "audio")
}

pub fn can_play(kind: &str) -> bool {
    let kind = kind.trim().to_ascii_lowercase();
    let name = kind.split(';').next().unwrap_or("").trim();
    let is_odd = ["dvh1", "dvhe", "ec-3", "ac-4"].iter().any(|codec| kind.contains(codec));

    PLAYABLE.contains(&name) && !is_odd
}

fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (whole / 3600, whole / 60 % 60, whole % 60);

    match hours {
        0 => format!("{minutes}:{seconds:02}"),
        _ => format!("{hours}:{minutes:02}:{seconds:02}"),
    }
}

fn times(film: &Film) -> String {
    match film.duration.is_finite() {
        true => format!("{} / {}", clock(film.now()), clock(film.duration)),
        false => clock(film.now()),
    }
}

fn bar_in(area: &Rect, film: &Film) -> Bar {
    let can_fill = film.size.0 > 0 && area.h > BAR * 2.0 && area.w > NARROW;
    let height = BAR.min(area.h);
    let whole = Rect::new(area.x, area.bottom() - height, area.w, height);
    let words = match area.w > NARROW {
        true => 26.0 + times(film).len() as f32 * 6.4,
        false => 0.0,
    };
    let fill = can_fill.then_some(Rect::new(whole.right() - 34.0, whole.y, 34.0, height));
    let end = fill.map_or(whole.right(), |fill| fill.x);
    let mute = Rect::new(end - 34.0, whole.y, 34.0, height);
    let left = whole.x + 36.0 + words;

    Bar { whole, track: Rect::new(left, whole.y, (mute.x - left - 6.0).max(0.0), height), mute, fill }
}

fn part_at(area: &Rect, film: &Film, x: f32, y: f32) -> Option<Part> {
    if !area.contains(x, y) {
        return None;
    }

    let bar = bar_in(area, film);
    if !bar.whole.contains(x, y) {
        return Some(Part::Picture);
    }

    if bar.mute.contains(x, y) {
        return Some(Part::Mute);
    }

    if bar.fill.is_some_and(|fill| fill.contains(x, y)) {
        return Some(Part::Fill);
    }

    match bar.track.grow(4.0).contains(x, y) {
        true => Some(Part::Track),
        false => Some(Part::Play),
    }
}

fn triangle(canvas: &mut Canvas, area: &Rect, color: Color) {
    let steps = area.w.round().max(1.0) as i32;
    for step in 0..steps {
        let shrink = area.h / 2.0 * step as f32 / steps as f32;
        canvas.fill_rounded(&Rect::new(area.x + step as f32, area.y + shrink, 1.0, area.h - shrink * 2.0), [0.0; 4], color);
    }
}

fn speaker(canvas: &mut Canvas, middle: (f32, f32), scale: f32, is_loud: bool) {
    let (x, y) = middle;
    canvas.fill(&Rect::new(x - 7.0 * scale, y - 2.5 * scale, 4.0 * scale, 5.0 * scale).snapped(), WHITE);
    for step in 0..(5.0 * scale) as i32 {
        let half = 2.5 * scale + step as f32;
        canvas.fill(&Rect::new((x - 3.0 * scale).round() + step as f32, y - half, 1.0, half * 2.0), WHITE);
    }

    let color = match is_loud {
        true => WHITE,
        false => FAINT,
    };
    for (left, half) in [(4.0, 2.5), (7.0, 5.0)] {
        let wave = Rect::new(x + left * scale, y - half * scale, 1.5 * scale, half * 2.0 * scale);
        canvas.fill_rounded(&wave, [0.7 * scale; 4], color);
    }
}

fn corners(canvas: &mut Canvas, middle: (f32, f32), scale: f32) {
    for (right, down) in [(false, false), (true, false), (false, true), (true, true)] {
        let edge = |is_far: bool, length: f32| match is_far { true => 7.0 - length, false => -7.0 };
        let long = Rect::new(middle.0 + edge(right, 5.0), middle.1 + edge(down, 2.0), 5.0, 2.0);
        let tall = Rect::new(middle.0 + edge(right, 2.0), middle.1 + edge(down, 5.0), 2.0, 5.0);
        canvas.fill(&long.scaled(scale).snapped(), WHITE);
        canvas.fill(&tall.scaled(scale).snapped(), WHITE);
    }
}

impl Films {
    pub fn is_waiting(&self) -> bool {
        self.is_due || !self.events.is_empty()
    }

    pub fn paint(&self, canvas: &mut Canvas, node: NodeId, element: &Element, device: &Rect, scale: f32, is_hovered: bool) {
        let Some(film) = self.list.get(&node).filter(|_| element.has_attr("controls") && device.w > 60.0 * scale) else {
            return;
        };

        let is_audio = element.tag() == "audio";
        if !is_audio && !film.is_started {
            self.big_button(canvas, device, scale, film.has_failed);
        }

        if !is_audio && !is_hovered && (!film.is_paused || !film.is_started) {
            return;
        }

        let area = device.scaled(1.0 / scale);
        let bar = bar_in(&area, film);
        let radius = match is_audio { true => 6.0 * scale, false => 0.0 };
        canvas.fill_rounded(&bar.whole.scaled(scale).snapped(), [radius; 4], SHADE);
        let middle = bar.whole.y + bar.whole.h / 2.0;
        let button = Rect::new(bar.whole.x + 13.0, middle - 6.0, 11.0, 12.0).scaled(scale).snapped();
        if film.is_paused {
            triangle(canvas, &button, WHITE);
        }

        for left in [0.0, 7.0].into_iter().filter(|_| !film.is_paused) {
            canvas.fill(&Rect::new(button.x + left * scale, button.y, 4.0 * scale, button.h).snapped(), WHITE);
        }

        if area.w > NARROW {
            pen::shape(&times(film), 12.0 * scale, 400).draw(canvas, (bar.whole.x + 36.0) * scale, middle * scale, WHITE);
        }

        let line = Rect::new(bar.track.x, middle - 1.5, bar.track.w, 3.0).scaled(scale);
        let done = Rect::new(line.x, line.y, line.w * film.part(), line.h);
        canvas.fill_rounded(&line, [1.5 * scale; 4], FAINT);
        canvas.fill_rounded(&done, [1.5 * scale; 4], WHITE);
        let knob = Rect::new(done.right() - 5.0 * scale, middle * scale - 5.0 * scale, 10.0 * scale, 10.0 * scale);
        canvas.fill_rounded(&knob, [5.0 * scale; 4], WHITE);
        speaker(canvas, ((bar.mute.x + 16.0) * scale, (middle * scale).round()), scale, film.loudness() > 0.0);
        if let Some(fill) = &bar.fill {
            corners(canvas, (fill.x + 16.0, middle), scale);
        }
    }

    fn big_button(&self, canvas: &mut Canvas, device: &Rect, scale: f32, has_failed: bool) {
        let (x, y) = (device.x + device.w / 2.0, device.y + device.h / 2.0);
        if has_failed {
            let words = pen::shape("This video can't be played", 13.0 * scale, 400);
            let left = x - words.width / 2.0;
            words.draw(canvas, left, y, WHITE);
            return;
        }

        let radius = 28.0 * scale;
        canvas.fill_rounded(&Rect::new(x - radius, y - radius, radius * 2.0, radius * 2.0), [radius; 4], SHADE);
        triangle(canvas, &Rect::new(x - 7.0 * scale, y - 11.0 * scale, 20.0 * scale, 22.0 * scale), WHITE);
    }
}

impl Page {
    pub(crate) fn order(&self, node: NodeId, order: Order) {
        self.outbox.tell(FromPage::Film { page: self.id, film: node.raw(), order });
    }

    fn film(&mut self, node: NodeId) -> Option<&mut Film> {
        let element = self.dom.element(node).filter(|element| is_film(element))?;

        Some(self.films.list.entry(node).or_insert_with(|| Film::new(element)))
    }

    fn film_sources(&self, node: NodeId) -> Vec<String> {
        let source = |element: &Element| element.attr("src").map(str::trim).filter(|text| !text.is_empty()).map(str::to_string);
        let Some(element) = self.dom.element(node) else {
            return Vec::new();
        };

        if let Some(found) = source(element) {
            return vec![found];
        }

        let children = self.dom.descendants(node).filter_map(|child| self.dom.element(child));
        let fits = |element: &&Element| element.tag() == "source" && element.attr("type").is_none_or(can_play);

        children.filter(fits).filter_map(source).collect()
    }

    pub(crate) fn near_view(&self, node: NodeId) -> bool {
        let view = self.viewport();
        let area = Rect::new(0.0, 0.0, view.width, view.height).grow(NEARBY);
        let id = self.layout.as_ref().and_then(|layout| layout.box_for(node));

        id.and_then(|id| self.client_box(id)).is_some_and(|rect| rect.intersects(&area))
    }

    fn make_room(&mut self) -> bool {
        let open: Vec<NodeId> = self.films.list.iter().filter(|(_, film)| film.is_open).map(|(node, _)| *node).collect();
        if open.len() < MOST_FILMS {
            return true;
        }

        let idle = open.into_iter().find(|node| self.films.list[node].is_paused && self.films.list[node].stream.is_none() && !self.near_view(*node));
        if let Some(node) = idle {
            self.close_film(node);
        }

        idle.is_some()
    }

    fn close_film(&mut self, node: NodeId) {
        self.order(node, Order::Close);
        let stream = self.films.list.get_mut(&node).and_then(|film| film.stream.take());
        stream.into_iter().for_each(|stream| self.streams.detach(stream));
        if let Some(film) = self.films.list.get_mut(&node) {
            let time = film.now();
            film.set_time(time);
            film.is_open = false;
            film.is_loaded = false;
            film.is_moving = false;
            film.screen = None;
            film.fitted = (0, 0);
        }
    }

    fn open_film(&mut self, node: NodeId) -> bool {
        let sources = self.film_sources(node);
        let Some(film) = self.film(node) else {
            return false;
        };

        if film.is_open || film.has_failed {
            return film.is_open;
        }

        let Some(address) = sources.get(film.choice) else {
            film.has_failed = film.choice > 0;
            return false;
        };

        if !self.make_room() {
            return false;
        }

        let Some(url) = self.join(address) else {
            return false;
        };

        let stream = self.streams.at(url.as_str());
        let bytes = match url.scheme() {
            "blob" => self.blobs.get(url.as_str()).map(|(_, bytes)| bytes.clone()),
            "data" => crate::net::data_url(&url).ok().map(|response| response.body),
            _ => None,
        };
        let source = match stream {
            Some(_) => FilmSource::Stream,
            None => bytes.map_or(FilmSource::Address(url), FilmSource::Bytes),
        };
        self.order(node, Order::Open(source));
        stream.into_iter().for_each(|stream| self.streams.attach(stream, node));
        let repeats = self.dom.element(node).is_some_and(|element| element.has_attr("loop"));
        let film = &mut self.films.list.get_mut(&node).expect("a known film");
        film.is_open = true;
        film.stream = stream;
        let (time, volume, rate, is_paused) = (film.time, film.loudness(), film.rate, film.is_paused);
        self.order(node, Order::Volume(volume));
        self.order(node, Order::Repeat(repeats));
        if rate != 1.0 {
            self.order(node, Order::Rate(rate));
        }

        if time > 0.0 {
            self.order(node, Order::Seek(time));
        }

        if !is_paused {
            self.order(node, Order::Play);
        }

        self.film_event(node, "loadstart");

        true
    }

    pub fn reload_film(&mut self, node: NodeId) {
        self.close_film(node);
        let before = self.films.list.remove(&node);
        let is_stream = self.film_sources(node).first().is_some_and(|address| self.streams.at(address).is_some());
        let is_lazy = !is_stream && self.dom.element(node).is_none_or(|element| element.attr("preload") == Some("none"));
        let film = self.film(node);
        let is_known = film.is_some();
        if let (Some(film), Some(before)) = (film, before) {
            (film.is_muted, film.volume, film.rate) = (before.is_muted, before.volume, before.rate);
        }

        if is_known && !is_lazy {
            self.open_film(node);
        }

        self.needs_paint = true;
    }

    fn may_start(&self, node: NodeId) -> bool {
        self.films.had_gesture || self.films.list.get(&node).is_some_and(|film| film.loudness() == 0.0)
    }

    pub fn play_film(&mut self, node: NodeId) {
        let Some(film) = self.film(node).filter(|film| film.is_paused) else {
            return;
        };

        let (is_over, is_ready) = (film.has_ended, film.ready > 2);
        film.is_paused = false;
        film.has_ended = false;
        film.is_started = true;
        self.film_event(node, "play");
        if is_over {
            self.seek_film(node, 0.0);
        }

        if !self.open_film(node) {
            return;
        }

        self.order(node, Order::Play);
        if !is_ready {
            self.film_event(node, "waiting");
        }

        self.needs_paint = true;
    }

    pub fn pause_film(&mut self, node: NodeId) {
        let Some(film) = self.film(node).filter(|film| !film.is_paused) else {
            return;
        };

        let time = film.now();
        film.set_time(time);
        film.is_moving = false;
        film.is_paused = true;
        self.order(node, Order::Pause);
        self.film_event(node, "timeupdate");
        self.film_event(node, "pause");
        self.needs_paint = true;
    }

    fn seek_film(&mut self, node: NodeId, to: f64) {
        let Some(film) = self.film(node) else {
            return;
        };

        let end = match film.duration.is_nan() { true => f64::INFINITY, false => film.duration };
        film.set_time(to.clamp(0.0, end));
        film.is_seeking = film.is_open;
        film.is_moving = false;
        film.has_ended = false;
        film.is_started = true;
        let (time, is_open) = (film.time, film.is_open);
        if is_open {
            self.order(node, Order::Seek(time));
            self.film_event(node, "seeking");
        }

        self.needs_paint = true;
    }

    fn set_loudness(&mut self, node: NodeId, volume: f32, is_muted: bool) {
        let Some(film) = self.film(node) else {
            return;
        };

        if film.volume == volume && film.is_muted == is_muted {
            return;
        }

        film.volume = volume;
        film.is_muted = is_muted;
        let volume = film.loudness();
        self.order(node, Order::Volume(volume));
        self.film_event(node, "volumechange");
        self.needs_paint = true;
    }

    fn film_event(&mut self, node: NodeId, kind: &'static str) {
        self.films.events.push((node, kind));
    }

    pub fn report_films(&mut self) {
        if std::mem::take(&mut self.films.is_due) && self.layout.is_some() {
            self.tend_films();
            self.tend_frames();
        }

        self.report_streams();
        for (node, kind) in std::mem::take(&mut self.films.events) {
            if self.dom.contains(node) {
                self.tell(node, kind);
            }
        }
    }

    fn tend_films(&mut self) {
        let nodes: Vec<NodeId> = self.dom.whole(ROOT).into_iter().filter(|node| self.dom.element(*node).is_some_and(is_film)).collect();
        for node in nodes {
            self.tend_film(node);
        }
    }

    fn tend_film(&mut self, node: NodeId) {
        let is_near = self.near_view(node);
        let Some(element) = self.dom.element(node) else {
            return;
        };

        let (is_lazy, starts) = (element.attr("preload") == Some("none"), element.has_attr("autoplay"));
        let Some(film) = self.film(node) else {
            return;
        };

        let wants_start = starts && !film.is_started && film.is_paused;
        if !film.is_open && is_near && (!is_lazy || wants_start) {
            self.open_film(node);
        }

        if wants_start && is_near && self.may_start(node) {
            self.play_film(node);
        }

        self.fit_film(node);
    }

    fn fit_film(&mut self, node: NodeId) {
        let is_visible = self.visible;
        let area = self.film_area(node).filter(|_| is_visible);
        let scale = self.viewport().scale;
        let Some(film) = self.films.list.get_mut(&node).filter(|film| film.is_loaded && film.size.0 > 0) else {
            return;
        };

        let (width, height) = (film.size.0 as f32, film.size.1 as f32);
        let ratio = match area {
            Some(area) => (area.w * scale / width).max(area.h * scale / height).min(1.0),
            None if is_visible => (UNSEEN_WIDTH / width).min(1.0),
            None => 0.0,
        };
        let wanted = ((width * ratio).round() as u32, (height * ratio).round() as u32);
        if film.fitted != wanted {
            film.fitted = wanted;
            self.order(node, Order::Fit { width: wanted.0, height: wanted.1 });
        }
    }

    pub(crate) fn film_time(&self, node: NodeId) -> f64 {
        self.films.list.get(&node).map_or(0.0, Film::now)
    }

    pub(crate) fn film_lasts(&mut self, node: NodeId, duration: f64) {
        if let Some(film) = self.films.list.get_mut(&node) {
            film.duration = duration;
            self.needs_paint = true;
            self.film_event(node, "durationchange");
        }
    }

    fn film_ranges(&self, node: NodeId) -> Vec<(f64, f64)> {
        let Some(film) = self.films.list.get(&node) else {
            return Vec::new();
        };

        match film.stream {
            Some(stream) => self.streams.ranges(stream),
            None if film.ready > 0 => vec![(0.0, (film.now() + film.ahead).min(film.duration))],
            None => Vec::new(),
        }
    }

    fn film_area(&self, node: NodeId) -> Option<Rect> {
        let id = self.layout.as_ref()?.box_for(node)?;

        self.client_box(id)
    }

    pub fn film_screen(&mut self, name: u32, width: u32, height: u32, file: Option<std::os::fd::OwnedFd>) {
        let film = NodeId::from_raw(name).and_then(|node| self.films.list.get_mut(&node));
        let size = (width * height) as usize * 4 * SLOTS;
        if let Some(film) = film {
            film.screen = file.and_then(|file| Shared::map(&file, size).ok()).map(|shared| (shared, width, height));
        }
    }

    pub fn film_news(&mut self, name: u32, news: News) {
        let Some(node) = NodeId::from_raw(name).filter(|node| self.films.list.contains_key(node)) else {
            return;
        };

        let film = self.films.list.get_mut(&node).expect("a known film");
        match news {
            News::Ready { width, height, duration, is_open, .. } => {
                film.duration = film.stream.and_then(|stream| self.streams.length(stream)).unwrap_or(duration);
                film.size = (width, height);
                film.is_loaded = true;
                film.is_shared = is_open;
                film.ready = film.ready.max(1);
                self.damage_film(node);
                self.fit_film(node);
                ["durationchange", "loadedmetadata"].iter().for_each(|kind| self.film_event(node, kind));
            }
            News::Size { width, height } => {
                film.size = (width, height);
                self.damage_film(node);
                self.fit_film(node);
                self.film_event(node, "resize");
            }
            News::Frame { slot, width, height } => {
                film.take_frame(slot, width, height);
                self.needs_paint = true;
            }
            News::Place { time, moving, ahead, enough } => self.film_place(node, time, moving, ahead, enough),
            News::Seeked(time) => {
                film.is_seeking = false;
                film.set_time(time);
                self.film_event(node, "timeupdate");
                self.film_event(node, "seeked");
            }
            News::Ended => {
                film.is_moving = false;
                film.is_paused = true;
                film.has_ended = true;
                if !film.duration.is_finite() {
                    film.duration = film.time;
                }

                film.set_time(film.duration);
                self.needs_paint = true;
                ["timeupdate", "pause", "ended"].iter().for_each(|kind| self.film_event(node, kind));
            }
            News::Failed => self.film_failed(node),
        }
    }

    fn damage_film(&mut self, node: NodeId) {
        self.damage = crate::style::Damage::Relayout;
        self.needs_paint = true;
        self.image_settled(&frame_name(node), true);
    }

    fn film_place(&mut self, node: NodeId, time: f64, is_moving: bool, ahead: f64, has_enough: bool) {
        let film = self.films.list.get_mut(&node).expect("a known film");
        let (was_moving, was_ready) = (film.is_moving, film.ready);
        film.set_time(time);
        film.is_moving = is_moving && !film.is_paused;
        film.ahead = ahead;
        film.ready = match has_enough || is_moving {
            true => 4,
            false => film.ready.min(2),
        };
        let mut events = Vec::new();
        if was_ready < 2 && film.ready == 4 {
            events.push("loadeddata");
        }

        if was_ready < 3 && film.ready == 4 {
            events.extend(["canplay", "canplaythrough"]);
        }

        if !film.is_paused && was_moving != film.is_moving {
            events.push(match film.is_moving {
                true => "playing",
                false => "waiting",
            });
        }

        if film.is_moving {
            events.extend(["timeupdate", "progress"]);
        }

        let second = time as u64;
        let is_plain = self.dom.element(node).is_some_and(|element| element.has_attr("controls"));
        self.needs_paint |= is_plain && film.second != second;
        film.second = second;
        events.into_iter().for_each(|kind| self.film_event(node, kind));
    }

    fn film_failed(&mut self, node: NodeId) {
        let count = self.film_sources(node).len();
        self.order(node, Order::Close);
        let film = self.films.list.get_mut(&node).expect("a known film");
        film.is_open = false;
        film.is_moving = false;
        film.choice += 1;
        if film.ready == 0 && film.choice < count {
            self.open_film(node);
            return;
        }

        film.has_failed = true;
        film.is_paused = true;
        self.needs_paint = true;
        self.film_event(node, "error");
    }

    pub(crate) fn film_frame(&self, node: NodeId) -> Option<(Rc<Pixmap>, bool)> {
        let film = self.films.list.get(&node)?;

        film.picture.clone().map(|picture| (picture, !film.is_shared))
    }

    pub(crate) fn size_films(&mut self) {
        let films: Vec<NodeId> = self.dom.descendants(ROOT).filter(|node| self.dom.node(*node).tag() == "video").collect();
        for node in films {
            let has_poster = self.dom.element(node).is_some_and(|element| element.has_attr("poster"));
            let film = self.films.list.get(&node);
            let size = film.map(|film| film.size).filter(|size| size.0 > 0);
            let is_shown = film.is_some_and(|film| film.is_started && film.picture.is_some());
            let name = frame_name(node);
            match has_poster && !is_shown {
                true => self.images.drop_frame(&name),
                false => self.images.set_frame_size(&name, size.map_or((300.0, 150.0), |size| (size.0 as f32, size.1 as f32))),
            }
        }
    }

    pub(crate) fn show_films(&mut self) {
        for (node, film) in &self.films.list {
            if let Some(picture) = &film.picture {
                self.images.show(&frame_name(*node), picture.clone());
            }
        }
    }

    pub(crate) fn drop_films(&mut self) {
        let gone: Vec<NodeId> = self.films.list.keys().copied().filter(|node| !self.dom.contains(*node)).collect();
        for node in gone {
            self.close_film(node);
            self.films.list.remove(&node);
        }
    }

    pub fn rest_films(&mut self) {
        let idle: Vec<NodeId> = self.films.list.iter().filter(|(_, film)| film.is_open && film.is_paused && film.stream.is_none()).map(|(node, _)| *node).collect();
        idle.into_iter().for_each(|node| self.close_film(node));
    }

    fn film_at(&self, x: f32, y: f32) -> Option<(NodeId, Part)> {
        let node = self.element_under(x, y)?;
        let film = self.films.list.get(&node).filter(|_| self.dom.element(node).is_some_and(|element| element.has_attr("controls")))?;

        part_at(&self.film_area(node)?, film, x, y).map(|part| (node, part))
    }

    pub fn press_film(&mut self, x: f32, y: f32, clicks: u32) -> bool {
        let Some((node, part)) = self.film_at(x, y) else {
            return false;
        };

        if part == Part::Fill || part == Part::Picture && clicks == 2 {
            self.toggle_fullscreen(node);
        }

        match part {
            Part::Fill => {}
            Part::Play | Part::Picture => self.toggle_film(node),
            Part::Track => {
                self.films.grabbed = Some(node);
                self.drag_film(x);
            }
            Part::Mute => {
                let film = &self.films.list[&node];
                let (volume, is_muted) = (film.volume, film.is_muted);
                self.set_loudness(node, volume, !is_muted);
            }
        }

        true
    }

    fn toggle_film(&mut self, node: NodeId) {
        match self.films.list.get(&node).is_some_and(|film| film.is_paused) {
            true => self.play_film(node),
            false => self.pause_film(node),
        }
    }

    pub fn drag_film(&mut self, x: f32) -> bool {
        let Some(node) = self.films.grabbed else {
            return false;
        };

        let (Some(area), Some(film)) = (self.film_area(node), self.films.list.get(&node)) else {
            return false;
        };

        let track = bar_in(&area, film).track;
        let part = ((x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0) as f64;
        if film.duration.is_finite() {
            let to = part * film.duration;
            self.seek_film(node, to);
        }

        true
    }

    pub fn let_go_of_film(&mut self) {
        self.films.grabbed = None;
    }

    pub fn film_key(&mut self, press: &KeyPress) -> bool {
        let has_controls = |node: &NodeId| self.dom.element(*node).is_some_and(|element| is_film(element) && element.has_attr("controls"));
        let Some(node) = self.focused().filter(has_controls) else {
            return false;
        };

        let time = self.films.list.get(&node).map_or(0.0, Film::now);
        match press.key.as_str() {
            " " => self.toggle_film(node),
            "ArrowLeft" => self.seek_film(node, time - JUMP),
            "ArrowRight" => self.seek_film(node, time + JUMP),
            _ => return false,
        }

        true
    }
}

impl Film {
    fn take_frame(&mut self, slot: usize, width: u32, height: u32) {
        let Some((shared, wide, high)) = self.screen.as_ref().filter(|_| slot < SLOTS) else {
            return;
        };

        if (*wide, *high) != (width, height) {
            return;
        }

        let bytes = (width * height) as usize * 4;
        let place = unsafe { shared.bytes().add(slot * bytes) };
        let is_same = |picture: &Rc<Pixmap>| picture.width() == width && picture.height() == height;
        let mut picture = self.picture.take().filter(is_same).and_then(|picture| Rc::try_unwrap(picture).ok());
        if picture.is_none() {
            picture = IntSize::from_wh(width, height).and_then(|size| Pixmap::from_vec(vec![0; bytes], size));
        }

        if let Some(picture) = &mut picture {
            unsafe { std::ptr::copy_nonoverlapping(place, picture.data_mut().as_mut_ptr(), bytes) };
        }

        self.picture = picture.map(Rc::new);
    }
}

fn state(id: u32) -> Vec<f64> {
    on_page(|page| {
        let Some(film) = NodeId::from_raw(id).and_then(|node| page.film(node)) else {
            return Vec::new();
        };

        let flags = [film.is_paused, film.has_ended, film.is_seeking, film.is_muted, film.has_failed, film.is_open].map(|flag| flag as u8 as f64);
        let numbers =
            [film.now(), film.duration, film.size.0 as f64, film.size.1 as f64, film.ready as f64, film.rate, film.volume as f64, film.ahead];

        [&flags[..], &numbers[..]].concat()
    })
}

fn command(id: u32, name: String, value: f64) -> bool {
    on_page(|page| {
        let Some(node) = NodeId::from_raw(id) else {
            return false;
        };

        if page.film(node).is_none() {
            return false;
        }

        let film = &page.films.list[&node];
        let (volume, is_muted) = (film.volume, film.is_muted);
        match name.as_str() {
            "play" if !page.may_start(node) => return false,
            "play" => page.play_film(node),
            "pause" => page.pause_film(node),
            "load" => page.reload_film(node),
            "seek" => page.seek_film(node, value),
            "volume" => page.set_loudness(node, value as f32, is_muted),
            "mute" => page.set_loudness(node, volume, value != 0.0),
            "loop" => page.order(node, Order::Repeat(value != 0.0)),
            "rate" => {
                let film = page.films.list.get_mut(&node).expect("a known film");
                let time = film.now();
                film.set_time(time);
                film.rate = value.clamp(0.1, 8.0);
                page.order(node, Order::Rate(value));
                page.film_event(node, "ratechange");
            }
            _ => {}
        }

        true
    })
}

pub fn define_films(native: &Object) {
    define(native, "filmState", state);
    define(native, "filmRanges", |id: u32| {
        on_page(|page| crate::streams::flat(NodeId::from_raw(id).map(|node| page.film_ranges(node)).unwrap_or_default()))
    });
    define(native, "filmDo", command);
    define(native, "canPlay", |kind: String| can_play(&kind));
}

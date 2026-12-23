use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use crate::bell::Bell;
use crate::broker::{self, DecodeJob, Decoded, Job, Outbox};
use crate::canvas::{Canvas, Rect};
use crate::images;
use crate::memory::{give_back, measured};
use crate::messages::{FromPage, Input, Opening, Probe, Status, ToPage};
use crate::page::Page;
use crate::realms;
use crate::surface::Surface;
use crate::wire::Wire;
use crate::workers::{self, Arrival, Inbound};

const DECODER_STACK: usize = 1024 * 1024;
const IDLE: Duration = Duration::from_secs(60);
const HIDDEN_STEP: Duration = Duration::from_secs(1);
const TIDY_EVERY: Duration = Duration::from_secs(3);
const RESTS_PER_EFFORT: u32 = 3;
const LONGEST_REST: Duration = Duration::from_millis(300);
const OPENING_TIME: Duration = Duration::from_secs(20);
const SEED_LIMIT: usize = 80;

struct View {
    page: Box<Page>,
    surface: Option<Surface>,
    free: bool,
    sent: Status,
    last_timers: Instant,
    effort: Duration,
    rest_until: Instant,
}

struct Decoder {
    jobs: Option<Sender<DecodeJob>>,
    results: Receiver<Decoded>,
    out: Sender<Decoded>,
    bell: Bell,
}

struct Renderer {
    views: BTreeMap<u64, View>,
    outbox: Outbox,
    decoder: Decoder,
    arrivals: Receiver<Arrival>,
    last_tidy: Instant,
    untidy: bool,
    again: bool,
}

impl Decoder {
    fn new() -> Decoder {
        let (out, results) = channel();

        Decoder { jobs: None, results, out, bell: Bell::new() }
    }

    fn start(&self) -> Sender<DecodeJob> {
        let (jobs, queue) = channel::<DecodeJob>();
        let (out, bell) = (self.out.clone(), self.bell.clone());
        let work = move || {
            for job in queue {
                let image = images::decode(&job.bytes, job.width, job.height);
                let done = Decoded { page: job.page, url: job.url, width: job.width, height: job.height, image };
                if out.send(done).is_err() {
                    return;
                }

                bell.ring();
            }
        };
        std::thread::Builder::new().stack_size(DECODER_STACK).spawn(work).expect("a decoder thread");

        jobs
    }

    fn send(&mut self, job: DecodeJob) {
        if self.jobs.is_none() {
            self.jobs = Some(self.start());
        }

        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(job);
        }
    }

}

fn on_page<R>(page: &mut Page, run: impl FnOnce(&mut Page) -> R) -> R {
    let bytes = page.bytes.clone();
    crate::fonts::with(|fonts| fonts.enter(page.id()));

    measured(&bytes, || run(page))
}

fn describe(page: &Page) -> Status {
    let text = page.selected_text();
    let seed = match text.len() < SEED_LIMIT && !text.contains('\n') {
        true => text.clone(),
        false => String::new(),
    };
    let view = page.viewport();

    Status {
        url: Some(page.url.clone()),
        title: page.title.clone(),
        scroll: page.scroll,
        size: page.page_size(),
        view: (view.width, view.height),
        pointer: page.pointer,
        link: page.hovered_link(),
        image: page.hovered_image(),
        hint: page.hovered_title().map(str::to_string),
        over: page.frames.over(),
        inside: page.frames.focused(),
        loading: page.is_loading() || page.images.is_decoding(),
        ready: page.is_ready(),
        progress: page.progress(),
        editing: page.is_editing(),
        edited: page.edited,
        selected: !text.is_empty(),
        seed,
        matches: page.find_status(),
        memory: page.memory(),
        scripts: page.heap_bytes(),
    }
}

impl View {
    fn new(id: u64, opening: Opening, outbox: Outbox) -> View {
        let bytes = std::cell::Cell::new(opening.response.body.capacity() as isize);
        let page = measured(&bytes, || Page::new(id, opening, outbox));
        page.bytes.set(bytes.get());

        View::around(page)
    }

    fn around(page: Box<Page>) -> View {
        let now = Instant::now();

        View { page, surface: None, free: false, sent: Status::default(), last_timers: now, effort: Duration::ZERO, rest_until: now }
    }

    fn timer_due(&self) -> Option<Instant> {
        let timer = self.page.next_timer();
        if self.surface.is_none() && !self.page.is_held_open() {
            return timer.map(|due| due.max(self.last_timers + HIDDEN_STEP));
        }

        let frame = self.page.next_frame().map(|due| due.max(self.rest_until));
        let rest = self.is_resting().then_some(self.rest_until);

        timer.into_iter().chain(frame).chain(rest).min()
    }

    fn is_resting(&self) -> bool {
        self.rest_until > Instant::now()
    }

    fn rest(&mut self) {
        let effort = std::mem::take(&mut self.effort);
        self.rest_until = match self.page.is_loading() && self.page.opened.elapsed() < OPENING_TIME {
            true => Instant::now() + (effort * RESTS_PER_EFFORT).min(LONGEST_REST),
            false => Instant::now(),
        };
    }

    fn work(&mut self) {
        if self.timer_due().is_some_and(|due| due <= Instant::now()) {
            self.last_timers = Instant::now();
            on_page(&mut self.page, Page::run_timers);
        }

        on_page(&mut self.page, Page::settle_queue);
        on_page(&mut self.page, Page::report_images);
        on_page(&mut self.page, Page::report_slots);
        on_page(&mut self.page, Page::report_films);
        if self.surface.is_none() && self.page.is_framed() {
            on_page(&mut self.page, Page::settle);
        }

        if self.surface.is_none() || self.is_resting() {
            return;
        }

        let start = Instant::now();
        on_page(&mut self.page, Page::update);
        if self.page.next_frame().is_some_and(|due| due <= Instant::now()) {
            on_page(&mut self.page, Page::run_frame);
            on_page(&mut self.page, Page::update);
        }

        on_page(&mut self.page, Page::settle);
        self.effort += start.elapsed();
    }

    fn paint(&mut self) -> bool {
        if self.is_resting() {
            return false;
        }

        let start = Instant::now();
        let Some(surface) = self.surface.as_mut().filter(|_| self.free && self.page.needs_paint) else {
            return false;
        };

        let (width, height) = (surface.width, surface.height);
        let area = Rect::new(0.0, 0.0, width as f32, height as f32);
        surface.paint(|pixels| {
            if self.page.is_framed() {
                pixels.fill(0);
            }

            let mut canvas = Canvas::new(pixels, width, height);
            on_page(&mut self.page, |page| page.paint(&mut canvas, area));
        });
        self.free = false;
        self.effort += start.elapsed();
        self.rest();

        true
    }

    fn input(&mut self, input: Input, outbox: &Outbox) {
        let id = self.page.id;
        let is_edit = matches!(input, Input::Insert(_) | Input::SelectAll | Input::Copy | Input::Cut);
        let input = match is_edit {
            true => self.page.pass_to_frame(input),
            false => Some(input),
        };
        let Some(input) = input else {
            return;
        };

        self.rest_until = Instant::now();
        on_page(&mut self.page, |page| match input {
            Input::Hover(x, y) => page.hover(x, y),
            Input::Leave => page.leave(),
            Input::Press { x, y, clicks, extend, button } => page.press(x, y, clicks, extend, button),
            Input::Release { x, y, new_tab } => page.release(x, y, new_tab),
            Input::Wheel { x, y, dx, dy } => page.wheel(x, y, dx, dy),
            Input::ScrollTo(x, y) => page.scroll_to(x, y),
            Input::Key(press) => {
                if !page.key(&press) {
                    outbox.tell(FromPage::Unhandled { page: id, key: press });
                }
            }
            Input::KeyUp(press) => page.key_up(&press),
            Input::Insert(text) => page.insert_text(&text),
            Input::Blur => page.blur(),
            Input::SelectAll => page.select_all(),
            Input::Copy => outbox.tell(FromPage::Copied { page: id, text: page.selected_text() }),
            Input::Cut => outbox.tell(FromPage::Copied { page: id, text: page.cut() }),
            Input::Choose(node, index) => page.choose(node, index),
            Input::Find(query) => page.find(&query),
            Input::FindNext(backwards) => page.find_next(backwards),
            Input::Fit(viewport) => page.set_viewport(viewport),
            Input::Freeze => page.freeze(),
            Input::ImageLimit(limit) => page.image_limit = limit,
            Input::Caret(on) => {
                page.hide_caret = !on;
                page.needs_paint = true;
            }
            Input::Travel { at, url } => page.travelled(at, url),
            Input::Fullscreen(on) => page.fullscreen_changed(on),
        });
    }
}

impl Renderer {
    fn take_newborn(&mut self) {
        for page in realms::newborn() {
            self.views.insert(page.id, View::around(page));
        }
    }

    fn handle(&mut self, message: ToPage, files: Vec<OwnedFd>) {
        self.take_newborn();
        match message {
            ToPage::Open { page, opening } => {
                let mut view = View::new(page, *opening, self.outbox.clone());
                if view.page.is_entered() {
                    on_page(&mut view.page, Page::start_engine);
                }

                self.views.insert(page, view);
            }
            ToPage::Close { page } => {
                if let Some(mut view) = self.views.remove(&page) {
                    on_page(&mut view.page, Page::farewell);
                }

                crate::fonts::with(|fonts| fonts.leave(page));
                self.untidy = true;
            }
            ToPage::Input { page, input } => {
                self.untidy |= matches!(input, Input::Freeze);
                if let Some(view) = self.views.get_mut(&page) {
                    view.input(input, &self.outbox);
                }
            }
            ToPage::Surface { page, width, height } => {
                let mapped = files.first().and_then(|file| Surface::map(file, width, height).ok());
                if let (Some(view), Some(surface)) = (self.views.get_mut(&page), mapped) {
                    view.surface = Some(surface);
                    view.free = true;
                    view.page.needs_paint = true;
                    on_page(&mut view.page, |page| page.set_visible(true));
                }
            }
            ToPage::Hide { page } => {
                if let Some(view) = self.views.get_mut(&page) {
                    view.surface = None;
                    on_page(&mut view.page, |page| page.set_visible(false));
                }
            }
            ToPage::Shown { page } => {
                if let Some(view) = self.views.get_mut(&page) {
                    view.free = true;
                }
            }
            ToPage::Fetched { page, purpose, result } => self.outbox.arrive(page, purpose, result),
            ToPage::Film { page, film, news } => {
                if let Some(view) = self.views.get_mut(&page) {
                    on_page(&mut view.page, |page| page.film_news(film, news));
                }
            }
            ToPage::Screen { page, film, width, height } => {
                if let Some(view) = self.views.get_mut(&page) {
                    view.page.film_screen(film, width, height, files.into_iter().next());
                }
            }
            ToPage::Frame { page, frame, news } => {
                if let Some(view) = self.views.get_mut(&page) {
                    on_page(&mut view.page, |page| page.frame_news(frame, news, files.into_iter().next()));
                }
            }
            ToPage::Post { page, data, origin } => {
                if let Some(view) = self.views.get_mut(&page) {
                    on_page(&mut view.page, |page| page.posted(0, data, origin));
                }
            }
            ToPage::Socket { page, caller, news } => self.pass(page, caller.worker, Inbound::Socket { id: caller.id, news }),
            ToPage::Data { page, caller, news } => self.pass(page, caller.worker, Inbound::Data { id: caller.id, news }),
            ToPage::Compiled { page, caller, result } => {
                let result = workers::delivered(result, files);
                self.pass(page, caller.worker, Inbound::Compiled { id: caller.id, result });
            }
            ToPage::Service { page, id, news } => {
                if let Some(view) = self.views.get_mut(&page) {
                    on_page(&mut view.page, |page| page.service_news(id, news));
                }
            }
            ToPage::Probe { page, probe } => self.probe(page, probe),
            ToPage::Answer(_) => {}
        }
    }

    fn pass(&mut self, page: u64, worker: u32, inbound: Inbound) {
        if let Some(view) = self.views.get_mut(&page) {
            on_page(&mut view.page, |page| page.receive(worker, inbound));
        }
    }

    fn probe(&mut self, id: u64, probe: Probe) {
        let Some(view) = self.views.get_mut(&id) else {
            return;
        };

        match probe {
            Probe::Run(source) => on_page(&mut view.page, |page| page.run_source(&source)),
            Probe::Boxes => self.outbox.tell(FromPage::Probed { page: id, text: view.page.describe_boxes() }),
        }
    }

    fn run_jobs(&mut self) {
        while let Some(job) = self.outbox.take() {
            match job {
                Job::Tell(message) => broker::send(&message),
                Job::Decode(job) => self.decoder.send(job),
                Job::Cast { page, name, parcel } => {
                    self.again = true;
                    for view in self.views.values_mut().filter(|view| view.page.id != page) {
                        on_page(&mut view.page, |page| page.hear_cast(&name, &parcel));
                    }
                }
                Job::Arrived { page, purpose, result } => {
                    self.again = true;
                    if let Some(view) = self.views.get_mut(&page) {
                        on_page(&mut view.page, |page| page.fetched(purpose, result));
                    }
                }
            }
        }
    }

    fn collect_images(&mut self) {
        self.decoder.bell.quiet();
        while let Ok(done) = self.decoder.results.try_recv() {
            if let Some(view) = self.views.get_mut(&done.page) {
                on_page(&mut view.page, |page| page.decoded(&done.url, done.width, done.height, done.image));
            }
        }
    }

    fn hear_workers(&mut self) {
        while let Ok(Arrival { page, worker, errand }) = self.arrivals.try_recv() {
            if let Some(view) = self.views.get_mut(&page) {
                on_page(&mut view.page, |page| page.worker_said(worker, errand));
            }
        }
    }

    fn settle(&mut self) {
        self.run_jobs();
        self.take_newborn();
        self.again = false;
        for view in self.views.values_mut() {
            view.work();
        }

        self.run_jobs();
        for (id, view) in &mut self.views {
            for action in view.page.take_actions() {
                broker::send(&FromPage::Act { page: *id, action });
            }

            if let Some(icon) = view.page.icon.take() {
                broker::send(&FromPage::Icon { page: *id, side: icon.width(), pixels: icon.data().to_vec() });
            }

            let painted = view.paint();
            let status = describe(&view.page);
            if status != view.sent {
                self.untidy |= view.sent.loading && !status.loading;
                view.sent = status.clone();
                broker::send(&FromPage::Status { page: *id, status: Box::new(status) });
            }

            if let Some(surface) = view.surface.as_ref().filter(|_| painted) {
                broker::send(&FromPage::Painted { page: *id, width: surface.width, height: surface.height });
            }
        }

        for view in self.views.values_mut() {
            on_page(&mut view.page, Page::sweep);
        }

        self.run_jobs();
        self.take_newborn();
        if self.untidy && self.last_tidy.elapsed() > TIDY_EVERY {
            self.untidy = false;
            self.last_tidy = Instant::now();
            for view in self.views.values_mut() {
                on_page(&mut view.page, Page::tidy_scripts);
            }

            crate::fonts::with(|fonts| fonts.trim());
            give_back();
        }
    }

    fn patience(&self) -> i32 {
        if self.again {
            return 0;
        }

        let now = Instant::now();
        if self.views.values().any(|view| view.page.films.is_waiting() || !view.page.streams.news.is_empty()) {
            return 0;
        }

        let wants_frame = |view: &View| view.surface.is_some() && view.free && view.page.needs_paint && !view.is_resting();
        if self.views.values().any(wants_frame) {
            return 0;
        }

        let tidy = self.untidy.then_some(self.last_tidy + TIDY_EVERY);
        let due = self.views.values().filter_map(View::timer_due).chain(tidy).min().unwrap_or(now + IDLE);

        due.saturating_duration_since(now).min(IDLE).as_micros().div_ceil(1000) as i32
    }
}

pub fn prepare() {
    crate::script::prepare();
}

pub fn run(wire: Wire) {
    broker::connect(wire);
    broker::send(&FromPage::Hello);
    let decoder = Decoder::new();
    let arrivals = workers::open_office(decoder.bell.clone());
    let mut renderer = Renderer {
        views: BTreeMap::new(),
        outbox: Outbox::default(),
        decoder,
        arrivals,
        last_tidy: Instant::now(),
        untidy: false,
        again: false,
    };
    loop {
        broker::wait_for_message(renderer.decoder.bell.raw(), renderer.patience());
        while let Some((message, files)) = broker::next_message() {
            renderer.handle(message, files);
        }

        renderer.collect_images();
        renderer.hear_workers();
        renderer.settle();
    }
}

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use url::Url;

use crate::embeds::Keeper;
use crate::host::{Event, Host};
use crate::messages::{Action, FromPage, Input, KeyPress, Opening, Probe, SPARE_IDS};
use crate::net::{self, Request, Response};
use crate::remote::RemotePage;
use crate::sandbox::Zygote;
use crate::style::Viewport;

const STEP: Duration = Duration::from_millis(100);
const CALM: Duration = Duration::from_millis(400);
const RESTLESS: Duration = Duration::from_secs(3);
const PATIENCE: Duration = Duration::from_secs(40);

fn option(arguments: &[String], name: &str, fallback: f32) -> f32 {
    text_option(arguments, name).and_then(|value| value.parse().ok()).unwrap_or(fallback)
}

fn text_option<'a>(arguments: &'a [String], name: &str) -> Option<&'a String> {
    let at = arguments.iter().position(|argument| argument == name);

    at.and_then(|at| arguments.get(at + 1))
}

fn type_text(page: &RemotePage, text: &str) {
    for ch in text.chars() {
        let press = KeyPress { key: ch.to_string(), text: Some(ch.to_string()), ..KeyPress::default() };
        page.input(Input::Key(press.clone()));
        page.input(Input::KeyUp(press));
    }
}

fn take_step(page: &RemotePage, step: &str) -> Duration {
    let (name, rest) = step.trim().split_once(' ').unwrap_or((step.trim(), ""));
    let numbers: Vec<f32> = rest.split_whitespace().filter_map(|word| word.parse().ok()).collect();
    let at = |index: usize| numbers.get(index).copied().unwrap_or(0.0);
    match name {
        "wait" => return Duration::from_secs_f32(at(0)),
        "run" => page.probe(Probe::Run(rest.to_string())),
        "type" => type_text(page, rest),
        "key" => page.input(Input::Key(KeyPress { key: rest.to_string(), ..KeyPress::default() })),
        "hover" => page.input(Input::Hover(at(0), at(1))),
        "wheel" => page.input(Input::Wheel { x: at(0), y: at(1), dx: 0.0, dy: at(2) }),
        "click" => {
            page.input(Input::Hover(at(0), at(1)));
            page.input(Input::Press { x: at(0), y: at(1), clicks: 1, extend: false, button: 0 });
            page.input(Input::Release { x: at(0), y: at(1), new_tab: false });
        }
        _ => eprintln!("unknown step: {name}"),
    }

    CALM
}

struct Frame {
    width: usize,
    height: usize,
    scale: f32,
    scroll: f32,
}

fn open_page(host: &mut Host, id: u64, response: Response, frame: &Frame) -> RemotePage {
    let (width, height) = (frame.width as f32 / frame.scale, frame.height as f32 / frame.scale);
    let process = host.process_for(&response.url, id).expect("a page process");
    let opening = Opening {
        response,
        viewport: Viewport { width, height, scale: frame.scale, dark: false },
        scroll: (0.0, frame.scroll),
        visited: Vec::new(),
        image_limit: usize::MAX,
        stored: Vec::new(),
        session: Vec::new(),
        place: 0,
        referrer: String::new(),
        framing: None,
        service: String::new(),
    };
    let mut page = RemotePage::open(id, process, opening);
    page.show(frame.width, frame.height);

    page
}

fn navigation(event: &Event, shown: u64) -> Option<Request> {
    match event {
        Event::Page { message: FromPage::Act { page, action: Action::Navigate { request, new_tab: false, .. } }, .. } if *page == shown => {
            Some(request.clone())
        }
        _ => None,
    }
}

fn first_document(events: &Receiver<Event>) -> Response {
    let arrived = events.iter().find_map(|event| match event {
        Event::Document { page: SPARE_IDS, result } => Some(result),
        _ => None,
    });

    arrived.and_then(Result::ok).expect("the page to load")
}

pub fn run(zygote: Zygote, arguments: &[String]) {
    let [address, output, ..] = arguments else {
        eprintln!("usage: tarn --shot <address> <file.png> [--width 1280] [--height 900] [--scroll 0] [--scale 1] [--wait 0] [--do <steps>] [--boxes]");
        std::process::exit(2);
    };

    let url = Url::parse(address).expect("a full address");
    let scale = option(arguments, "--scale", 1.0);
    let width = option(arguments, "--width", 1280.0) as usize;
    let height = option(arguments, "--height", 900.0) as usize;
    let started = Instant::now();
    let (wake, woken) = channel();
    let ring = move || {
        let _ = wake.send(());
    };
    let (mut host, events) = Host::new(zygote, Arc::new(ring));
    host.fetch_document(SPARE_IDS, Request::get(url));
    let response = first_document(&events);
    eprintln!("fetched in {:?}", started.elapsed());

    let frame = Frame { width, height, scale, scroll: option(arguments, "--scroll", 0.0) };
    let mut page = open_page(&mut host, SPARE_IDS, response, &frame);
    let mut coming = 0;
    let mut next = SPARE_IDS;

    let started = Instant::now();
    let least = Duration::from_secs_f32(option(arguments, "--wait", 0.0));
    let script = text_option(arguments, "--do").map_or("", String::as_str);
    let mut steps = script.split(";;").filter(|step| !step.trim().is_empty());
    let mut pause = started;
    let mut wants_boxes = arguments.iter().any(|argument| argument == "--boxes");
    let mut last_change = Instant::now();
    let mut loaded = Instant::now();
    let mut ending: Option<Instant> = None;
    let mut is_done = false;
    let mut picture = Vec::new();
    while started.elapsed() < PATIENCE + least && !is_done {
        let _ = woken.recv_timeout(STEP);
        for event in events.try_iter() {
            if let Some(request) = navigation(&event, page.id) {
                next += SPARE_IDS;
                coming = next;
                host.fetch_document(coming, request);
                continue;
            }

            let mut keeper = Keeper { host: &mut host, next: &mut next, storage: None, limit: usize::MAX };
            match event {
                Event::Document { page: id, result: Ok(response) } if id == coming => {
                    page = open_page(&mut host, id, response, &frame);
                    (coming, last_change, loaded) = (0, Instant::now(), Instant::now());
                }
                Event::Document { page: id, result } => {
                    if let Some((page, frame)) = page.awaiting(id) {
                        page.embed_arrived(frame, result, &mut keeper);
                    }
                }
                Event::Page { process, message } if message.page().is_some_and(|id| page.holds(id, process)) => {
                    let id = message.page().unwrap_or(0);
                    page.embed_said(id, message, &mut keeper);
                }
                Event::Page { message: FromPage::Frame { frame, order, .. }, .. } => page.direct(frame, order, &mut keeper),
                Event::Gone { process } if process != page.process.id => page.lose(process),
                Event::Page { message: FromPage::Status { status, .. }, .. } => {
                    page.update(*status);
                }
                Event::Page { message: FromPage::Painted { width, height, .. }, .. } => {
                    page.painted(width, height);
                    picture.clear();
                    picture.extend_from_slice(page.picture().map_or(&[], |frame| frame.surface.pixels()));
                    is_done = ending.is_some();
                    if !is_done {
                        page.shown();
                    }

                    last_change = Instant::now();
                }
                Event::Page { message: FromPage::Probed { text, .. }, .. } => {
                    print!("{text}");
                    wants_boxes = false;
                    last_change = Instant::now();
                }
                Event::Gone { .. } => {
                    eprintln!("the page process stopped");
                    std::process::exit(1);
                }
                _ => {}
            }
        }

        if let Some(since) = ending {
            is_done |= since.elapsed() > CALM;
            continue;
        }

        if page.status.loading {
            loaded = Instant::now();
        }

        let is_still = last_change.elapsed() > CALM || loaded.elapsed() > RESTLESS;
        let calm = !page.status.loading && coming == 0 && is_still && started.elapsed() > least && Instant::now() > pause;
        if !calm {
            continue;
        }

        if let Some(step) = steps.next() {
            pause = Instant::now() + take_step(&page, step);
            continue;
        }

        if !wants_boxes {
            ending = Some(Instant::now());
            continue;
        }

        page.probe(Probe::Boxes);
        last_change = Instant::now();
    }

    if std::env::var_os("TARN_KEEP").is_some() {
        net::save_cookies();
    }

    eprintln!("loaded in {:?}", last_change - started);
    eprintln!("page {:?}, tab {} KB, scripts {} KB, page process {} KB, browser process {} KB",
        page.status.size,
        page.memory() / 1024,
        page.status.scripts / 1024,
        host.bytes() / 1024,
        crate::memory::process_bytes(None) / 1024);
    assert!(!picture.is_empty(), "the page never painted");
    save(output, &picture, width, height);
}

fn save(path: &str, pixels: &[u32], width: usize, height: usize) {
    let bytes: Vec<u8> =
        pixels.iter().flat_map(|pixel| [(pixel >> 16) as u8, (pixel >> 8) as u8, *pixel as u8]).collect();
    let file = std::fs::File::create(path).expect("the output file");
    let mut encoder = png::Encoder::new(file, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().expect("a png header");
    writer.write_image_data(&bytes).expect("the png data");
}

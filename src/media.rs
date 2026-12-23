use std::collections::{HashMap, VecDeque};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::codec::{END, FAILED, Film, Library, Opener, Picture, Piece, RATE, Scaler, Source};
use crate::reels::ReelOrder;
use crate::sandbox::{self, Shared};
use crate::tape::{Step, Tape};
use crate::wire::Wire;

pub const SLOTS: usize = 3;
const AHEAD: u64 = 3 * 1024 * 1024;
const REPORT_EVERY: u64 = 512 * 1024;
const BEHIND: usize = 256 * 1024;
const NEAR: u64 = 384 * 1024;
const STOPPED: i32 = -1_414_092_869;
const ENOUGH_PICTURES: usize = 3;
const MOST_PICTURES: usize = 12;
const ENOUGH_SOUND: f64 = 0.4;
const SENT_AHEAD: f64 = 0.16;
const TICK: Duration = Duration::from_millis(15);
const STARVED: Duration = Duration::from_millis(40);
const PLACE_EVERY: Duration = Duration::from_millis(250);

#[derive(Serialize, Deserialize)]
pub enum ToMedia {
    Open { address: String },
    Stream,
    Reel(ReelOrder),
    Head { stream: u32, turn: u32, size: Option<u64> },
    Data { stream: u32, turn: u32, bytes: Vec<u8> },
    Finish { stream: u32, turn: u32, failed: bool },
    Play,
    Pause,
    Seek(f64),
    Rate(f64),
    Repeat(bool),
    Heard { serial: u32, time: f64 },
    Screen { width: u32, height: u32 },
}

#[derive(Serialize, Deserialize)]
pub enum FromMedia {
    Want { stream: u32, turn: u32, address: String, from: u64 },
    More { stream: u32, until: u64 },
    Drop { stream: u32 },
    Sound { serial: u32, time: f64, length: f64, samples: Vec<f32> },
    Hush,
    News(News),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum News {
    Ready { width: u32, height: u32, duration: f64, has_sound: bool, is_open: bool },
    Frame { slot: usize, width: u32, height: u32 },
    Place { time: f64, moving: bool, ahead: f64, enough: bool },
    Seeked(f64),
    Size { width: u32, height: u32 },
    Ended,
    Failed,
}

#[derive(Default)]
struct Flow {
    turn: u32,
    base: u64,
    data: VecDeque<u8>,
    pos: u64,
    size: Option<u64>,
    has_head: bool,
    is_finished: bool,
    reported: u64,
}

struct Pipe {
    id: u32,
    address: String,
    flow: Mutex<Flow>,
    bell: Condvar,
    stage: Arc<Stage>,
}

#[derive(Default)]
struct Play {
    pictures: VecDeque<Picture>,
    sounds: VecDeque<(f64, f64, Vec<f32>)>,
    sent: VecDeque<(f64, f64, Vec<f32>)>,
    shown: Option<Picture>,
    turns: u8,
    is_known: bool,
    has_picture: bool,
    has_sound: bool,
    duration: f64,
    target: Option<f64>,
    is_seeking: bool,
    is_over: bool,
    wants_play: bool,
    is_moving: bool,
    repeats: bool,
    rate: f64,
    serial: u32,
    time: f64,
    since: Option<Instant>,
    screen: Option<(Shared, u32, u32)>,
    slot: usize,
    is_stale: bool,
    had_enough: bool,
}

struct Stage {
    play: Mutex<Play>,
    bell: Condvar,
    wire: Mutex<Wire>,
    pipes: Mutex<HashMap<u32, Arc<Pipe>>>,
    tape: Mutex<Option<Tape>>,
}

impl Stage {
    fn tell(&self, message: FromMedia) {
        if self.wire.lock().unwrap().send(&message, &[]).is_err() {
            unsafe { libc::_exit(0) };
        }
    }

    fn news(&self, news: News) {
        self.tell(FromMedia::News(news));
    }

    fn play(&self) -> MutexGuard<'_, Play> {
        self.play.lock().unwrap()
    }

    fn wait_for_work(&self) -> Option<f64> {
        let mut play = self.play();
        while play.target.is_none() && !play.wants_more() {
            play = self.bell.wait(play).unwrap();
        }

        let target = play.target.take()?;
        play.clear();
        play.is_seeking = true;
        play.time = target;
        play.since = None;
        drop(play);
        self.tell(FromMedia::Hush);

        Some(target)
    }

    fn wants_seek(&self) -> bool {
        self.play().target.is_some()
    }
}

impl Pipe {
    fn ask(&self, flow: &mut Flow) {
        flow.turn += 1;
        flow.base = flow.pos;
        flow.data.clear();
        flow.is_finished = false;
        flow.reported = flow.pos + AHEAD;
        let (stream, turn, from) = (self.id, flow.turn, flow.pos);
        self.stage.tell(FromMedia::Want { stream, turn, address: self.address.clone(), from });
        self.stage.tell(FromMedia::More { stream, until: flow.reported });
    }

    fn wait<'a>(&self, flow: MutexGuard<'a, Flow>) -> MutexGuard<'a, Flow> {
        self.bell.wait_timeout(flow, Duration::from_millis(100)).unwrap().0
    }

    fn take(&self, flow: &mut Flow, space: &mut [u8]) -> i32 {
        let start = (flow.pos - flow.base) as usize;
        let count = space.len().min(flow.data.len() - start);
        for (cell, byte) in space.iter_mut().zip(flow.data.range(start..start + count)) {
            *cell = *byte;
        }

        flow.pos += count as u64;
        let extra = (start + count).saturating_sub(BEHIND);
        if extra > BEHIND {
            flow.data.drain(..extra);
            flow.base += extra as u64;
        }

        if flow.pos + AHEAD > flow.reported + REPORT_EVERY {
            flow.reported = flow.pos + AHEAD;
            self.stage.tell(FromMedia::More { stream: self.id, until: flow.reported });
        }

        count as i32
    }
}

struct Tap(Arc<Pipe>);

impl Drop for Tap {
    fn drop(&mut self) {
        self.0.stage.pipes.lock().unwrap().remove(&self.0.id);
        self.0.stage.tell(FromMedia::Drop { stream: self.0.id });
    }
}

impl Source for Tap {
    fn read(&mut self, space: &mut [u8]) -> i32 {
        let pipe = &self.0;
        let mut flow = pipe.flow.lock().unwrap();
        loop {
            let end = flow.base + flow.data.len() as u64;
            if flow.pos >= flow.base && flow.pos < end {
                return pipe.take(&mut flow, space);
            }

            if flow.size.is_some_and(|size| flow.pos >= size) {
                return END;
            }

            if flow.pos < flow.base || flow.pos > end + NEAR {
                pipe.ask(&mut flow);
            }

            if flow.is_finished {
                return match flow.has_head {
                    true => END,
                    false => FAILED,
                };
            }

            if pipe.stage.wants_seek() {
                return STOPPED;
            }

            flow = pipe.wait(flow);
        }
    }

    fn seek(&mut self, to: i64, from: i32) -> i64 {
        let pipe = &self.0;
        let mut flow = pipe.flow.lock().unwrap();
        while !flow.has_head && !flow.is_finished {
            flow = pipe.wait(flow);
        }

        let size = flow.size.map_or(-1, |size| size as i64);
        let place = match from & 0xffff {
            libc::SEEK_SET if from & 0x10000 == 0 => to,
            libc::SEEK_CUR => flow.pos as i64 + to,
            libc::SEEK_END if size >= 0 => size + to,
            _ => return size,
        };
        if place < 0 {
            return -1;
        }

        flow.pos = place as u64;

        place
    }
}

struct Plumber {
    stage: Arc<Stage>,
    next: std::cell::Cell<u32>,
}

impl Opener for Plumber {
    fn open(&self, address: &str) -> Option<Box<dyn Source>> {
        let id = self.next.replace(self.next.get() + 1);
        let pipe = Arc::new(Pipe {
            id,
            address: address.to_string(),
            flow: Mutex::default(),
            bell: Condvar::new(),
            stage: self.stage.clone(),
        });
        self.stage.pipes.lock().unwrap().insert(id, pipe.clone());
        pipe.ask(&mut pipe.flow.lock().unwrap());

        Some(Box::new(Tap(pipe)))
    }
}

impl Play {
    fn now(&self) -> f64 {
        match self.since.filter(|_| self.is_moving) {
            Some(since) => self.time + since.elapsed().as_secs_f64() * self.rate,
            None => self.time,
        }
    }

    fn set_time(&mut self, time: f64) {
        self.time = time;
        self.since = Some(Instant::now());
    }

    fn sound_ready(&self) -> f64 {
        self.sounds.iter().map(|(_, length, _)| length).sum()
    }

    fn sent_ahead(&self) -> f64 {
        self.sent.iter().map(|(_, length, _)| length).sum()
    }

    fn wants_more(&self) -> bool {
        if self.is_over || self.pictures.len() >= MOST_PICTURES {
            return false;
        }

        self.has_picture && self.pictures.len() < ENOUGH_PICTURES || self.has_sound && self.sound_ready() < ENOUGH_SOUND
    }

    fn is_empty(&self) -> bool {
        self.pictures.is_empty() && self.sounds.is_empty() && self.sent.is_empty()
    }

    fn is_starved(&self) -> bool {
        let no_picture = self.has_picture && self.pictures.is_empty();
        let no_sound = self.has_sound && self.sounds.is_empty() && self.sent.is_empty();

        !self.is_over && (no_picture || no_sound)
    }

    fn has_enough(&self) -> bool {
        self.is_known && (self.is_over || !self.wants_more())
    }

    fn clear(&mut self) {
        self.pictures.clear();
        self.sounds.clear();
        self.sent.clear();
        self.is_over = false;
        self.serial += 1;
    }

    fn take_back(&mut self) {
        while let Some(chunk) = self.sent.pop_back() {
            self.sounds.push_front(chunk);
        }

        self.serial += 1;
    }

    fn add(&mut self, piece: Piece, goal: f64) {
        match piece {
            Piece::Picture(mut picture) => {
                if picture.time.is_nan() {
                    picture.time = self.pictures.back().map_or(goal, |last| last.time + 0.04);
                }

                if picture.time <= goal {
                    self.pictures.clear();
                }

                self.pictures.push_back(picture);
            }
            Piece::Sound { time, mut samples } => {
                let last = self.sounds.back().map_or(goal, |(time, length, _)| time + length);
                let mut time = [time, last][time.is_nan() as usize];
                let early = ((goal - time) * RATE as f64).max(0.0) as usize;
                samples.drain(..(early * 2).min(samples.len()));
                time += early as f64 / RATE as f64;
                let length = samples.len() as f64 / 2.0 / RATE as f64;
                if length > 0.0 {
                    self.sounds.push_back((time, length, samples));
                }
            }
        }
    }

    fn draw(&mut self, scaler: &mut Scaler) -> Option<News> {
        self.is_stale = false;
        let slot = (self.slot + 1) % SLOTS;
        let (shared, width, height) = self.screen.as_mut()?;
        let (width, height) = (*width, *height);
        let size = (width * height) as usize;
        let space = &mut shared.words_mut()[slot * size..(slot + 1) * size];
        let picture = self.shown.as_ref()?;
        let is_drawn = match self.turns {
            0 => scaler.draw(picture, width, height, space.as_mut_ptr().cast()),
            turns => {
                let (across, down) = [(width, height), (height, width)][turns as usize % 2];
                let mut flat = vec![0u32; size];
                let is_drawn = scaler.draw(picture, across, down, flat.as_mut_ptr().cast());
                turn(&flat, (across as usize, down as usize), turns, space);

                is_drawn
            }
        };
        self.slot = slot;

        is_drawn.then_some(News::Frame { slot, width, height })
    }
}

fn turn(flat: &[u32], (width, height): (usize, usize), turns: u8, out: &mut [u32]) {
    for (index, word) in flat.iter().enumerate() {
        let (x, y) = (index % width, index / width);
        let place = match turns {
            1 => x * height + height - 1 - y,
            2 => (height - 1 - y) * width + width - 1 - x,
            _ => (width - 1 - x) * height + y,
        };
        out[place] = *word;
    }
}

fn quicken(samples: &[f32], rate: f64) -> Vec<f32> {
    let count = samples.len() / 2;
    let wanted = (count as f64 / rate) as usize;
    let mut out = Vec::with_capacity(wanted * 2);
    for index in 0..wanted {
        let place = index as f64 * rate;
        let (first, part) = (place as usize, place.fract() as f32);
        let second = (first + 1).min(count - 1);
        for side in 0..2 {
            let (from, to) = (samples[first * 2 + side], samples[second * 2 + side]);
            out.push(from + (to - from) * part);
        }
    }

    out
}

fn decode(stage: Arc<Stage>, library: &'static Library, address: String) {
    let opener = Plumber { stage: stage.clone(), next: std::cell::Cell::new(0) };
    let Some(mut film) = Film::open(library, &address, Box::new(opener)) else {
        stage.news(News::Failed);
        return;
    };

    let shape = film.shape;
    let (width, height) = [(shape.width, shape.height), (shape.height, shape.width)][shape.turns as usize % 2];
    {
        let mut play = stage.play();
        play.has_picture = shape.width > 0;
        play.has_sound = shape.has_sound;
        play.duration = shape.duration;
        play.turns = shape.turns;
    }
    stage.news(News::Ready { width, height, duration: shape.duration, has_sound: shape.has_sound, is_open: false });
    stage.play().is_known = true;

    let mut goal = 0.0;
    let mut pieces = Vec::new();
    loop {
        if let Some(target) = stage.wait_for_work() {
            goal = target;
            film.seek(target);
        }

        let goes_on = film.next(&mut pieces);
        let mut play = stage.play();
        if play.target.is_some() {
            pieces.clear();
            continue;
        }

        pieces.drain(..).for_each(|piece| play.add(piece, goal));
        play.is_over = !goes_on;
        drop(play);
        stage.bell.notify_all();
    }
}

fn unreel(stage: Arc<Stage>) {
    let look = |stage: &Stage| {
        let tape = stage.tape.lock().unwrap();
        let tape = tape.as_ref()?;

        Some((tape.ready?, tape.size(), tape.has(true), tape.has(false)))
    };
    let (duration, mut size, has_picture, has_sound) = loop {
        match look(&stage) {
            Some(found) => break found,
            None => drop(stage.bell.wait_timeout(stage.play(), STARVED).unwrap()),
        }
    };
    {
        let mut play = stage.play();
        play.has_picture = has_picture;
        play.has_sound = has_sound;
        play.duration = duration;
    }
    stage.news(News::Ready { width: size.0, height: size.1, duration, has_sound, is_open: false });
    stage.play().is_known = true;

    let mut goal = stage.play().time;
    let mut pieces = Vec::new();
    loop {
        if let Some(target) = stage.wait_for_work() {
            goal = target;
            stage.play().has_picture = has_picture;
            stage.tape.lock().unwrap().iter_mut().for_each(|tape| tape.turn_to(target));
        }

        let wanted = {
            let play = stage.play();

            [has_picture && play.pictures.len() < ENOUGH_PICTURES, has_sound && play.sound_ready() < ENOUGH_SOUND]
        };
        let (steps, now) = {
            let mut tape = stage.tape.lock().unwrap();
            let tape = tape.as_mut().expect("a tape");
            let steps = [0, 1].map(|lane| wanted[lane].then(|| tape.step(lane == 0, &mut pieces)));

            (steps, tape.size())
        };
        if now != size {
            size = now;
            stage.news(News::Size { width: size.0, height: size.1 });
        }

        let mut play = stage.play();
        if play.target.is_some() {
            pieces.clear();
            continue;
        }

        pieces.drain(..).for_each(|piece| play.add(piece, goal));
        let is_over = |lane: usize| steps[lane] == Some(Step::Over);
        play.has_picture &= !is_over(0) || !play.pictures.is_empty();
        play.is_over = (is_over(0) || !has_picture) && (is_over(1) || !has_sound);
        if !steps.contains(&Some(Step::Fed)) {
            drop(stage.bell.wait_timeout(play, STARVED).unwrap());
            continue;
        }

        drop(play);
        stage.bell.notify_all();
    }
}

fn reel(stage: &Stage, order: ReelOrder) {
    if let ReelOrder::Duration(duration) = order {
        stage.play().duration = duration;
    }

    let goes_on = matches!(order, ReelOrder::Add { .. } | ReelOrder::Finish(false));
    if let Some(tape) = stage.tape.lock().unwrap().as_mut() {
        tape.take(order);
    }

    if goes_on {
        let has_picture = stage.tape.lock().unwrap().as_ref().is_some_and(|tape| tape.has(true));
        let mut play = stage.play();
        play.is_over = false;
        play.has_picture |= play.is_known && has_picture;
    }
}

struct Presenter {
    stage: Arc<Stage>,
    scaler: Scaler,
    last_place: Instant,
}

impl Presenter {
    fn run(mut self) {
        loop {
            let mut out = Vec::new();
            let pause = self.step(&mut out);
            out.into_iter().for_each(|message| self.stage.tell(message));
            let play = self.stage.play();
            if pause > Duration::ZERO && play.target.is_none() {
                drop(self.stage.bell.wait_timeout(play, pause).unwrap());
            }
        }
    }

    fn step(&mut self, out: &mut Vec<FromMedia>) -> Duration {
        let stage = self.stage.clone();
        let mut play = stage.play();
        if play.is_seeking && play.has_enough() {
            play.is_seeking = false;
            out.push(FromMedia::News(News::Seeked(play.time)));
        }

        self.show(&mut play, out);
        let can_move = play.wants_play && !play.is_seeking && play.target.is_none();
        let goes = can_move && (play.is_moving && !play.is_starved() || play.has_enough());
        let was_moving = play.is_moving;
        if goes != was_moving {
            let time = play.now();
            play.is_moving = goes;
            play.set_time(time);
        }

        if was_moving && !play.wants_play {
            play.take_back();
            out.push(FromMedia::Hush);
        }

        if goes {
            self.speak(&mut play, out);
        }

        let has_ended = goes && play.is_over && play.is_empty() && play.now() >= play.duration.min(play.now() + 0.001) - 0.05;
        if has_ended {
            self.finish(&mut play, out);
        }

        let is_news = goes != was_moving || play.has_enough() && !play.had_enough;
        play.had_enough = play.has_enough() || play.had_enough && !play.is_starved();
        if is_news || self.last_place.elapsed() > PLACE_EVERY && goes {
            self.last_place = Instant::now();
            let ahead = play.pictures.back().map_or(0.0, |last| last.time - play.time).max(play.sound_ready());
            out.push(FromMedia::News(News::Place { time: play.now(), moving: play.is_moving, ahead, enough: play.has_enough() }));
        }

        self.stage.bell.notify_all();
        if !goes {
            return Duration::from_millis(500);
        }

        let next = play.pictures.front().map_or(TICK, |next| Duration::from_secs_f64((next.time - play.now()).clamp(0.0, 0.1) / play.rate));

        match play.has_sound || play.pictures.is_empty() {
            true => next.min(TICK).max(Duration::from_millis(1)),
            false => next.max(Duration::from_millis(1)),
        }
    }

    fn show(&mut self, play: &mut Play, out: &mut Vec<FromMedia>) {
        let now = play.now();
        let mut is_new = play.is_stale;
        let is_first = play.shown.is_none() || !play.is_moving;
        while play.pictures.front().is_some_and(|next| next.time <= now + 0.002) || is_first && play.shown.is_none() && !play.pictures.is_empty() {
            play.shown = play.pictures.pop_front();
            is_new = true;
        }

        if is_new {
            out.extend(play.draw(&mut self.scaler).map(FromMedia::News));
        }
    }

    fn speak(&self, play: &mut Play, out: &mut Vec<FromMedia>) {
        while play.sent_ahead() < SENT_AHEAD * play.rate {
            let Some((time, length, samples)) = play.sounds.pop_front() else {
                return;
            };

            let heard = match play.rate == 1.0 {
                true => samples.clone(),
                false => quicken(&samples, play.rate),
            };
            out.push(FromMedia::Sound { serial: play.serial, time, length, samples: heard });
            play.sent.push_back((time, length, samples));
        }
    }

    fn finish(&self, play: &mut Play, out: &mut Vec<FromMedia>) {
        if play.repeats {
            play.target = Some(0.0);
            return;
        }

        play.wants_play = false;
        play.is_moving = false;
        play.time = match play.duration.is_finite() {
            true => play.duration,
            false => play.now(),
        };
        out.push(FromMedia::News(News::Ended));
    }
}

fn heard(play: &mut Play, serial: u32, time: f64) {
    if serial != play.serial {
        return;
    }

    while play.sent.front().is_some_and(|(start, length, _)| start + length <= time + 0.001) {
        play.sent.pop_front();
    }

    if play.is_moving && (play.now() - time).abs() > 0.03 {
        play.set_time(time);
    }
}

fn flow_into(stage: &Stage, stream: u32, turn: u32, change: impl FnOnce(&mut Flow)) {
    let pipe = stage.pipes.lock().unwrap().get(&stream).cloned();
    let Some(pipe) = pipe else {
        return;
    };

    let mut flow = pipe.flow.lock().unwrap();
    if flow.turn == turn {
        change(&mut flow);
        pipe.bell.notify_all();
    }
}

fn direct(stage: &Arc<Stage>, library: &'static Library, message: ToMedia, file: Option<std::os::fd::OwnedFd>) {
    match message {
        ToMedia::Open { address } => {
            let stage = stage.clone();
            std::thread::spawn(move || decode(stage, library, address));
        }
        ToMedia::Stream => {
            let stage = stage.clone();
            *stage.tape.lock().unwrap() = Some(Tape::new(library));
            std::thread::spawn(move || unreel(stage));
        }
        ToMedia::Reel(order) => reel(stage, order),
        ToMedia::Head { stream, turn, size } => flow_into(stage, stream, turn, |flow| {
            flow.size = size.or(flow.size);
            flow.has_head = true;
        }),
        ToMedia::Data { stream, turn, bytes } => flow_into(stage, stream, turn, |flow| flow.data.extend(bytes)),
        ToMedia::Finish { stream, turn, failed } => flow_into(stage, stream, turn, |flow| {
            flow.is_finished = true;
            flow.has_head &= !failed;
        }),
        ToMedia::Play => stage.play().wants_play = true,
        ToMedia::Pause => stage.play().wants_play = false,
        ToMedia::Seek(to) => {
            let mut play = stage.play();
            let end = play.duration;
            play.target = Some(to.clamp(0.0, end.max(0.0)));
            play.is_moving = false;
        }
        ToMedia::Rate(rate) => {
            let mut play = stage.play();
            let time = play.now();
            play.set_time(time);
            play.rate = rate.clamp(0.1, 8.0);
        }
        ToMedia::Repeat(on) => stage.play().repeats = on,
        ToMedia::Heard { serial, time } => heard(&mut stage.play(), serial, time),
        ToMedia::Screen { width, height } => {
            let size = (width * height) as usize * 4 * SLOTS;
            let mut play = stage.play();
            play.screen = file.and_then(|file| Shared::map(&file, size).ok()).map(|shared| (shared, width, height));
            play.is_stale = play.shown.is_some();
        }
    }

    stage.bell.notify_all();
}

pub fn run() -> ! {
    let wire = Wire::new(UnixStream::from(unsafe { std::os::fd::OwnedFd::from_raw_fd(libc::dup(0)) }));
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    let library = Library::load();
    sandbox::confine();
    let writer = wire.try_clone().expect("a second handle");
    let stage = Arc::new(Stage {
        play: Mutex::new(Play { rate: 1.0, duration: f64::INFINITY, ..Play::default() }),
        bell: Condvar::new(),
        wire: Mutex::new(writer),
        pipes: Mutex::default(),
        tape: Mutex::default(),
    });
    let Some(library) = library else {
        stage.news(News::Failed);
        unsafe { libc::_exit(1) };
    };

    let library: &'static Library = Box::leak(Box::new(library));
    let presenter = Presenter { stage: stage.clone(), scaler: Scaler::new(library), last_place: Instant::now() };
    std::thread::spawn(move || presenter.run());
    while let Ok(received) = wire.receive::<ToMedia>() {
        direct(&stage, library, received.message, received.files.into_iter().next());
    }

    unsafe { libc::_exit(0) }
}

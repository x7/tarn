use std::ffi::{CStr, c_char, c_int, c_void};
use std::io::Read;
use std::os::fd::{AsRawFd, OwnedFd};
use std::process::{Command, Stdio};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use url::Url;

use crate::codec::RATE;
use crate::host::{Process, start_thread, vet};
use crate::media::{FromMedia, News, SLOTS, ToMedia};
use crate::messages::{FilmSource, Order, Purpose, ToPage};
use crate::net::{self, Request};
use crate::sandbox::shared_memory;
use crate::wire::Wire;

const BLOCK: usize = 64 * 1024;
const FETCH_STACK: usize = 1024 * 1024;
const MOST_SIDE: u32 = 4096;
const MOST_PLAYERS: usize = 8;
const QUIET_AFTER: Duration = Duration::from_secs(3);

type Outgoing = (ToMedia, Vec<OwnedFd>);

enum Tone {
    Chunk { serial: u32, time: f64, length: f64, samples: Vec<f32> },
    Hush,
}

#[derive(Default)]
struct Tap {
    turn: AtomicU32,
    until: Mutex<u64>,
    bell: Condvar,
}

pub struct Player {
    page: u64,
    name: u32,
    process: Weak<Process>,
    out: Mutex<Sender<Outgoing>>,
    tones: Mutex<Option<Sender<Tone>>>,
    wire: Wire,
    pid: AtomicI32,
    volume: AtomicU32,
    is_hushed: AtomicBool,
    body: Option<Arc<Vec<u8>>>,
    is_open: AtomicBool,
    taps: Mutex<Vec<(u32, Arc<Tap>)>>,
}

impl Drop for Player {
    fn drop(&mut self) {
        self.wire.close();
        for (_, tap) in self.taps.lock().unwrap().iter() {
            tap.turn.store(u32::MAX, Ordering::Relaxed);
            tap.bell.notify_all();
        }
    }
}

struct Pulse {
    handle: *mut c_void,
}

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferSpec {
    longest: u32,
    target: u32,
    prebuffer: u32,
    least: u32,
    fragment: u32,
}

struct PulseCalls {
    open: unsafe extern "C" fn(
        *const c_char, *const c_char, c_int, *const c_char, *const c_char, *const SampleSpec, *const c_void, *const BufferSpec, *mut c_int,
    ) -> *mut c_void,
    write: unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int,
    latency: unsafe extern "C" fn(*mut c_void, *mut c_int) -> u64,
    flush: unsafe extern "C" fn(*mut c_void, *mut c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void),
}

static PULSE: LazyLock<Option<PulseCalls>> = LazyLock::new(|| unsafe {
    let file = libc::dlopen(c"libpulse-simple.so.0".as_ptr(), libc::RTLD_NOW);
    if file.is_null() {
        return None;
    }

    let find = |name: &CStr| Some(libc::dlsym(file, name.as_ptr())).filter(|symbol| !symbol.is_null());

    Some(PulseCalls {
        open: std::mem::transmute::<*mut c_void, _>(find(c"pa_simple_new")?),
        write: std::mem::transmute::<*mut c_void, _>(find(c"pa_simple_write")?),
        latency: std::mem::transmute::<*mut c_void, _>(find(c"pa_simple_get_latency")?),
        flush: std::mem::transmute::<*mut c_void, _>(find(c"pa_simple_flush")?),
        free: std::mem::transmute::<*mut c_void, _>(find(c"pa_simple_free")?),
    })
});

impl Drop for Pulse {
    fn drop(&mut self) {
        if let Some(calls) = PULSE.as_ref() {
            unsafe { (calls.free)(self.handle) };
        }
    }
}

impl Pulse {
    fn open() -> Option<Pulse> {
        if std::env::var_os("TARN_SILENT").is_some() {
            return None;
        }

        let calls = PULSE.as_ref()?;
        let shape = SampleSpec { format: 5, rate: RATE as u32, channels: 2 };
        let second = RATE as u32 * 8;
        let buffer = BufferSpec { longest: u32::MAX, target: second / 12, prebuffer: u32::MAX, least: u32::MAX, fragment: u32::MAX };
        let (nothing, mut error) = (ptr::null(), 0);
        let handle =
            unsafe { (calls.open)(nothing, c"Tarn".as_ptr(), 1, nothing, c"Page".as_ptr(), &shape, ptr::null(), &buffer, &mut error) };

        (!handle.is_null()).then_some(Pulse { handle })
    }

    fn write(&self, samples: &[f32]) -> bool {
        let mut error = 0;

        PULSE.as_ref().is_some_and(|calls| unsafe {
            (calls.write)(self.handle, samples.as_ptr().cast(), std::mem::size_of_val(samples), &mut error) >= 0
        })
    }

    fn latency(&self) -> f64 {
        let mut error = 0;

        PULSE.as_ref().map_or(0.0, |calls| unsafe { (calls.latency)(self.handle, &mut error) as f64 / 1e6 })
    }

    fn flush(&self) {
        let mut error = 0;
        if let Some(calls) = PULSE.as_ref() {
            unsafe { (calls.flush)(self.handle, &mut error) };
        }
    }
}

fn play_tones(player: Weak<Player>, tones: Receiver<Tone>) {
    let mut pulse: Option<Pulse> = None;
    let mut has_failed = false;
    let mut silent_until = Instant::now();
    loop {
        let tone = match tones.recv_timeout(QUIET_AFTER) {
            Ok(tone) => tone,
            Err(RecvTimeoutError::Timeout) => {
                pulse = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(player) = player.upgrade() else {
            return;
        };

        let Tone::Chunk { serial, time, length, mut samples } = tone else {
            player.is_hushed.store(false, Ordering::Relaxed);
            pulse.iter().for_each(Pulse::flush);
            continue;
        };

        if player.is_hushed.load(Ordering::Relaxed) {
            continue;
        }

        let volume = f32::from_bits(player.volume.load(Ordering::Relaxed));
        if volume > 0.0 && pulse.is_none() && !has_failed {
            pulse = Pulse::open();
            has_failed = pulse.is_none();
        }

        samples.iter_mut().for_each(|sample| *sample *= volume * volume);
        let is_written = pulse.as_ref().is_some_and(|pulse| pulse.write(&samples));
        let late = match &pulse {
            Some(pulse) if is_written => pulse.latency(),
            _ => {
                let now = Instant::now();
                silent_until = silent_until.max(now) + Duration::from_secs_f64(samples.len() as f64 / 2.0 / RATE as f64);
                std::thread::sleep(silent_until - now);

                0.0
            }
        };
        player.send(ToMedia::Heard { serial, time: time + length - late });
    }
}

impl Player {
    pub fn start(process: &Arc<Process>, page: u64, name: u32, source: FilmSource) -> Option<Arc<Player>> {
        let (ours, theirs) = Wire::pair().ok()?;
        ours.identify_senders();
        let mut child = Command::new("/proc/self/exe");
        child.arg("--media").env_clear().stdin(Stdio::from(theirs.into_file())).stdout(Stdio::null());
        if std::env::var_os("TARN_LOG").is_none() {
            child.stderr(Stdio::null());
        }

        let mut child = child.spawn().ok()?;
        start_thread(move || {
            let _ = child.wait();
        });
        let (out, queue) = channel::<Outgoing>();
        let (reader, writer) = (ours.try_clone().ok()?, ours.try_clone().ok()?);
        let is_stream = matches!(source, FilmSource::Stream);
        let (address, body) = match source {
            FilmSource::Address(url) => (url.to_string(), None),
            FilmSource::Stream => (String::new(), None),
            FilmSource::Bytes(bytes) => ("tarn:bytes".to_string(), Some(Arc::new(bytes))),
        };
        let player = Arc::new(Player {
            page,
            name,
            process: Arc::downgrade(process),
            out: Mutex::new(out),
            tones: Mutex::default(),
            wire: ours,
            pid: AtomicI32::new(0),
            volume: AtomicU32::new(1f32.to_bits()),
            is_hushed: AtomicBool::new(false),
            is_open: AtomicBool::new(body.is_some() || is_stream),
            body,
            taps: Mutex::default(),
        });
        let weak = Arc::downgrade(&player);
        start_thread(move || listen(weak, reader));
        start_thread(move || {
            for (message, files) in queue {
                let raw: Vec<_> = files.iter().map(AsRawFd::as_raw_fd).collect();
                if writer.send(&message, &raw).is_err() {
                    return;
                }
            }
        });
        player.send(match is_stream {
            true => ToMedia::Stream,
            false => ToMedia::Open { address },
        });

        Some(player)
    }

    fn send(&self, message: ToMedia) {
        let _ = self.out.lock().unwrap().send((message, Vec::new()));
    }

    pub fn bytes(&self) -> usize {
        crate::memory::process_bytes(Some(self.pid.load(Ordering::Relaxed)))
    }

    pub fn order(&self, order: Order) {
        match order {
            Order::Play => self.send(ToMedia::Play),
            Order::Pause => self.send(ToMedia::Pause),
            Order::Seek(to) => self.send(ToMedia::Seek(to)),
            Order::Rate(rate) => self.send(ToMedia::Rate(rate)),
            Order::Repeat(on) => self.send(ToMedia::Repeat(on)),
            Order::Volume(volume) => self.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed),
            Order::Fit { width, height } => self.fit(width.min(MOST_SIDE), height.min(MOST_SIDE)),
            Order::Reel(order) => self.send(ToMedia::Reel(order)),
            Order::Open(_) | Order::Close => {}
        }
    }

    fn fit(&self, width: u32, height: u32) {
        let size = (width * height) as usize * 4 * SLOTS;
        let (Some(process), Ok(file)) = (self.process.upgrade(), shared_memory(size.max(4096))) else {
            return;
        };

        let Ok(copy) = file.try_clone() else {
            return;
        };

        let (files, copies) = match size {
            0 => (Vec::new(), Vec::new()),
            _ => (vec![file], vec![copy]),
        };
        process.send_with(ToPage::Screen { page: self.page, film: self.name, width, height }, files);
        let _ = self.out.lock().unwrap().send((ToMedia::Screen { width, height }, copies));
    }

    fn tell(&self, news: News) {
        if let Some(process) = self.process.upgrade() {
            process.send(ToPage::Film { page: self.page, film: self.name, news });
        }
    }

    fn say(self: &Arc<Player>, tone: Tone) {
        let mut tones = self.tones.lock().unwrap();
        if tones.is_none() {
            let (sender, queue) = channel();
            let weak = Arc::downgrade(self);
            start_thread(move || play_tones(weak, queue));
            *tones = Some(sender);
        }

        let _ = tones.as_ref().map(|tones| tones.send(tone));
    }

    fn tap(&self, stream: u32) -> Arc<Tap> {
        let mut taps = self.taps.lock().unwrap();
        if let Some((_, tap)) = taps.iter().find(|(known, _)| *known == stream) {
            return tap.clone();
        }

        let tap = Arc::new(Tap::default());
        taps.push((stream, tap.clone()));

        tap
    }

    fn close_tap(&self, stream: u32) {
        self.taps.lock().unwrap().retain(|(known, tap)| {
            if *known == stream {
                tap.turn.store(u32::MAX, Ordering::Relaxed);
                tap.bell.notify_all();
            }

            *known != stream
        });
    }

    fn feed(self: &Arc<Player>, stream: u32, turn: u32, address: String, from: u64) {
        let tap = self.tap(stream);
        tap.turn.store(turn, Ordering::Relaxed);
        tap.bell.notify_all();
        let source = Feed { player: Arc::downgrade(self), tap, stream, turn, from };
        let body = self.body.clone().filter(|_| stream == 0);
        let process = self.process.upgrade();
        let work = move || {
            let is_done = match body {
                Some(body) => source.copy(&body[(from as usize).min(body.len())..], Some(body.len() as u64)),
                None => process.is_some_and(|process| source.download(&process, &address).is_some()),
            };
            source.send(ToMedia::Finish { stream, turn, failed: !is_done });
        };
        let _ = std::thread::Builder::new().stack_size(FETCH_STACK).spawn(work);
    }
}

struct Feed {
    player: Weak<Player>,
    tap: Arc<Tap>,
    stream: u32,
    turn: u32,
    from: u64,
}

impl Feed {
    fn send(&self, message: ToMedia) -> bool {
        self.player.upgrade().inspect(|player| player.send(message)).is_some()
    }

    fn is_current(&self) -> bool {
        self.tap.turn.load(Ordering::Relaxed) == self.turn
    }

    fn may_send(&self, at: u64) -> bool {
        let mut until = self.tap.until.lock().unwrap();
        while self.is_current() && at >= *until {
            until = self.tap.bell.wait_timeout(until, Duration::from_secs(1)).unwrap().0;
            if self.player.strong_count() == 0 {
                return false;
            }
        }

        self.is_current()
    }

    fn copy(&self, mut data: impl Read, size: Option<u64>) -> bool {
        let (stream, turn) = (self.stream, self.turn);
        self.send(ToMedia::Head { stream, turn, size });
        let mut at = self.from;
        let mut block = vec![0; BLOCK];
        while self.may_send(at) {
            let count = data.read(&mut block).unwrap_or(0);
            if count == 0 {
                return true;
            }

            at += count as u64;
            if !self.send(ToMedia::Data { stream, turn, bytes: block[..count].to_vec() }) {
                return false;
            }
        }

        true
    }

    fn download(&self, process: &Process, address: &str) -> Option<()> {
        let url = Url::parse(address).ok()?;
        let player = self.player.upgrade()?;
        let owner = process.page_url(player.page)?;
        let is_first = self.stream == 0;
        drop(player);
        let mut request = vet(&owner, Some(&Purpose::Film), Request::embed(url)).ok()?;
        if request.url.scheme() == "file" {
            let mut file = std::fs::File::open(request.url.to_file_path().ok()?).ok()?;
            let size = file.metadata().ok()?.len();
            std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(self.from)).ok()?;

            return self.copy(file, Some(size)).then_some(());
        }

        request.headers.push(("Range".to_string(), format!("bytes={}-", self.from)));
        let mut opened = net::open(&request).ok()?;
        let header = |name: &str| opened.answer.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or("");
        let status = opened.answer.status().as_u16();
        let kind = header("content-type").to_ascii_lowercase();
        if !matches!(status, 200 | 206) || kind.starts_with("text/html") || kind.contains("json") {
            return None;
        }

        let whole = header("content-range").rsplit('/').next().and_then(|size| size.parse().ok());
        let length: Option<u64> = header("content-length").parse().ok();
        if is_first {
            let is_open = opened.url.origin() == owner.origin() || header("access-control-allow-origin") == "*";
            self.player.upgrade()?.is_open.store(is_open, Ordering::Relaxed);
        }

        let size = match status {
            206 => whole,
            _ => length,
        };
        let mut body = opened.answer.body_mut().with_config().limit(u64::MAX).reader();
        if status == 200 && self.from > 0 {
            std::io::copy(&mut (&mut body).take(self.from), &mut std::io::sink()).ok()?;
        }

        self.copy(body, size).then_some(())
    }
}

fn listen(player: Weak<Player>, wire: Wire) {
    while let Ok(received) = wire.receive::<FromMedia>() {
        let Some(player) = player.upgrade() else {
            return;
        };

        if let Some(sender) = received.sender {
            player.pid.store(sender, Ordering::Relaxed);
        }

        match received.message {
            FromMedia::Want { stream, turn, address, from } => player.feed(stream, turn, address, from),
            FromMedia::More { stream, until } => {
                let tap = player.tap(stream);
                *tap.until.lock().unwrap() = until;
                tap.bell.notify_all();
            }
            FromMedia::Drop { stream } => player.close_tap(stream),
            FromMedia::Sound { serial, time, length, samples } => player.say(Tone::Chunk { serial, time, length, samples }),
            FromMedia::Hush => {
                player.is_hushed.store(true, Ordering::Relaxed);
                player.say(Tone::Hush);
            }
            FromMedia::News(News::Ready { width, height, duration, has_sound, .. }) => {
                let is_open = player.is_open.load(Ordering::Relaxed);
                player.tell(News::Ready { width, height, duration, has_sound, is_open });
            }
            FromMedia::News(news) => player.tell(news),
        }
    }

    if let Some(player) = player.upgrade() {
        player.tell(News::Failed);
    }
}

pub fn direct(process: &Arc<Process>, page: u64, film: u32, order: Order) {
    let mut players = process.players.lock().unwrap();
    match order {
        Order::Close => {
            players.remove(&(page, film));
        }
        Order::Open(source) => {
            players.remove(&(page, film));
            let player = match players.len() < MOST_PLAYERS {
                true => Player::start(process, page, film, source),
                false => None,
            };
            match player {
                Some(player) => {
                    players.insert((page, film), player);
                }
                None => process.send(ToPage::Film { page, film, news: News::Failed }),
            }
        }
        order => {
            if let Some(player) = players.get(&(page, film)) {
                player.order(order);
            }
        }
    }
}

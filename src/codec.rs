use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::ptr;

use crate::reels::{Coding, Sample, Setup};

pub const RATE: i32 = 48_000;
pub const END: c_int = -541_478_725;
pub const FAILED: c_int = -5;
const TRY_AGAIN: c_int = -libc::EAGAIN;
const NO_TIME: i64 = i64::MIN;
const VIDEO: c_int = 0;
const AUDIO: c_int = 1;
const RGBA: c_int = 26;
const FLOATS: c_int = 3;
const CUSTOM_IO: c_int = 128;
const ATTACHED_PICTURE: c_int = 1024;
const DISPLAY_MATRIX: c_int = 5;
const BILINEAR: c_int = 2;
const SKIP_ALL: c_int = 48;
const PADDING: usize = 64;
const IO_BUFFER: usize = 32 * 1024;
const VERSIONS: [(&CStr, c_uint); 5] = [
    (c"libavutil.so.59", 59),
    (c"libswresample.so.5", 5),
    (c"libavcodec.so.61", 61),
    (c"libavformat.so.61", 61),
    (c"libswscale.so.8", 8),
];

type Handle = *mut c_void;
type ReadCall = unsafe extern "C" fn(Handle, *mut u8, c_int) -> c_int;
type SeekCall = unsafe extern "C" fn(Handle, i64, c_int) -> i64;
type OpenCall = unsafe extern "C" fn(Handle, *mut Handle, *const c_char, c_int, *mut Handle) -> c_int;
type CloseCall = unsafe extern "C" fn(Handle, Handle) -> c_int;

macro_rules! library {
    ($($name:ident: fn($($kind:ty),*) $(-> $result:ty)?;)*) => {
        #[allow(non_snake_case)]
        pub struct Library {
            $($name: unsafe extern "C" fn($($kind),*) $(-> $result)?,)*
        }

        impl Library {
            #[allow(non_snake_case)]
            fn bind(files: &[Handle]) -> Option<Library> {
                $(let $name = find(files, concat!(stringify!($name), "\0"))?;)*

                Some(unsafe { Library { $($name: std::mem::transmute::<Handle, _>($name),)* } })
            }
        }
    };
}

library! {
    av_malloc: fn(usize) -> Handle;
    av_freep: fn(Handle);
    av_log_set_level: fn(c_int);
    av_dict_set: fn(*mut Handle, *const c_char, *const c_char, c_int) -> c_int;
    av_dict_free: fn(*mut Handle);
    av_frame_alloc: fn() -> Handle;
    av_frame_free: fn(*mut Handle);
    av_channel_layout_default: fn(Handle, c_int);
    av_display_rotation_get: fn(Handle) -> f64;
    av_packet_alloc: fn() -> Handle;
    av_packet_free: fn(*mut Handle);
    av_packet_unref: fn(Handle);
    avio_alloc_context: fn(*mut u8, c_int, c_int, Handle, ReadCall, Handle, Option<SeekCall>) -> Handle;
    avio_context_free: fn(*mut Handle);
    avformat_alloc_context: fn() -> Handle;
    avformat_open_input: fn(*mut Handle, *const c_char, Handle, *mut Handle) -> c_int;
    avformat_find_stream_info: fn(Handle, Handle) -> c_int;
    avformat_close_input: fn(*mut Handle);
    av_find_best_stream: fn(Handle, c_int, c_int, c_int, *mut Handle, c_int) -> c_int;
    av_read_frame: fn(Handle, Handle) -> c_int;
    av_seek_frame: fn(Handle, c_int, i64, c_int) -> c_int;
    avcodec_find_decoder: fn(c_int) -> Handle;
    avcodec_find_decoder_by_name: fn(*const c_char) -> Handle;
    avcodec_alloc_context3: fn(Handle) -> Handle;
    avcodec_parameters_alloc: fn() -> Handle;
    avcodec_parameters_free: fn(*mut Handle);
    av_new_packet: fn(Handle, c_int) -> c_int;
    avcodec_free_context: fn(*mut Handle);
    avcodec_parameters_to_context: fn(Handle, Handle) -> c_int;
    avcodec_open2: fn(Handle, Handle, *mut Handle) -> c_int;
    avcodec_send_packet: fn(Handle, Handle) -> c_int;
    avcodec_receive_frame: fn(Handle, Handle) -> c_int;
    avcodec_flush_buffers: fn(Handle);
    sws_getCachedContext: fn(Handle, c_int, c_int, c_int, c_int, c_int, c_int, c_int, Handle, Handle, *const f64) -> Handle;
    sws_getCoefficients: fn(c_int) -> *const c_int;
    sws_setColorspaceDetails: fn(Handle, *const c_int, c_int, *const c_int, c_int, c_int, c_int, c_int) -> c_int;
    sws_scale: fn(Handle, *const *const u8, *const c_int, c_int, c_int, *const *mut u8, *const c_int) -> c_int;
    sws_freeContext: fn(Handle);
    swr_alloc_set_opts2: fn(*mut Handle, Handle, c_int, c_int, Handle, c_int, c_int, c_int, Handle) -> c_int;
    swr_init: fn(Handle) -> c_int;
    swr_convert: fn(Handle, *const *mut u8, c_int, *const *const u8, c_int) -> c_int;
    swr_free: fn(*mut Handle);
}

fn find(files: &[Handle], name: &str) -> Option<Handle> {
    let found = files.iter().map(|file| unsafe { libc::dlsym(*file, name.as_ptr().cast()) });

    found.into_iter().find(|symbol| !symbol.is_null())
}

unsafe fn read<T: Copy>(from: Handle, offset: usize) -> T {
    unsafe { ptr::read_unaligned(from.cast::<u8>().add(offset).cast()) }
}

unsafe fn write<T>(to: Handle, offset: usize, value: T) {
    unsafe { ptr::write_unaligned(to.cast::<u8>().add(offset).cast(), value) }
}

fn at(from: Handle, offset: usize) -> Handle {
    unsafe { from.cast::<u8>().add(offset).cast() }
}

fn ratio(from: Handle, offset: usize) -> f64 {
    let (top, bottom) = unsafe { (read::<c_int>(from, offset), read::<c_int>(from, offset + 4)) };

    match bottom {
        0 => 0.0,
        _ => top as f64 / bottom as f64,
    }
}

impl Library {
    pub fn load() -> Option<Library> {
        let files: Vec<Handle> =
            VERSIONS.iter().map(|(name, _)| unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) }).collect();
        if files.iter().any(|file| file.is_null()) {
            return None;
        }

        let probes = ["avutil_version\0", "swresample_version\0", "avcodec_version\0", "avformat_version\0", "swscale_version\0"];
        let is_right = probes.iter().zip(VERSIONS).all(|(probe, (_, major))| {
            let version = find(&files, probe).map(|symbol| unsafe {
                std::mem::transmute::<Handle, unsafe extern "C" fn() -> c_uint>(symbol)()
            });

            version.is_some_and(|version| version >> 16 == major)
        });
        let library = Library::bind(&files).filter(|_| is_right)?;
        unsafe { (library.av_log_set_level)(-8) };

        Some(library)
    }
}

pub trait Source {
    fn read(&mut self, space: &mut [u8]) -> i32;
    fn seek(&mut self, to: i64, from: i32) -> i64;
}

pub trait Opener {
    fn open(&self, address: &str) -> Option<Box<dyn Source>>;
}

unsafe extern "C" fn read_source(source: Handle, space: *mut u8, size: c_int) -> c_int {
    let source = unsafe { &mut *source.cast::<Box<dyn Source>>() };

    source.read(unsafe { std::slice::from_raw_parts_mut(space, size.max(0) as usize) })
}

unsafe extern "C" fn seek_source(source: Handle, to: i64, from: c_int) -> i64 {
    let source = unsafe { &mut *source.cast::<Box<dyn Source>>() };

    source.seek(to, from)
}

struct Doorway {
    library: &'static Library,
    opener: Box<dyn Opener>,
}

fn open_io(library: &Library, source: Box<dyn Source>) -> Handle {
    let boxed = Box::into_raw(Box::new(source));

    unsafe {
        let buffer = (library.av_malloc)(IO_BUFFER).cast();

        (library.avio_alloc_context)(buffer, IO_BUFFER as c_int, 0, boxed.cast(), read_source, ptr::null_mut(), Some(seek_source))
    }
}

fn close_io(library: &Library, mut io: Handle) {
    if io.is_null() {
        return;
    }

    unsafe {
        drop(Box::from_raw(read::<*mut Box<dyn Source>>(io, 40)));
        (library.av_freep)(at(io, 8));
        (library.avio_context_free)(&mut io);
    }
}

unsafe extern "C" fn open_nested(context: Handle, io: *mut Handle, url: *const c_char, _: c_int, _: *mut Handle) -> c_int {
    let doorway = unsafe { &*read::<*const Doorway>(context, 416) };
    let address = unsafe { CStr::from_ptr(url) }.to_string_lossy();
    let Some(source) = doorway.opener.open(&address) else {
        return FAILED;
    };

    unsafe { *io = open_io(doorway.library, source) };

    0
}

unsafe extern "C" fn close_nested(context: Handle, io: Handle) -> c_int {
    let doorway = unsafe { &*read::<*const Doorway>(context, 416) };
    close_io(doorway.library, io);

    0
}

pub struct Picture {
    library: &'static Library,
    frame: Handle,
    pub time: f64,
}

unsafe impl Send for Picture {}

impl Drop for Picture {
    fn drop(&mut self) {
        unsafe { (self.library.av_frame_free)(&mut self.frame) };
    }
}

pub struct Scaler {
    library: &'static Library,
    context: Handle,
}

unsafe impl Send for Scaler {}

impl Drop for Scaler {
    fn drop(&mut self) {
        unsafe { (self.library.sws_freeContext)(self.context) };
    }
}

impl Scaler {
    pub fn new(library: &'static Library) -> Scaler {
        Scaler { library, context: ptr::null_mut() }
    }

    pub fn draw(&mut self, picture: &Picture, width: u32, height: u32, out: *mut u8) -> bool {
        let frame = picture.frame;
        let (from_width, from_height, format) = unsafe { (read::<c_int>(frame, 104), read::<c_int>(frame, 108), read::<c_int>(frame, 116)) };
        let nothing = ptr::null_mut();
        let library = self.library;
        self.context = unsafe {
            (library.sws_getCachedContext)(
                self.context, from_width, from_height, format, width as c_int, height as c_int, RGBA, BILINEAR, nothing, nothing, ptr::null(),
            )
        };
        if self.context.is_null() {
            return false;
        }

        let (space, range) = unsafe { (read::<c_int>(frame, 308), read::<c_int>(frame, 296)) };
        let is_wide = space == 1 || space == 2 && from_height >= 720;
        let table = match is_wide {
            true => 1,
            false => 5,
        };
        let stride = [width as c_int * 4, 0, 0, 0];
        let planes = [out, ptr::null_mut(), ptr::null_mut(), ptr::null_mut()];
        unsafe {
            let (from, to) = ((library.sws_getCoefficients)(table), (library.sws_getCoefficients)(5));
            (library.sws_setColorspaceDetails)(self.context, from, (range == 2) as c_int, to, 1, 0, 1 << 16, 1 << 16);
            let (data, lines) = (at(frame, 0).cast(), at(frame, 64).cast());

            (library.sws_scale)(self.context, data, lines, 0, from_height, planes.as_ptr(), stride.as_ptr()) > 0
        }
    }
}

pub struct Decoder {
    library: &'static Library,
    handle: Handle,
    unit: f64,
    start: f64,
    is_picture: bool,
    resampler: Handle,
    resampled_from: (c_int, c_int, c_int),
}

unsafe impl Send for Decoder {}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe {
            (self.library.avcodec_free_context)(&mut self.handle);
            (self.library.swr_free)(&mut self.resampler);
        }
    }
}

struct Track {
    index: c_int,
    decoder: Decoder,
}

pub enum Piece {
    Picture(Picture),
    Sound { time: f64, samples: Vec<f32> },
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Shape {
    pub width: u32,
    pub height: u32,
    pub duration: f64,
    pub has_sound: bool,
    pub turns: u8,
}

pub struct Film {
    library: &'static Library,
    context: Handle,
    io: Handle,
    _doorway: Box<Doorway>,
    picture: Option<Track>,
    sound: Option<Track>,
    packet: Handle,
    pub shape: Shape,
}

unsafe impl Send for Film {}

impl Drop for Film {
    fn drop(&mut self) {
        let library = self.library;
        unsafe {
            (library.av_packet_free)(&mut self.packet);
            (library.avformat_close_input)(&mut self.context);
        }
        close_io(library, self.io);
    }
}

impl Film {
    pub fn open(library: &'static Library, address: &str, opener: Box<dyn Opener>) -> Option<Film> {
        let source = opener.open(address)?;
        let io = open_io(library, source);
        let doorway = Box::new(Doorway { library, opener });
        let name = CString::new(address).ok()?;
        let context = unsafe { (library.avformat_alloc_context)() };
        unsafe {
            write(context, 32, io);
            write(context, 128, read::<c_int>(context, 128) | CUSTOM_IO);
            write(context, 416, &*doorway as *const Doorway);
            write(context, 448, open_nested as OpenCall);
            write(context, 456, close_nested as CloseCall);
            write(context, 136, 1_500_000i64);
            write(context, 144, 3_000_000i64);
        }

        let mut film = Film {
            library,
            context,
            io,
            _doorway: doorway,
            picture: None,
            sound: None,
            packet: unsafe { (library.av_packet_alloc)() },
            shape: Shape::default(),
        };
        let is_open = unsafe {
            let mut options = ptr::null_mut();
            for (key, value) in [(c"allowed_extensions", c"ALL"), (c"allowed_segment_extensions", c"ALL"), (c"extension_picky", c"0")] {
                (library.av_dict_set)(&mut options, key.as_ptr(), value.as_ptr(), 0);
            }

            let opened = (library.avformat_open_input)(&mut film.context, name.as_ptr(), ptr::null_mut(), &mut options);
            (library.av_dict_free)(&mut options);

            opened >= 0 && (library.avformat_find_stream_info)(film.context, ptr::null_mut()) >= 0
        };
        if !is_open {
            return None;
        }

        film.picture = film.track(VIDEO);
        film.sound = film.track(AUDIO);
        film.skip_other_tracks();
        film.measure();

        (film.picture.is_some() || film.sound.is_some()).then_some(film)
    }

    fn stream(&self, index: c_int) -> Handle {
        unsafe { read(read::<Handle>(self.context, 48), index as usize * 8) }
    }

    fn track(&self, kind: c_int) -> Option<Track> {
        let library = self.library;
        let index = unsafe { (library.av_find_best_stream)(self.context, kind, -1, -1, ptr::null_mut(), 0) };
        if index < 0 {
            return None;
        }

        let stream = self.stream(index);
        let parameters: Handle = unsafe { read(stream, 16) };
        if kind == VIDEO && unsafe { read::<c_int>(stream, 64) } & ATTACHED_PICTURE != 0 {
            return None;
        }

        let start: i64 = unsafe { read(self.context, 96) };
        let start = match start {
            NO_TIME => 0.0,
            start => start as f64 / 1e6,
        };
        let decoder = Decoder::open(library, parameters, kind == VIDEO)?;

        Some(Track { index, decoder: Decoder { unit: ratio(stream, 32), start, ..decoder } })
    }

    fn skip_other_tracks(&self) {
        let used: Vec<c_int> = [&self.picture, &self.sound].into_iter().flatten().map(|track| track.index).collect();
        let count: c_uint = unsafe { read(self.context, 44) };
        for index in (0..count as c_int).filter(|index| !used.contains(index)) {
            unsafe { write::<c_int>(self.stream(index), 68, SKIP_ALL) };
        }
    }

    fn measure(&mut self) {
        let duration: i64 = unsafe { read(self.context, 104) };
        self.shape.duration = match duration > 0 {
            true => duration as f64 / 1e6,
            false => f64::INFINITY,
        };
        self.shape.has_sound = self.sound.is_some();
        let Some(track) = &self.picture else {
            return;
        };

        let stream = self.stream(track.index);
        let parameters: Handle = unsafe { read(stream, 16) };
        let (width, height): (c_int, c_int) = unsafe { (read(parameters, 72), read(parameters, 76)) };
        let stretch = [ratio(stream, 72), ratio(parameters, 80)].into_iter().find(|ratio| *ratio > 0.0).unwrap_or(1.0);
        self.shape.width = (width as f64 * stretch).round() as u32;
        self.shape.height = height as u32;
        self.shape.turns = self.turns(parameters);
    }

    fn turns(&self, parameters: Handle) -> u8 {
        let (list, count): (Handle, c_int) = unsafe { (read(parameters, 32), read(parameters, 40)) };
        for index in 0..count as usize {
            let entry = at(list, index * 24);
            if unsafe { read::<c_int>(entry, 16) } == DISPLAY_MATRIX {
                let angle = unsafe { (self.library.av_display_rotation_get)(read(entry, 0)) };

                return ((-angle / 90.0).round() as i32).rem_euclid(4) as u8;
            }
        }

        0
    }

    pub fn seek(&mut self, to: f64) {
        let tracks = || [&self.picture, &self.sound].into_iter().flatten();
        let start = tracks().next().map_or(0.0, |track| track.decoder.start);
        let target = ((to + start) * 1e6) as i64;
        unsafe {
            write::<c_int>(self.io, 84, 0);
            write::<c_int>(self.io, 80, 0);
            (self.library.av_seek_frame)(self.context, -1, target, 1);
        }

        for track in [&mut self.picture, &mut self.sound].into_iter().flatten() {
            track.decoder.flush();
        }
    }

    pub fn next(&mut self, out: &mut Vec<Piece>) -> bool {
        let code = unsafe { (self.library.av_read_frame)(self.context, self.packet) };
        if code == TRY_AGAIN {
            return true;
        }

        if code < 0 {
            for track in [&mut self.picture, &mut self.sound].into_iter().flatten() {
                track.decoder.decode(ptr::null_mut(), out);
            }

            return false;
        }

        let index: c_int = unsafe { read(self.packet, 36) };
        let track = [&mut self.picture, &mut self.sound].into_iter().flatten().find(|track| track.index == index);
        if let Some(track) = track {
            track.decoder.decode(self.packet, out);
        }

        unsafe { (self.library.av_packet_unref)(self.packet) };

        true
    }

}

impl Decoder {
    fn open(library: &'static Library, parameters: Handle, is_picture: bool) -> Option<Decoder> {
        let (id, height) = unsafe { (read::<c_int>(parameters, 4), read::<c_int>(parameters, 76)) };
        let named = match id {
            139 => c"vp8",
            167 => c"vp9",
            225 => c"libdav1d",
            _ => c"",
        };
        unsafe {
            let mut codec = (library.avcodec_find_decoder_by_name)(named.as_ptr());
            if codec.is_null() {
                codec = (library.avcodec_find_decoder)(id);
            }

            if codec.is_null() {
                return None;
            }

            let mut handle = (library.avcodec_alloc_context3)(codec);
            (library.avcodec_parameters_to_context)(handle, parameters);
            let threads = match height {
                _ if !is_picture => 1,
                0..=800 => 1,
                801..=1200 => 2,
                _ => 4,
            };
            write::<c_int>(handle, 656, threads);
            if (library.avcodec_open2)(handle, codec, ptr::null_mut()) < 0 {
                (library.avcodec_free_context)(&mut handle);

                return None;
            }

            let resampler = ptr::null_mut();

            Some(Decoder { library, handle, unit: 1e-6, start: 0.0, is_picture, resampler, resampled_from: (0, 0, 0) })
        }
    }

    pub fn from_setup(library: &'static Library, setup: &Setup) -> Option<Decoder> {
        let (kind, id) = match setup.coding {
            Coding::H264 => (VIDEO, 27),
            Coding::Aac => (AUDIO, 86018),
        };
        unsafe {
            let mut parameters = (library.avcodec_parameters_alloc)();
            let extra: *mut u8 = (library.av_malloc)(setup.extra.len() + PADDING).cast();
            if parameters.is_null() || extra.is_null() {
                return None;
            }

            ptr::write_bytes(extra, 0, setup.extra.len() + PADDING);
            ptr::copy_nonoverlapping(setup.extra.as_ptr(), extra, setup.extra.len());
            write::<c_int>(parameters, 0, kind);
            write::<c_int>(parameters, 4, id);
            write(parameters, 16, extra);
            write(parameters, 24, setup.extra.len() as c_int);
            write(parameters, 72, setup.width as c_int);
            write(parameters, 76, setup.height as c_int);
            let decoder = Decoder::open(library, parameters, kind == VIDEO);
            (library.avcodec_parameters_free)(&mut parameters);

            decoder
        }
    }

    pub fn feed(&mut self, data: &[u8], sample: &Sample, out: &mut Vec<Piece>) {
        unsafe {
            let mut packet = (self.library.av_packet_alloc)();
            if (self.library.av_new_packet)(packet, data.len() as c_int) == 0 {
                ptr::copy_nonoverlapping(data.as_ptr(), read(packet, 24), data.len());
                write(packet, 8, (sample.start * 1e6).round() as i64);
                write(packet, 16, (sample.decode * 1e6).round() as i64);
                write(packet, 40, sample.is_key as c_int);
                self.decode(packet, out);
            }

            (self.library.av_packet_free)(&mut packet);
        }
    }

    pub fn finish(&mut self, out: &mut Vec<Piece>) {
        self.decode(ptr::null_mut(), out);
        self.flush();
    }

    pub fn flush(&mut self) {
        unsafe {
            (self.library.avcodec_flush_buffers)(self.handle);
            (self.library.swr_free)(&mut self.resampler);
        }
    }

    fn decode(&mut self, packet: Handle, out: &mut Vec<Piece>) {
        let (decoder, unit) = (self.handle, self.unit);
        let library = self.library;
        unsafe { (library.avcodec_send_packet)(decoder, packet) };
        loop {
            let mut frame = unsafe { (library.av_frame_alloc)() };
            if unsafe { (library.avcodec_receive_frame)(decoder, frame) } < 0 {
                unsafe { (library.av_frame_free)(&mut frame) };
                return;
            }

            let stamp: i64 = unsafe { read(frame, 320) };
            let time = match stamp {
                NO_TIME => f64::NAN,
                stamp => stamp as f64 * unit - self.start,
            };
            let picture = Picture { library, frame, time };
            if self.is_picture {
                out.push(Piece::Picture(picture));
                continue;
            }

            out.push(Piece::Sound { time, samples: self.resample(frame) });
        }
    }

    fn resample(&mut self, frame: Handle) -> Vec<f32> {
        let library = self.library;
        let (count, format, rate): (c_int, c_int, c_int) = unsafe { (read(frame, 112), read(frame, 116), read(frame, 192)) };
        let layout = at(frame, 408);
        let channels: c_int = unsafe { read(layout, 4) };
        if self.resampler.is_null() || self.resampled_from != (format, rate, channels) {
            let mut stereo = [0u64; 3];
            unsafe {
                (library.av_channel_layout_default)(stereo.as_mut_ptr().cast(), 2);
                let (to, nothing) = (stereo.as_mut_ptr().cast(), ptr::null_mut());
                (library.swr_free)(&mut self.resampler);
                (library.swr_alloc_set_opts2)(&mut self.resampler, to, FLOATS, RATE, layout, format, rate, 0, nothing);
                if self.resampler.is_null() || (library.swr_init)(self.resampler) < 0 {
                    (library.swr_free)(&mut self.resampler);

                    return Vec::new();
                }
            }
            self.resampled_from = (format, rate, channels);
        }

        let room = (count as i64 * RATE as i64 / rate.max(1) as i64) as usize + 256;
        let mut samples = vec![0f32; room * 2];
        let space = [samples.as_mut_ptr().cast::<u8>()];
        let input = unsafe { read::<*const *const u8>(frame, 96) };
        let made = unsafe { (library.swr_convert)(self.resampler, space.as_ptr(), room as c_int, input, count) };
        samples.truncate(made.max(0) as usize * 2);

        samples
    }
}

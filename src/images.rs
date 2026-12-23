use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use resvg::usvg;
use tiny_skia::{Pixmap, Transform};

use crate::vectors::INLINE_HEAD;
use crate::canvas::resample;
use crate::layout::ImageSizes;

const ORIENTATION_TAG: u16 = 0x0112;
const MAX_PIXELS: u64 = 80_000_000;
const MAX_VARIANTS: usize = 6;
const TINY_SIDE: f32 = 4.0;

enum State {
    Requested,
    Failed,
    Ready { bytes: Arc<[u8]>, natural: Option<Natural> },
}

#[derive(Clone, Copy)]
pub struct Natural {
    pub size: (f32, f32),
    pub only_ratio: bool,
}

impl Natural {
    fn fixed(width: f32, height: f32) -> Self {
        Self { size: (width, height), only_ratio: false }
    }

    pub fn of_svg(width: Option<&str>, height: Option<&str>, view_box: Option<&str>) -> Self {
        let number = |side: Option<&str>| side?.trim().trim_end_matches("px").parse::<f32>().ok();
        let numbers = view_box.unwrap_or("").split([' ', ',']).filter_map(|part| part.parse().ok());
        let view: Vec<f32> = numbers.collect();
        let boxed = match view[..] {
            [_, _, width, height] if width > 0.0 && height > 0.0 => Some((width, height)),
            _ => None,
        };
        let size = match (number(width), number(height), boxed) {
            (Some(width), Some(height), _) => (width, height),
            (Some(width), None, Some(boxed)) => (width, width * boxed.1 / boxed.0),
            (None, Some(height), Some(boxed)) => (height * boxed.0 / boxed.1, height),
            (None, None, Some(boxed)) => return Self { size: boxed, only_ratio: true },
            (width, height, None) => (width.unwrap_or(300.0), height.unwrap_or(150.0)),
        };

        Self::fixed(size.0, size.1)
    }
}

struct Variant {
    image: Rc<Pixmap>,
    last_used: Cell<u64>,
}

struct Entry {
    state: State,
    decoded: RefCell<Vec<Variant>>,
    pending: Cell<Option<(u32, u32)>>,
    last_used: Cell<u64>,
}

#[derive(Default)]
pub struct ImageStore {
    entries: HashMap<String, Entry>,
    decoding: Cell<usize>,
    clock: Cell<u64>,
    wanted: RefCell<Vec<DecodeRequest>>,
    missing: RefCell<Vec<String>>,
    frames: HashMap<String, Frame>,
    open: HashSet<String>,
    shared: HashMap<String, bool>,
}

struct Frame {
    size: (f32, f32),
    image: Option<Rc<Pixmap>>,
}

pub struct DecodeRequest {
    pub url: String,
    pub bytes: Arc<[u8]>,
    pub width: u32,
    pub height: u32,
}

impl ImageSizes for ImageStore {
    fn natural_size(&self, url: &str) -> Option<(f32, f32)> {
        if let Some(frame) = self.frames.get(url) {
            return Some(frame.size);
        }

        match &self.entries.get(url)?.state {
            State::Ready { natural, .. } => natural.map(|natural| natural.size),
            _ => None,
        }
    }

    fn has_only_ratio(&self, url: &str) -> bool {
        let state = self.entries.get(url).map(|entry| &entry.state);

        matches!(state, Some(State::Ready { natural: Some(natural), .. }) if natural.only_ratio)
    }

    fn has_failed(&self, url: &str) -> bool {
        self.entries.get(url).is_some_and(|entry| matches!(entry.state, State::Failed))
    }
}

impl ImageStore {
    pub fn set_frame_size(&mut self, name: &str, size: (f32, f32)) {
        self.frames.entry(name.to_string()).or_insert(Frame { size, image: None }).size = size;
    }

    pub fn drop_frame(&mut self, name: &str) {
        self.frames.remove(name);
    }

    pub fn show(&mut self, name: &str, image: Rc<Pixmap>) {
        if let Some(frame) = self.frames.get_mut(name) {
            frame.image = Some(image);
        }
    }

    pub fn put_frames_away(&mut self) {
        self.frames.values_mut().for_each(|frame| frame.image = None);
    }

    pub fn set_open(&mut self, url: &str) {
        self.open.insert(url.to_string());
    }

    pub fn share(&mut self, url: &str, with_cookies: bool) {
        let is_new = self.shared.insert(url.to_string(), with_cookies).is_none();
        if is_new && !self.open.contains(url) && self.is_settled(url).is_some() {
            self.entries.remove(url);
        }
    }

    pub fn shared(&self, url: &str) -> Option<bool> {
        self.shared.get(url).copied()
    }

    pub fn is_open(&self, url: &str) -> bool {
        self.open.contains(url)
    }

    pub fn decode_now(&self, url: &str) -> Option<Pixmap> {
        let State::Ready { bytes, natural } = &self.entries.get(url)?.state else {
            return None;
        };

        let (width, height) = (*natural)?.size;

        decode(bytes, (width as u32).max(1), (height as u32).max(1))
    }

    pub fn note(&self, url: &str) {
        if self.frames.contains_key(url) {
            return;
        }

        let mut missing = self.missing.borrow_mut();
        if !self.entries.contains_key(url) && !missing.iter().any(|known| known == url) {
            missing.push(url.to_string());
        }
    }

    pub fn is_settled(&self, url: &str) -> Option<bool> {
        match self.entries.get(url)?.state {
            State::Requested => None,
            State::Failed => Some(false),
            State::Ready { .. } => Some(true),
        }
    }

    pub fn take_missing(&self) -> Vec<String> {
        self.missing.take()
    }

    fn insert(&mut self, url: &str, state: State) {
        let entry = Entry {
            state,
            decoded: RefCell::default(),
            pending: Cell::new(None),
            last_used: Cell::new(self.clock.get()),
        };
        self.entries.insert(url.to_string(), entry);
    }

    pub fn request(&mut self, url: &str) {
        self.insert(url, State::Requested);
    }

    pub fn fail(&mut self, url: &str) {
        self.insert(url, State::Failed);
    }

    pub fn supply(&mut self, url: &str, bytes: Vec<u8>) {
        let Some(natural) = probe(&bytes) else {
            self.fail(url);
            return;
        };

        self.insert(url, State::Ready { bytes: bytes.into(), natural: Some(natural) });
    }

    pub fn supply_svg(&mut self, url: &str, markup: String, natural: Option<Natural>) {
        let unchanged = matches!(
            self.entries.get(url),
            Some(Entry { state: State::Ready { bytes, .. }, .. }) if **bytes == *markup.as_bytes()
        );
        if !unchanged {
            self.insert(url, State::Ready { bytes: markup.into_bytes().into(), natural });
        }
    }

    pub fn tick(&self) {
        self.clock.set(self.clock.get() + 1);
    }

    pub fn get(&self, url: &str, width: u32, height: u32) -> Option<Rc<Pixmap>> {
        if width == 0 || height == 0 {
            return None;
        }

        if let Some(frame) = self.frames.get(url) {
            return frame.image.as_ref().and_then(|image| stretched(image, width, height));
        }

        self.note(url);

        let entry = self.entries.get(url)?;
        let now = self.clock.get();
        entry.last_used.set(now);
        let decoded = entry.decoded.borrow();
        let exact = decoded.iter().find(|variant| variant.image.width() == width && variant.image.height() == height);
        if let Some(variant) = exact {
            variant.last_used.set(now);
            return Some(variant.image.clone());
        }

        let State::Ready { bytes, natural } = &entry.state else {
            return None;
        };

        let natural = natural.map(|natural| natural.size);
        let is_tiny = natural.is_some_and(|(w, h)| w <= TINY_SIDE && h <= TINY_SIDE);
        let size = match (is_tiny, natural) {
            (true, Some((w, h))) => (w.max(1.0) as u32, h.max(1.0) as u32),
            _ => (width, height),
        };
        let is_decoded = is_tiny && !decoded.is_empty();
        if entry.pending.get() != Some(size) && !is_decoded && decoded.len() < MAX_VARIANTS {
            entry.pending.set(Some(size));
            self.decoding.set(self.decoding.get() + 1);
            let request = DecodeRequest { url: url.to_string(), bytes: bytes.clone(), width: size.0, height: size.1 };
            self.wanted.borrow_mut().push(request);
        }

        let closest = decoded.last()?;
        closest.last_used.set(now);

        resample(closest.image.as_ref().as_ref(), width, height).map(Rc::new)
    }

    pub fn is_decoding(&self) -> bool {
        self.decoding.get() > 0
    }

    pub fn take_wanted(&self) -> Vec<DecodeRequest> {
        self.wanted.take()
    }

    pub fn decoded(&mut self, url: &str, width: u32, height: u32, image: Option<Pixmap>) {
        self.decoding.set(self.decoding.get().saturating_sub(1));
        let Some(entry) = self.entries.get(url) else {
            return;
        };

        if entry.pending.get() == Some((width, height)) && image.is_some() {
            entry.pending.set(None);
        }

        let Some(image) = image else {
            return;
        };

        let now = self.clock.get();
        let mut decoded = entry.decoded.borrow_mut();
        decoded.retain(|variant| variant.last_used.get() + 2 >= now);
        decoded.push(Variant { image: Rc::new(image), last_used: Cell::new(now) });
    }

    pub fn evict(&mut self, keep_ticks: u64) -> bool {
        let oldest = self.clock.get().saturating_sub(keep_ticks);
        let mut freed = false;
        for entry in self.entries.values() {
            let idle = entry.last_used.get() < oldest && !entry.decoded.borrow().is_empty();
            if idle {
                entry.decoded.take();
                freed = true;
            }
        }

        freed
    }

}

fn stretched(image: &Rc<Pixmap>, width: u32, height: u32) -> Option<Rc<Pixmap>> {
    if image.width() == width && image.height() == height {
        return Some(image.clone());
    }

    let mut output = Pixmap::new(width, height)?;
    let transform = Transform::from_scale(width as f32 / image.width() as f32, height as f32 / image.height() as f32);
    let paint = tiny_skia::PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..Default::default() };
    output.draw_pixmap(0, 0, (**image).as_ref(), &paint, transform, None);

    Some(Rc::new(output))
}

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
    Ico,
    Svg,
}

fn sniff(bytes: &[u8]) -> Option<Format> {
    if bytes.starts_with(b"\x89PNG") {
        return Some(Format::Png);
    }

    if bytes.starts_with(b"\xff\xd8") {
        return Some(Format::Jpeg);
    }

    if bytes.starts_with(b"GIF8") {
        return Some(Format::Gif);
    }

    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some(Format::Webp);
    }

    if bytes.starts_with(b"\0\0\x01\0") {
        return Some(Format::Ico);
    }

    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]);

    (head.contains("<svg") || head.contains("<?xml")).then_some(Format::Svg)
}

fn svg_tree(bytes: &[u8]) -> Option<usvg::Tree> {
    let mut resolvers = usvg::Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|_, _, _| None);

    usvg::Tree::from_data(bytes, &usvg::Options::default(), &resolvers).ok()
}

fn svg_sides(bytes: &[u8]) -> Option<Natural> {
    let text = std::str::from_utf8(bytes).ok()?;
    let options = usvg::roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() };
    let document = usvg::roxmltree::Document::parse_with_options(text, options).ok()?;
    let root = document.root_element();

    Some(Natural::of_svg(root.attribute("width"), root.attribute("height"), root.attribute("viewBox")))
}

fn probe(bytes: &[u8]) -> Option<Natural> {
    let size = match sniff(bytes)? {
        Format::Png => {
            let reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().ok()?;

            (reader.info().width, reader.info().height)
        }
        Format::Jpeg => {
            let mut decoder = zune_jpeg::JpegDecoder::new(zune_jpeg::zune_core::bytestream::ZCursor::new(bytes));
            decoder.decode_headers().ok()?;
            let (width, height) = decoder.dimensions()?;

            match orientation(decoder.exif().map_or(&[], |exif| exif)) >= 5 {
                true => (height as u32, width as u32),
                false => (width as u32, height as u32),
            }
        }
        Format::Webp => image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?.dimensions(),
        Format::Gif => {
            let decoder = gif::DecodeOptions::new().read_info(bytes).ok()?;

            (decoder.width() as u32, decoder.height() as u32)
        }
        Format::Ico => (32, 32),
        Format::Svg => {
            let size = svg_tree(bytes)?.size();
            let natural = svg_sides(bytes).unwrap_or(Natural::fixed(size.width(), size.height()));

            return Some(natural);
        }
    };

    (size.0 as u64 * size.1 as u64 <= MAX_PIXELS).then_some(Natural::fixed(size.0 as f32, size.1 as f32))
}

pub fn decode(bytes: &[u8], width: u32, height: u32) -> Option<Pixmap> {
    let format = sniff(bytes)?;
    if format == Format::Svg {
        return draw_svg(bytes, width, height);
    }

    probe(bytes)?;
    let full = match format {
        Format::Png => decode_png(bytes)?,
        Format::Jpeg => decode_jpeg(bytes)?,
        Format::Webp => decode_webp(bytes)?,
        Format::Ico => decode_ico(bytes, width)?,
        _ => decode_gif(bytes)?,
    };
    if full.width() == width && full.height() == height {
        return Some(full);
    }

    resample(full.as_ref(), width, height)
}

fn word(bytes: &[u8], at: usize, size: usize) -> Option<usize> {
    let part = bytes.get(at..at + size)?;

    Some(part.iter().rev().fold(0, |value, byte| value << 8 | *byte as usize))
}

fn best_icon(bytes: &[u8], wanted: u32) -> Option<&[u8]> {
    let side = |entry: usize| match bytes[entry] {
        0 => 256,
        size => size as usize,
    };
    let entries = (0..word(bytes, 4, 2)?).map(|index| 6 + index * 16).filter(|entry| entry + 16 <= bytes.len());
    let rank = |entry: &usize| (side(*entry).abs_diff(wanted as usize), usize::MAX - word(bytes, entry + 6, 2).unwrap_or(0));
    let entry = entries.min_by_key(rank)?;
    let start = word(bytes, entry + 12, 4)?;

    bytes.get(start..start + word(bytes, entry + 8, 4)?)
}

fn decode_ico(bytes: &[u8], wanted: u32) -> Option<Pixmap> {
    let icon = best_icon(bytes, wanted)?;
    if icon.starts_with(b"\x89PNG") {
        return decode_png(icon);
    }

    let (header, width, height) = (word(icon, 0, 4)?, word(icon, 4, 4)?, word(icon, 8, 4)? / 2);
    let depth = word(icon, 14, 2)?;
    if width == 0 || height == 0 || width > 256 || height > 256 || !matches!(depth, 1 | 4 | 8 | 24 | 32) {
        return None;
    }

    let colors = match (depth, word(icon, 32, 4)?) {
        (24 | 32, _) => 0,
        (_, 0) => 1 << depth,
        (_, count) => count.min(256),
    };
    let start = header + colors * 4;
    let stride = (width * depth).div_ceil(32) * 4;
    let mask_start = start + stride * height;
    let mask_stride = width.div_ceil(32) * 4;
    let mut data = Vec::with_capacity(width * height * 4);
    for y in (0..height).rev() {
        for x in 0..width {
            let row = start + y * stride;
            let color = match depth {
                24 | 32 => row + x * depth / 8,
                _ => {
                    let shift = 8 - depth - x * depth % 8;
                    let index = (*icon.get(row + x * depth / 8)? as usize >> shift) & ((1 << depth) - 1);

                    header + index * 4
                }
            };
            let masked = icon.get(mask_start + y * mask_stride + x / 8).is_some_and(|byte| byte >> (7 - x % 8) & 1 == 1);
            let alpha = match depth {
                32 => *icon.get(color + 3)?,
                _ => (!masked) as u8 * 255,
            };
            data.extend([*icon.get(color + 2)?, *icon.get(color + 1)?, *icon.get(color)?, alpha]);
        }
    }

    from_pixels(width as u32, height as u32, &data, 4)
}

fn draw_svg(bytes: &[u8], width: u32, height: u32) -> Option<Pixmap> {
    let sized = bytes.strip_prefix(INLINE_HEAD.as_bytes()).map(|rest| [format!("<svg width=\"{width}\" height=\"{height}\"").as_bytes(), rest].concat());
    let tree = svg_tree(sized.as_deref().unwrap_or(bytes))?;
    let mut output = Pixmap::new(width, height)?;
    let scale_x = width as f32 / tree.size().width();
    let scale_y = height as f32 / tree.size().height();
    resvg::render(&tree, Transform::from_scale(scale_x, scale_y), &mut output.as_mut());

    Some(output)
}

fn from_pixels(width: u32, height: u32, data: &[u8], channels: usize) -> Option<Pixmap> {
    let mut output = Pixmap::new(width, height)?;
    for (target, source) in output.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(data.chunks_exact(channels)) {
        let (color, alpha) = match channels {
            1 => ([source[0]; 3], 255),
            2 => ([source[0]; 3], source[1]),
            3 => ([source[0], source[1], source[2]], 255),
            _ => ([source[0], source[1], source[2]], source[3]),
        };
        let premultiply = |value: u8| ((value as u16 * alpha as u16 + 127) / 255) as u8;
        target.copy_from_slice(&[premultiply(color[0]), premultiply(color[1]), premultiply(color[2]), alpha]);
    }

    Some(output)
}

fn decode_png(bytes: &[u8]) -> Option<Pixmap> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;

    from_pixels(info.width, info.height, &data, info.color_type.samples())
}

fn decode_jpeg(bytes: &[u8]) -> Option<Pixmap> {
    use zune_jpeg::zune_core::bytestream::ZCursor;
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;

    let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    let data = decoder.decode().ok()?;
    let (width, height) = decoder.dimensions()?;
    let picture = from_pixels(width as u32, height as u32, &data, 3)?;

    match orientation(decoder.exif().map_or(&[], |exif| exif)) {
        1 => Some(picture),
        turn => upright(&picture, turn),
    }
}

fn orientation(exif: &[u8]) -> u16 {
    find_orientation(exif).filter(|turn| (1..=8).contains(turn)).unwrap_or(1)
}

fn find_orientation(exif: &[u8]) -> Option<u16> {
    let is_little = exif.starts_with(b"II");
    if !is_little && !exif.starts_with(b"MM") {
        return None;
    }

    let short = |at: usize| {
        let pair = exif.get(at..at.checked_add(2)?)?.try_into().ok()?;

        Some(match is_little { true => u16::from_le_bytes(pair), false => u16::from_be_bytes(pair) })
    };
    let (low, high) = match is_little { true => (4, 6), false => (6, 4) };
    let start = (short(high)? as usize) << 16 | short(low)? as usize;
    let count = short(start)? as usize;
    let entry = (0..count).map(|idx| start + 2 + idx * 12).find(|at| short(*at) == Some(ORIENTATION_TAG))?;

    short(entry + 8)
}

fn upright(picture: &Pixmap, turn: u16) -> Option<Pixmap> {
    let (width, height) = (picture.width() as usize, picture.height() as usize);
    let (wide, tall) = match turn >= 5 { true => (height, width), false => (width, height) };
    let source = picture.pixels();
    let mut out = Pixmap::new(wide as u32, tall as u32)?;
    for (idx, pixel) in out.pixels_mut().iter_mut().enumerate() {
        let (x, y) = (idx % wide, idx / wide);
        let (from_x, from_y) = match turn {
            2 => (width - 1 - x, y),
            3 => (width - 1 - x, height - 1 - y),
            4 => (x, height - 1 - y),
            5 => (y, x),
            6 => (y, height - 1 - x),
            7 => (width - 1 - y, height - 1 - x),
            _ => (width - 1 - y, x),
        };
        *pixel = source[from_y * width + from_x];
    }

    Some(out)
}

fn decode_webp(bytes: &[u8]) -> Option<Pixmap> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    let (width, height) = decoder.dimensions();
    let channels = 3 + decoder.has_alpha() as usize;
    let mut data = vec![0; decoder.output_buffer_size()?];
    decoder.read_image(&mut data).ok()?;

    from_pixels(width, height, &data, channels)
}

fn decode_gif(bytes: &[u8]) -> Option<Pixmap> {
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut decoder = options.read_info(bytes).ok()?;
    let (width, height) = (decoder.width() as usize, decoder.height() as usize);
    let frame = decoder.read_next_frame().ok()??;
    let mut data = vec![0; width * height * 4];
    let left = frame.left as usize * 4;
    for (row, line) in frame.buffer.chunks_exact(frame.width as usize * 4).enumerate() {
        let start = (row + frame.top as usize) * width * 4 + left;
        let end = (start + line.len()).min(data.len());
        data[start.min(end)..end].copy_from_slice(&line[..end - start.min(end)]);
    }

    from_pixels(width as u32, height as u32, &data, 4)
}

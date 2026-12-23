use std::cell::RefCell;
use std::rc::Rc;

use rquickjs::{Ctx, IntoJs, Object, TypedArray};
use tiny_skia::Pixmap;

use crate::broker;
use crate::dom::NodeId;
use crate::glcalls::{Bulk, CALLS, Command, FromGpu, Kind, Reply, Shape, ToGpu};
use crate::messages::Question;
use crate::natives::{Bytes, define, view};
use crate::page::Page;
use crate::sandbox::Shared;
use crate::script::on_page;
use crate::wire::Wire;

const MOST_WAITING: usize = 4 << 20;
const MOST_COMMANDS: usize = 4096;
const COMMAND_SIZE: usize = 32;
const RGBA: u32 = 0x1908;
const UNSIGNED_BYTE: u32 = 0x1401;
const FLOAT: u32 = 0x1406;

pub struct Glass {
    name: u32,
    shape: Shape,
    is_premultiplied: bool,
    waiting: Vec<Command>,
    waiting_bytes: usize,
    screen: Option<Shared>,
    serial: u32,
    is_dirty: bool,
    is_spent: bool,
    is_lost: bool,
}

#[derive(Default)]
struct Line {
    wire: Option<Wire>,
    last_name: u32,
    serial: u32,
    has_failed: bool,
}

thread_local! {
    static LINE: RefCell<Line> = RefCell::default();
}

#[derive(Default)]
struct Opened {
    is_open: bool,
    is_hardware: bool,
    extensions: String,
}

impl<'js> IntoJs<'js> for Opened {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
        let object = Object::new(ctx.clone())?;
        object.set("isOpen", self.is_open)?;
        object.set("isHardware", self.is_hardware)?;
        object.set("extensions", self.extensions)?;

        object.into_js(ctx)
    }
}

impl<'js> IntoJs<'js> for Reply {
    fn into_js(self, ctx: &Ctx<'js>) -> rquickjs::Result<rquickjs::Value<'js>> {
        let object = Object::new(ctx.clone())?;
        object.set("numbers", self.numbers)?;
        object.set("text", self.text)?;
        object.set("bytes", Bytes(self.bytes.0))?;

        object.into_js(ctx)
    }
}

impl Line {
    fn connect(&mut self) {
        if self.wire.is_some() || self.has_failed {
            return;
        }

        let file = broker::ask(Question::Graphics).and_then(|(_, files)| files.into_iter().next());
        self.wire = file.map(|file| Wire::new(file.into()));
        self.has_failed = self.wire.is_none();
        self.serial += 1;
    }

    fn open(&mut self, shape: Shape) -> Option<FromGpu> {
        self.connect();
        self.last_name += 1;
        if !self.send(&ToGpu::Open { canvas: self.last_name, shape }) {
            return None;
        }

        self.receive().map(|(message, _)| message)
    }

    fn send(&mut self, message: &ToGpu) -> bool {
        self.send_sized(message, 0)
    }

    fn send_sized(&mut self, message: &ToGpu, size: usize) -> bool {
        let is_sent = self.wire.as_ref().is_some_and(|wire| wire.send_sized(message, &[], size).is_ok());
        if !is_sent {
            self.wire = None;
        }

        is_sent
    }

    fn receive(&mut self) -> Option<(FromGpu, Option<std::os::fd::OwnedFd>)> {
        let received = self.wire.as_ref().and_then(|wire| wire.receive::<FromGpu>().ok());
        if received.is_none() {
            self.wire = None;
        }

        received.map(|received| (received.message, received.files.into_iter().next()))
    }
}

fn with_line<R>(run: impl FnOnce(&mut Line) -> R) -> R {
    LINE.with_borrow_mut(run)
}

impl Glass {
    fn is_gone(&mut self) -> bool {
        self.is_lost |= with_line(|line| line.serial != self.serial || line.wire.is_none());

        self.is_lost
    }

    fn add(&mut self, command: Command) {
        self.waiting_bytes += command.bytes.0.len();
        self.waiting.push(command);
        if self.waiting.len() >= MOST_COMMANDS || self.waiting_bytes >= MOST_WAITING {
            self.flush(false);
        }
    }

    fn flush(&mut self, wants_reply: bool) -> bool {
        if self.is_gone() {
            self.waiting.clear();
            return false;
        }

        if self.waiting.is_empty() && !wants_reply {
            return true;
        }

        let commands = std::mem::take(&mut self.waiting);
        let size = std::mem::take(&mut self.waiting_bytes) + commands.len() * COMMAND_SIZE;
        let is_sent = with_line(|line| line.send_sized(&ToGpu::Run { canvas: self.name, commands, wants_reply }, size));
        self.is_lost |= !is_sent;

        is_sent
    }

    fn ask(&mut self, command: Command) -> Option<Reply> {
        self.waiting.push(command);
        if !self.flush(true) {
            return None;
        }

        match with_line(Line::receive) {
            Some((FromGpu::Reply(reply), _)) => Some(reply),
            _ => {
                self.is_lost = true;

                None
            }
        }
    }

    fn show(&mut self, is_final: bool) -> Option<()> {
        if !self.flush(false) || !with_line(|line| line.send(&ToGpu::Show { canvas: self.name, is_final })) {
            self.is_lost = true;
            return None;
        }

        let Some((FromGpu::Shown { width, height }, file)) = with_line(Line::receive) else {
            self.is_lost = true;
            return None;
        };

        if (width, height) != (self.shape.width, self.shape.height) {
            return None;
        }

        if let Some(file) = file {
            self.screen = Shared::map(&file, width as usize * height as usize * 4).ok();
        }

        self.is_dirty = !is_final;
        self.is_spent = is_final && !self.shape.keeps;

        Some(())
    }

    pub fn blank(&self) -> Option<Rc<Pixmap>> {
        if !self.is_spent {
            return None;
        }

        let mut picture = Pixmap::new(self.shape.width, self.shape.height)?;
        if !self.shape.has_alpha {
            picture.fill(tiny_skia::Color::BLACK);
        }

        Some(Rc::new(picture))
    }

    fn copy_to(&self, image: &mut Pixmap) {
        let Some(screen) = &self.screen else {
            return;
        };

        let across = self.shape.width as usize;
        let rows = image.data_mut().chunks_exact_mut(across * 4);
        for (row, source) in rows.zip(screen.words().chunks_exact(across).rev()) {
            for (cell, word) in row.as_chunks_mut::<4>().0.iter_mut().zip(source) {
                *cell = match self.is_premultiplied {
                    true => capped(word.to_le_bytes()),
                    false => multiplied(word.to_le_bytes()),
                };
            }
        }
    }
}

fn capped([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    [r.min(a), g.min(a), b.min(a), a]
}

fn multiplied([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    let part = |value: u8| ((value as u32 * a as u32 + 127) / 255) as u8;

    [part(r), part(g), part(b), a]
}

fn plain([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    match a {
        0 => [0; 4],
        255 => [r, g, b, a],
        _ => {
            let part = |value: u8| ((value as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8;

            [part(r), part(g), part(b), a]
        }
    }
}

fn half(value: f32) -> u16 {
    let bits = value.to_bits();
    let power = (bits >> 23 & 0xff) as i32 - 112;
    if power <= 0 {
        return 0;
    }

    ((power as u32) << 10 | (bits >> 13 & 0x3ff)) as u16
}

fn pack(pixel: [u8; 4], format: u32, kind: u32, out: &mut Vec<u8>) {
    let [r, g, b, a] = pixel;
    let short = match kind {
        0x8363 => Some((r as u16 >> 3) << 11 | (g as u16 >> 2) << 5 | b as u16 >> 3),
        0x8033 => Some((r as u16 >> 4) << 12 | (g as u16 >> 4) << 8 | (b as u16 >> 4) << 4 | a as u16 >> 4),
        0x8034 => Some((r as u16 >> 3) << 11 | (g as u16 >> 3) << 6 | (b as u16 >> 3) << 1 | a as u16 >> 7),
        _ => None,
    };
    if let Some(short) = short {
        out.extend(short.to_le_bytes());
        return;
    }

    let channels: &[u8] = match format {
        0x1906 => &[a],
        0x1903 | 0x1909 | 0x8d94 => &[r],
        0x190a => &[r, a],
        0x8227 | 0x8228 => &[r, g],
        0x1907 | 0x8d98 | 0x8c40 => &[r, g, b],
        _ => &pixel,
    };
    for channel in channels {
        match kind {
            FLOAT => out.extend((*channel as f32 / 255.0).to_le_bytes()),
            0x140b | 0x8d61 => out.extend(half(*channel as f32 / 255.0).to_le_bytes()),
            _ => out.push(*channel),
        }
    }
}

fn texture_bytes(picture: &Pixmap, size: (u32, u32), format: u32, kind: u32, is_flipped: bool, keeps_alpha: bool) -> Vec<u8> {
    let across = picture.width() as usize;
    let wide = (size.0 as usize).min(across);
    let count = (size.1 as usize).min(picture.height() as usize);
    let cells = picture.data().as_chunks::<4>().0;
    let is_plain = (format, kind) == (RGBA, UNSIGNED_BYTE);
    let mut out = Vec::with_capacity(wide * count * 4);
    for index in 0..count {
        let row = match is_flipped {
            true => count - 1 - index,
            false => index,
        };
        let line = &cells[row * across..row * across + wide];
        if is_plain && keeps_alpha {
            out.extend_from_slice(line.as_flattened());
            continue;
        }

        for cell in line {
            let pixel = match keeps_alpha {
                true => *cell,
                false => plain(*cell),
            };
            pack(pixel, format, kind, &mut out);
        }
    }

    out
}

fn turn_rows(bytes: &[u8], stride: usize, wide: usize, count: usize, is_flipped: bool, multiplies: bool) -> Vec<u8> {
    let mut rows: Vec<&[u8]> = bytes.chunks(stride.max(1)).take(count).map(|row| &row[..wide.min(row.len())]).collect();
    if is_flipped {
        rows.reverse();
    }

    let mut out = rows.concat();
    if multiplies {
        out.as_chunks_mut::<4>().0.iter_mut().for_each(|cell| *cell = multiplied(*cell));
    }

    out
}

impl Page {
    fn open_glass(&mut self, node: NodeId, mut shape: Shape, is_premultiplied: bool) -> Opened {
        if self.glasses.contains_key(&node) || !self.open_surface(node, 1.0) {
            return Opened::default();
        }

        let (width, height) = self.canvas_size(node);
        (shape.width, shape.height) = (width.max(1.0) as u32, height.max(1.0) as u32);
        let answer = with_line(|line| line.open(shape).or_else(|| line.open(shape)));
        let (name, serial) = with_line(|line| (line.last_name, line.serial));
        let Some(FromGpu::Opened { is_open: true, is_hardware, extensions }) = answer else {
            self.surfaces.list.remove(&node);
            return Opened::default();
        };

        let glass = Glass {
            name,
            shape,
            is_premultiplied,
            waiting: Vec::new(),
            waiting_bytes: 0,
            screen: None,
            serial,
            is_dirty: false,
            is_spent: false,
            is_lost: false,
        };
        self.glasses.insert(node, glass);

        Opened { is_open: true, is_hardware, extensions }
    }

    fn resize_glass(&mut self, node: NodeId) {
        let (width, height) = self.canvas_size(node);
        let size = (width.max(1.0) as u32, height.max(1.0) as u32);
        let is_same = self.glasses.get(&node).is_none_or(|glass| (glass.shape.width, glass.shape.height) == size);
        if is_same || !self.open_surface(node, 1.0) {
            return;
        }

        let Some(glass) = self.glasses.get_mut(&node) else {
            return;
        };

        glass.flush(false);
        (glass.shape.width, glass.shape.height) = size;
        glass.screen = None;
        glass.is_dirty = false;
        glass.is_spent = false;
        let (width, height) = (glass.shape.width, glass.shape.height);
        glass.is_lost |= !with_line(|line| line.send(&ToGpu::Resize { canvas: glass.name, width, height }));
    }

    pub fn look_through(&mut self, node: NodeId, is_final: bool) {
        let Some(glass) = self.glasses.get_mut(&node).filter(|glass| glass.is_dirty) else {
            return;
        };

        let Some(surface) = self.surfaces.list.get_mut(&node) else {
            return;
        };

        let is_same = (surface.image.width(), surface.image.height()) == (glass.shape.width, glass.shape.height);
        if glass.show(is_final).is_some() && is_same {
            glass.copy_to(Rc::make_mut(&mut surface.image));
        }
    }

    pub fn look_through_all(&mut self) {
        let Some(layout) = &self.layout else {
            return;
        };

        let is_shown = |node: &NodeId, glass: &Glass| glass.is_dirty && layout.box_for(*node).is_some();
        let shown: Vec<_> = self.glasses.iter().filter(|(node, glass)| is_shown(node, glass)).map(|(node, _)| *node).collect();
        for node in shown {
            self.look_through(node, true);
        }
    }

    pub fn drop_glasses(&mut self) {
        let dom = &self.dom;
        self.glasses.retain(|node, _| dom.contains(*node));
    }

    pub fn glass(&mut self, id: u32) -> Option<&mut Glass> {
        self.glasses.get_mut(&NodeId::from_raw(id)?)
    }

    fn act_on_glass(&mut self, id: u32, command: Command) {
        let kind = CALLS.get(command.call as usize).map(|call| (call.kind, call.name));
        let Some(glass) = self.glass(id) else {
            return;
        };

        glass.add(command);
        let is_drawn = matches!(kind, Some((Kind::Draw | Kind::Indexed, _)))
            || matches!(kind, Some((_, "clear" | "blitFramebuffer" | "clearBufferList" | "clearBufferfi")));
        if is_drawn && !glass.is_dirty {
            glass.is_dirty = true;
            glass.is_spent = false;
            self.touch_surface(id);
        }
    }

    fn picture_to_glass(&mut self, id: u32, command: Command, source: u32, is_flipped: bool, keeps_alpha: bool) -> u32 {
        let Some((picture, is_tainted)) = self.picture_for(source) else {
            return 1;
        };

        if is_tainted {
            return 2;
        }

        let Command { call, mut numbers, .. } = command;
        let Some(name) = CALLS.get(call as usize).map(|call| call.name) else {
            return 1;
        };

        let (size_at, format_at) = match name {
            "texImage2D" => (3, 6),
            "texImage3D" => (3, 7),
            "texSubImage2D" => (4, 6),
            _ => (5, 8),
        };
        if numbers.len() < format_at + 2 {
            return 1;
        }

        let sides = [(size_at, picture.width()), (size_at + 1, picture.height())];
        for (at, side) in sides {
            if numbers[at] <= 0.0 || numbers[at] > side as f64 {
                numbers[at] = side as f64;
            }
        }

        let size = (numbers[size_at] as u32, numbers[size_at + 1] as u32);
        let (format, kind) = (numbers[format_at] as u32, numbers[format_at + 1] as u32);
        let bytes = Bulk(texture_bytes(&picture, size, format, kind, is_flipped, keeps_alpha));
        if let Some(glass) = self.glass(id) {
            glass.add(Command { call, numbers, bytes });
        }

        0
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        if !self.is_gone() {
            with_line(|line| line.send(&ToGpu::Close { canvas: self.name }));
        }
    }
}

fn command(call: u32, numbers: Vec<f64>, bytes: Option<TypedArray<u8>>) -> Command {
    Command { call: call as u16, numbers, bytes: Bulk(bytes.map(|bytes| view(&bytes).to_vec()).unwrap_or_default()) }
}

pub fn define_webgl(native: &Object) {
    define(native, "glCalls", || CALLS.iter().map(|call| call.name.to_string()).collect::<Vec<_>>());
    define(native, "glTakes", || CALLS.iter().map(|call| call.takes.to_string()).collect::<Vec<_>>());
    define(native, "glOpen", |id: u32, flags: Vec<bool>| {
        let on = |index: usize| flags.get(index).copied().unwrap_or(false);
        let shape = Shape {
            width: 1,
            height: 1,
            has_alpha: on(0),
            has_depth: on(1),
            has_stencil: on(2),
            is_smooth: on(3),
            keeps: on(5),
            is_second: on(6),
        };

        on_page(|page| NodeId::from_raw(id).map(|node| page.open_glass(node, shape, on(4))).unwrap_or_default())
    });
    define(native, "glResize", |id: u32| on_page(|page| NodeId::from_raw(id).into_iter().for_each(|node| page.resize_glass(node))));
    define(native, "glCall", |id: u32, call: u32, numbers: Vec<f64>| {
        on_page(|page| page.act_on_glass(id, command(call, numbers, None)));
    });
    define(native, "glSend", |id: u32, call: u32, numbers: Vec<f64>, bytes: TypedArray<u8>| {
        on_page(|page| page.act_on_glass(id, command(call, numbers, Some(bytes))));
    });
    define(native, "glAsk", |id: u32, call: u32, numbers: Vec<f64>, bytes: TypedArray<u8>| {
        on_page(|page| page.glass(id).and_then(|glass| glass.ask(command(call, numbers, Some(bytes)))).unwrap_or_default())
    });
    define(native, "glPicture", |id: u32, call: u32, numbers: Vec<f64>, source: u32, is_flipped: bool, keeps_alpha: bool| {
        on_page(|page| page.picture_to_glass(id, command(call, numbers, None), source, is_flipped, keeps_alpha))
    });
    define(native, "glStride", |width: usize, format: u32, kind: u32, align: usize| {
        let mut out = Vec::new();
        pack([0; 4], format, kind, &mut out);

        (width * out.len()).next_multiple_of(align.max(1))
    });
    define(native, "glTurn", |bytes: TypedArray<u8>, stride: usize, wide: usize, count: usize, is_flipped: bool, multiplies: bool| {
        Bytes(turn_rows(view(&bytes), stride, wide, count, is_flipped, multiplies))
    });
    define(native, "glIsLost", |id: u32| on_page(|page| page.glass(id).is_none_or(Glass::is_gone)));
    define(native, "glLook", |id: u32| {
        on_page(|page| NodeId::from_raw(id).into_iter().for_each(|node| page.look_through(node, false)));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_become_textures() {
        let mut picture = Pixmap::new(1, 2).unwrap();
        picture.data_mut().copy_from_slice(&[255, 0, 0, 255, 0, 64, 0, 128]);
        assert_eq!(texture_bytes(&picture, (1, 2), RGBA, UNSIGNED_BYTE, false, true), [255, 0, 0, 255, 0, 64, 0, 128]);
        assert_eq!(texture_bytes(&picture, (1, 2), RGBA, UNSIGNED_BYTE, true, false), [0, 128, 0, 128, 255, 0, 0, 255]);
        assert_eq!(texture_bytes(&picture, (1, 1), 0x1907, 0x8363, false, true), 0xf800u16.to_le_bytes());
        assert_eq!(half(1.0), 0x3c00);
        assert_eq!(half(0.5), 0x3800);
    }
}

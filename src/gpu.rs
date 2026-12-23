use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::ptr;

use crate::egl::{Egl, GlContext};
use crate::glcalls::{Bulk, CALLS, Call, Command, FromGpu, Kind, Reply, Shape, ToGpu};
use crate::sandbox::{self, Shared, shared_memory};
use crate::shaders;
use crate::wire::Wire;

const ARRAY_BUFFER: u32 = 0x8892;
const PACK_BUFFER: u32 = 0x88eb;
const UNPACK_BUFFER: u32 = 0x88ec;
const ARRAY_BOUND: u32 = 0x8894;
const ELEMENT_BOUND: u32 = 0x8895;
const PACK_BOUND: u32 = 0x88ed;
const UNPACK_BOUND: u32 = 0x88ef;
const ATTRIB_ENABLED: u32 = 0x8622;
const ATTRIB_BUFFER: u32 = 0x889f;
const FRAMEBUFFER: u32 = 0x8d40;
const READ_FRAMEBUFFER: u32 = 0x8ca8;
const DRAW_FRAMEBUFFER: u32 = 0x8ca9;
const RENDERBUFFER: u32 = 0x8d41;
const RENDERBUFFER_BOUND: u32 = 0x8ca7;
const COLOR_0: u32 = 0x8ce0;
const BACK: u32 = 0x0405;
const SCISSOR: u32 = 0x0c11;
const DISCARD: u32 = 0x8c89;
const RGBA: u32 = 0x1908;
const UNSIGNED_BYTE: u32 = 0x1401;
const FLOAT: u32 = 0x1406;
const HALF_FLOAT_OES: u32 = 0x8d61;
const HALF_FLOAT: u32 = 0x140b;

const INVALID_ENUM: u32 = 0x0500;
const INVALID_VALUE: u32 = 0x0501;
const INVALID_OPERATION: u32 = 0x0502;
const OUT_OF_MEMORY: u32 = 0x0505;

const MOST_BYTES: usize = 512 << 20;
const MOST_READ: usize = 256 << 20;
const ELEMENT_BUFFER: u32 = 0x8893;
const BUFFER_SIZE: u32 = 0x8764;
const SPARE_ROW: i32 = 1 << 18;
const WIPE_BYTES: i32 = 8 << 20;
const MOST_SIDE: u32 = 8192;
const MOST_CANVASES: usize = 16;
const NUMBERS: usize = 1024;
const SMOOTH_SAMPLES: i32 = 4;

const SWITCHES: [u32; 10] = [0x0b44, 0x0b71, 0x0b90, 0x0bd0, 0x0be2, 0x0c11, 0x8037, 0x809e, 0x80a0, 0x8c89];

macro_rules! gl_functions {
    ($($name:ident($($argument:ty),*) $(-> $result:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Gl { $($name: unsafe extern "C" fn($($argument),*) $(-> $result)?,)* }

        impl Gl {
            fn load(egl: &Egl) -> Option<Gl> {
                Some(Gl { $($name: {
                    let found = egl.find(concat!("gl", stringify!($name)));
                    if found.is_null() {
                        return None;
                    }

                    unsafe { std::mem::transmute::<*mut c_void, _>(found) }
                },)* })
            }
        }
    };
}

gl_functions! {
    AttachShader(u32, u32);
    BindAttribLocation(u32, u32, *const c_char);
    BindBuffer(u32, u32);
    BindBufferBase(u32, u32, u32);
    BindBufferRange(u32, u32, u32, isize, isize);
    BindFramebuffer(u32, u32);
    BindRenderbuffer(u32, u32);
    BindTexture(u32, u32);
    BindVertexArray(u32);
    BlitFramebuffer(i32, i32, i32, i32, i32, i32, i32, i32, u32, u32);
    BufferData(u32, isize, *const u8, u32);
    BufferSubData(u32, isize, isize, *const u8);
    CheckFramebufferStatus(u32) -> u32;
    Clear(u32);
    ClearBufferfv(u32, i32, *const f32);
    ClearBufferiv(u32, i32, *const i32);
    ClearBufferuiv(u32, i32, *const u32);
    ClearColor(f32, f32, f32, f32);
    ClearDepthf(f32);
    ClearStencil(i32);
    ClientWaitSync(usize, u32, u64) -> u32;
    ColorMask(u8, u8, u8, u8);
    CompileShader(u32);
    CompressedTexImage2D(u32, i32, u32, i32, i32, i32, i32, *const u8);
    CompressedTexImage3D(u32, i32, u32, i32, i32, i32, i32, i32, *const u8);
    CompressedTexSubImage2D(u32, i32, i32, i32, i32, i32, u32, i32, *const u8);
    CompressedTexSubImage3D(u32, i32, i32, i32, i32, i32, i32, i32, u32, i32, *const u8);
    CopyTexImage2D(u32, i32, u32, i32, i32, i32, i32, i32);
    CopyTexSubImage2D(u32, i32, i32, i32, i32, i32, i32, i32);
    CopyTexSubImage3D(u32, i32, i32, i32, i32, i32, i32, i32, i32);
    CreateProgram() -> u32;
    CreateShader(u32) -> u32;
    DeleteFramebuffers(i32, *const u32);
    DeleteProgram(u32);
    DeleteShader(u32);
    DeleteSync(usize);
    DepthMask(u8);
    Disable(u32);
    DisableVertexAttribArray(u32);
    DrawArrays(u32, i32, i32);
    DrawBuffers(i32, *const u32);
    Enable(u32);
    EnableVertexAttribArray(u32);
    FenceSync(u32, u32) -> usize;
    Finish();
    FramebufferRenderbuffer(u32, u32, u32, u32);
    GenBuffers(i32, *mut u32);
    GenFramebuffers(i32, *mut u32);
    GetActiveAttrib(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char);
    GetActiveUniform(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char);
    GetActiveUniformBlockName(u32, u32, i32, *mut i32, *mut c_char);
    GetActiveUniformBlockiv(u32, u32, u32, *mut i32);
    GetActiveUniformsiv(u32, i32, *const u32, u32, *mut i32);
    GetAttribLocation(u32, *const c_char) -> i32;
    GetBooleanv(u32, *mut u8);
    GetBufferParameteriv(u32, u32, *mut i32);
    GetError() -> u32;
    GetFloatv(u32, *mut f32);
    GetFragDataLocation(u32, *const c_char) -> i32;
    GetFramebufferAttachmentParameteriv(u32, u32, u32, *mut i32);
    GetInteger64i_v(u32, u32, *mut i64);
    GetIntegeri_v(u32, u32, *mut i32);
    GetIntegerv(u32, *mut i32);
    GetInternalformativ(u32, u32, u32, i32, *mut i32);
    GetProgramInfoLog(u32, i32, *mut i32, *mut c_char);
    GetProgramiv(u32, u32, *mut i32);
    GetQueryObjectuiv(u32, u32, *mut u32);
    GetQueryiv(u32, u32, *mut i32);
    GetRenderbufferParameteriv(u32, u32, *mut i32);
    GetSamplerParameterfv(u32, u32, *mut f32);
    GetSamplerParameteriv(u32, u32, *mut i32);
    GetShaderInfoLog(u32, i32, *mut i32, *mut c_char);
    GetShaderPrecisionFormat(u32, u32, *mut i32, *mut i32);
    GetShaderiv(u32, u32, *mut i32);
    GetString(u32) -> *const c_char;
    GetSynciv(usize, u32, i32, *mut i32, *mut i32);
    GetTexLevelParameteriv(u32, i32, u32, *mut i32);
    GetTexParameterfv(u32, u32, *mut f32);
    GetTexParameteriv(u32, u32, *mut i32);
    GetTransformFeedbackVarying(u32, u32, i32, *mut i32, *mut i32, *mut u32, *mut c_char);
    GetUniformLocation(u32, *const c_char) -> i32;
    GetUniformfv(u32, i32, *mut f32);
    GetUniformiv(u32, i32, *mut i32);
    GetUniformuiv(u32, i32, *mut u32);
    GetVertexAttribPointerv(u32, u32, *mut *mut c_void);
    GetVertexAttribfv(u32, u32, *mut f32);
    GetVertexAttribiv(u32, u32, *mut i32);
    InvalidateFramebuffer(u32, i32, *const u32);
    InvalidateSubFramebuffer(u32, i32, *const u32, i32, i32, i32, i32);
    IsEnabled(u32) -> u8;
    LinkProgram(u32);
    MapBufferRange(u32, isize, isize, u32) -> *mut c_void;
    PixelStorei(u32, i32);
    ReadBuffer(u32);
    ReadnPixelsEXT(i32, i32, i32, i32, u32, u32, i32, *mut u8);
    ReadPixels(i32, i32, i32, i32, u32, u32, *mut u8);
    RenderbufferStorage(u32, u32, i32, i32);
    RenderbufferStorageMultisample(u32, i32, u32, i32, i32);
    Scissor(i32, i32, i32, i32);
    ShaderSource(u32, i32, *const *const c_char, *const i32);
    StencilMask(u32);
    StencilMaskSeparate(u32, u32);
    TexImage2D(u32, i32, i32, i32, i32, i32, u32, u32, *const u8);
    TexImage3D(u32, i32, i32, i32, i32, i32, i32, u32, u32, *const u8);
    TexSubImage2D(u32, i32, i32, i32, i32, i32, u32, u32, *const u8);
    TexSubImage3D(u32, i32, i32, i32, i32, i32, i32, i32, u32, u32, *const u8);
    TransformFeedbackVaryings(u32, i32, *const *const c_char, u32);
    UnmapBuffer(u32) -> u8;
    UseProgram(u32);
    VertexAttribIPointer(u32, i32, u32, i32, *const c_void);
    VertexAttribPointer(u32, i32, u32, u8, i32, *const c_void);
    Viewport(i32, i32, i32, i32);
}

type AnyCall = unsafe extern "C" fn(i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, f32, f32, f32, f32, f32, f32);

#[derive(Clone, Copy)]
struct Packing {
    align: i64,
    row: i64,
    rows: i64,
    skip_pixels: i64,
    skip_rows: i64,
    skip_images: i64,
}

const PLAIN_PACKING: Packing = Packing { align: 4, row: 0, rows: 0, skip_pixels: 0, skip_rows: 0, skip_images: 0 };

#[derive(Default)]
struct Back {
    frame: u32,
    color: u32,
    depth: u32,
    smooth_frame: u32,
    smooth_color: u32,
}

struct Canvas {
    context: GlContext,
    shape: Shape,
    names: HashMap<(u8, u32), u32>,
    ids: HashMap<(u8, u32), u32>,
    targets: HashMap<u32, u32>,
    syncs: HashMap<u32, usize>,
    back: Back,
    home_array: u32,
    pack: Packing,
    unpack: Packing,
    attribs_are_fine: bool,
    draws_home: bool,
    reads_home: bool,
    home_read: u32,
    home_draw: u32,
    fault: u32,
    screen: Option<(OwnedFd, Shared)>,
    is_new_screen: bool,
}

struct Machine {
    egl: Egl,
    gl: Gl,
    plain: Vec<*mut c_void>,
    reset_status: *mut c_void,
    extensions: String,
    canvases: HashMap<u32, Canvas>,
    current: Option<u32>,
}

struct Turn<'a> {
    gl: &'a Gl,
    canvas: &'a mut Canvas,
    numbers: &'a [f64],
    bytes: &'a [u8],
}

fn plain_name(call: &Call) -> String {
    let mut letters = call.name.chars();
    let first = letters.next().map_or(' ', |letter| letter.to_ascii_uppercase());
    let ending = match call.name {
        "clearDepth" | "depthRange" => "f",
        _ => "",
    };

    format!("gl{first}{}{ending}", letters.as_str())
}

fn pixel_size(format: u32, kind: u32) -> Option<i64> {
    let channels = match format {
        0x1902 | 0x1903 | 0x1906 | 0x1909 | 0x8d94 => 1,
        0x190a | 0x8227 | 0x8228 => 2,
        0x1907 | 0x8d98 | 0x8c40 => 3,
        RGBA | 0x8d99 | 0x8c42 => 4,
        0x84f9 => 2,
        _ => return None,
    };

    match kind {
        0x1400 | 0x1401 => Some(channels),
        0x1402 | 0x1403 | HALF_FLOAT | HALF_FLOAT_OES => Some(channels * 2),
        0x1404..=0x1406 => Some(channels * 4),
        0x8033 | 0x8034 | 0x8363 => Some(2),
        0x8368 | 0x8c3b | 0x8c3e | 0x84fa => Some(4),
        0x8dad => Some(8),
        _ => None,
    }
}

impl Packing {
    fn bytes(&self, size: [i64; 3], format: u32, kind: u32) -> Option<usize> {
        let [width, height, depth] = size;
        if width < 0 || height < 0 || depth < 0 {
            return None;
        }

        let is_narrow = self.row > 0 && self.row < width.checked_add(self.skip_pixels)?;
        let is_low = depth > 1 && self.rows > 0 && self.rows < height.checked_add(self.skip_rows)?;
        if is_narrow || is_low {
            return None;
        }

        let pixel = pixel_size(format, kind)?;
        if width == 0 || height == 0 || depth == 0 {
            return Some(0);
        }

        let across = match self.row > 0 { true => self.row, false => width };
        let down = match self.rows > 0 { true => self.rows, false => height };
        let stride = across.checked_mul(pixel)?.checked_add(self.align - 1)? / self.align * self.align;
        let images = self.skip_images.checked_add(depth - 1)?.checked_mul(down)?;
        let rows = images.checked_add(self.skip_rows)?.checked_add(height - 1)?;
        let last = self.skip_pixels.checked_add(width)?.checked_mul(pixel)?;

        usize::try_from(rows.checked_mul(stride)?.checked_add(last)?).ok()
    }

    fn set(&mut self, name: u32, value: i64) -> bool {
        let spot = match name {
            0x0cf5 | 0x0d05 => &mut self.align,
            0x0cf2 | 0x0d02 => &mut self.row,
            0x806e => &mut self.rows,
            0x0cf4 | 0x0d04 => &mut self.skip_pixels,
            0x0cf3 | 0x0d03 => &mut self.skip_rows,
            0x806d => &mut self.skip_images,
            _ => return false,
        };
        let is_fine = match name {
            0x0cf5 | 0x0d05 => matches!(value, 1 | 2 | 4 | 8),
            _ => (0..=i32::MAX as i64).contains(&value),
        };
        if is_fine {
            *spot = value;
        }

        is_fine
    }
}

fn sized_format(internal: u32, kind: u32) -> (u32, u32) {
    let is_half = matches!(kind, HALF_FLOAT_OES | HALF_FLOAT);
    match (internal, kind) {
        (RGBA, FLOAT) => (0x8814, FLOAT),
        (0x1907, FLOAT) => (0x8815, FLOAT),
        (RGBA, _) if is_half => (0x881a, HALF_FLOAT),
        (0x1907, _) if is_half => (0x881b, HALF_FLOAT),
        (0x1902, 0x1405) => (0x81a6, kind),
        (0x1902, 0x1403) => (0x81a5, kind),
        (0x84f9, 0x84fa) => (0x88f0, kind),
        (0x8c40, _) => (0x8c41, kind),
        (0x8c42, _) => (0x8c43, kind),
        _ => (internal, kind),
    }
}

fn store_format(internal: u32) -> Option<(u32, u32)> {
    let found = match internal {
        0x1906 | 0x1907 | 0x1909 | 0x190a | RGBA => (internal, UNSIGNED_BYTE),
        0x8229 => (0x1903, UNSIGNED_BYTE),
        0x8f94 => (0x1903, 0x1400),
        0x822d => (0x1903, HALF_FLOAT),
        0x822e => (0x1903, FLOAT),
        0x8232 => (0x8d94, UNSIGNED_BYTE),
        0x8231 => (0x8d94, 0x1400),
        0x8234 => (0x8d94, 0x1403),
        0x8233 => (0x8d94, 0x1402),
        0x8236 => (0x8d94, 0x1405),
        0x8235 => (0x8d94, 0x1404),
        0x822b => (0x8227, UNSIGNED_BYTE),
        0x8f95 => (0x8227, 0x1400),
        0x822f => (0x8227, HALF_FLOAT),
        0x8230 => (0x8227, FLOAT),
        0x8238 => (0x8228, UNSIGNED_BYTE),
        0x8237 => (0x8228, 0x1400),
        0x823a => (0x8228, 0x1403),
        0x8239 => (0x8228, 0x1402),
        0x823c => (0x8228, 0x1405),
        0x823b => (0x8228, 0x1404),
        0x8051 | 0x8c41 | 0x8d62 => (0x1907, UNSIGNED_BYTE),
        0x8f96 => (0x1907, 0x1400),
        0x8c3a | 0x8c3d | 0x881b => (0x1907, HALF_FLOAT),
        0x8815 => (0x1907, FLOAT),
        0x8d7d => (0x8d98, UNSIGNED_BYTE),
        0x8d8f => (0x8d98, 0x1400),
        0x8d77 => (0x8d98, 0x1403),
        0x8d89 => (0x8d98, 0x1402),
        0x8d71 => (0x8d98, 0x1405),
        0x8d83 => (0x8d98, 0x1404),
        0x8058 | 0x8c43 | 0x8056 | 0x8057 => (RGBA, UNSIGNED_BYTE),
        0x8f97 => (RGBA, 0x1400),
        0x8059 => (RGBA, 0x8368),
        0x881a => (RGBA, HALF_FLOAT),
        0x8814 => (RGBA, FLOAT),
        0x8d7c => (0x8d99, UNSIGNED_BYTE),
        0x8d8e => (0x8d99, 0x1400),
        0x906f => (0x8d99, 0x8368),
        0x8d76 => (0x8d99, 0x1403),
        0x8d88 => (0x8d99, 0x1402),
        0x8d70 => (0x8d99, 0x1405),
        0x8d82 => (0x8d99, 0x1404),
        0x81a5 => (0x1902, 0x1403),
        0x81a6 => (0x1902, 0x1405),
        0x8cac => (0x1902, FLOAT),
        0x88f0 => (0x84f9, 0x84fa),
        0x8cad => (0x84f9, 0x8dad),
        _ => return None,
    };

    Some(found)
}

fn plain_format(format: u32) -> u32 {
    match format {
        0x8c40 => 0x1907,
        0x8c42 => RGBA,
        _ => format,
    }
}

fn words<T: Copy>(bytes: &[u8], read: fn([u8; 4]) -> T) -> Vec<T> {
    bytes.as_chunks::<4>().0.iter().map(|chunk| read(*chunk)).collect()
}

fn text_of(limit: i32, read: impl FnOnce(i32, *mut i32, *mut c_char)) -> String {
    let room = limit.clamp(1, 1 << 20);
    let mut buffer = vec![0u8; room as usize + 1];
    let mut length = 0;
    read(room, &mut length, buffer.as_mut_ptr().cast());
    buffer.truncate(length.clamp(0, room) as usize);

    String::from_utf8_lossy(&buffer).into_owned()
}

fn numbers(values: &[i32]) -> Reply {
    Reply { numbers: values.iter().map(|value| *value as f64).collect(), ..Reply::default() }
}

impl Turn<'_> {
    fn at(&self, index: usize) -> i64 {
        self.numbers.get(index).map_or(0, |value| *value as i64)
    }

    fn int(&self, index: usize) -> i32 {
        self.at(index) as i32
    }

    fn word(&self, index: usize) -> u32 {
        self.at(index) as u32
    }

    fn fail(&mut self, error: u32) {
        if self.canvas.fault == 0 {
            self.canvas.fault = error;
        }
    }

    fn number(&self, name: u32) -> i32 {
        let mut values = [0i32; 64];
        unsafe { (self.gl.GetIntegerv)(name, values.as_mut_ptr()) };

        values[0]
    }

    fn object(&mut self, kind: u8, id: i64) -> Option<u32> {
        if id == 0 {
            return Some(0);
        }

        let found = self.canvas.names.get(&(kind, id as u32)).copied();
        if found.is_none() {
            self.fail(INVALID_OPERATION);
        }

        found
    }

    fn id_of(&self, kind: u8, name: u32) -> f64 {
        self.canvas.ids.get(&(kind, name)).map_or(0.0, |id| *id as f64)
    }

    fn arguments(&mut self, takes: &str) -> Option<([i64; 12], [f32; 6])> {
        let mut whole = [0i64; 12];
        let mut parts = [0f32; 6];
        let (mut wholes, mut floats) = (0, 0);
        for (index, letter) in takes.bytes().enumerate() {
            if letter == b'n' {
                parts[floats] = self.numbers.get(index).map_or(0.0, |value| *value as f32);
                floats += 1;
                continue;
            }

            whole[wholes] = match letter {
                b'i' | b'U' => self.at(index),
                b'o' => self.at(index),
                kind => self.object(kind, self.at(index))? as i64,
            };
            if letter == b'o' && whole[wholes] < 0 {
                self.fail(INVALID_VALUE);
                return None;
            }

            wholes += 1;
        }

        Some((whole, parts))
    }

    fn call(&mut self, call: &Call, function: *mut c_void) {
        let Some((i, f)) = self.arguments(call.takes) else {
            return;
        };

        if matches!(call.name, "enable" | "disable") && !SWITCHES.contains(&(i[0] as u32)) {
            self.fail(INVALID_ENUM);
            return;
        }

        if call.kind != Kind::Plain && !self.may_draw(call.kind == Kind::Indexed) {
            self.fail(INVALID_OPERATION);
            return;
        }

        if call.kind == Kind::Indexed && !self.has_indices(call.name, &i) {
            self.fail(INVALID_OPERATION);
            return;
        }

        if call.name == "bindTexture" {
            self.canvas.targets.insert(i[1] as u32, i[0] as u32);
        }

        let mut i = i;
        let store_at = match call.name {
            "renderbufferStorage" => 1,
            "renderbufferStorageMultisample" => 2,
            _ => 0,
        };
        if store_at > 0 {
            i[store_at] = match i[store_at] { 0x84f9 => 0x88f0, other => other };
        }

        unsafe {
            let run: AnyCall = std::mem::transmute(function);
            run(i[0], i[1], i[2], i[3], i[4], i[5], i[6], i[7], i[8], i[9], i[10], i[11], f[0], f[1], f[2], f[3], f[4], f[5]);
        }

        if store_at > 0 {
            self.wipe_store(i[store_at] as u32);
        }

        if call.name.starts_with("texStorage") {
            self.wipe_texture(&i);
        }
    }

    fn has_indices(&self, name: &str, i: &[i64; 12]) -> bool {
        let (count, kind, start) = match name {
            "drawRangeElements" => (i[3], i[4], i[5]),
            _ => (i[1], i[2], i[3]),
        };
        let unit = match kind {
            0x1401 => 1,
            0x1403 => 2,
            0x1405 => 4,
            _ => return true,
        };
        let mut size = [0i32; 4];
        unsafe { (self.gl.GetBufferParameteriv)(ELEMENT_BUFFER, BUFFER_SIZE, size.as_mut_ptr()) };

        count <= 0 || start % unit == 0 && start.saturating_add(count * unit) <= size[0] as i64
    }

    fn may_draw(&mut self, is_indexed: bool) -> bool {
        if is_indexed && self.number(ELEMENT_BOUND) == 0 {
            return false;
        }

        if self.canvas.attribs_are_fine {
            return true;
        }

        let count = self.number(0x8869).clamp(0, 64) as u32;
        let is_loose = |index: u32| {
            let (mut enabled, mut buffer) = ([0i32; 4], [0i32; 4]);
            unsafe {
                (self.gl.GetVertexAttribiv)(index, ATTRIB_ENABLED, enabled.as_mut_ptr());
                (self.gl.GetVertexAttribiv)(index, ATTRIB_BUFFER, buffer.as_mut_ptr());
            }

            enabled[0] != 0 && buffer[0] == 0
        };
        let is_fine = !(0..count).any(is_loose);
        self.canvas.attribs_are_fine = is_fine;

        is_fine
    }

    fn make(&mut self, call: &Call, function: *mut c_void) {
        let kind = call.takes.as_bytes()[0];
        let id = self.word(0);
        if id == 0 || self.canvas.names.contains_key(&(kind, id)) {
            self.fail(INVALID_VALUE);
            return;
        }

        let mut name = 0u32;
        unsafe {
            match kind {
                b'P' => name = (self.gl.CreateProgram)(),
                b'S' => name = (self.gl.CreateShader)(self.word(1)),
                _ => {
                    let run: unsafe extern "C" fn(i32, *mut u32) = std::mem::transmute(function);
                    run(1, &mut name);
                }
            }
        }

        if name != 0 {
            self.canvas.names.insert((kind, id), name);
            self.canvas.ids.insert((kind, name), id);
        }
    }

    fn drop_object(&mut self, call: &Call, function: *mut c_void) {
        let kind = call.takes.as_bytes()[0];
        let id = self.word(0);
        let Some(name) = self.canvas.names.get(&(kind, id)).copied() else {
            return;
        };

        if !matches!(kind, b'P' | b'S') {
            self.canvas.names.remove(&(kind, id));
        }


        unsafe {
            match kind {
                b'P' => (self.gl.DeleteProgram)(name),
                b'S' => (self.gl.DeleteShader)(name),
                _ => {
                    let run: unsafe extern "C" fn(i32, *const u32) = std::mem::transmute(function);
                    run(1, &name);
                }
            }
        }

        self.canvas.attribs_are_fine = false;
        if kind == b'F' {
            self.go_home_if_lost();
        }

        if kind == b'V' && self.number(0x85b5) == 0 {
            unsafe { (self.gl.BindVertexArray)(self.canvas.home_array) };
        }
    }

    fn go_home_if_lost(&mut self) {
        if self.number(DRAW_FRAMEBUFFER - 3) == 0 {
            unsafe { (self.gl.BindFramebuffer)(DRAW_FRAMEBUFFER, self.canvas.back.frame) };
            self.canvas.draws_home = true;
        }

        if self.number(0x8caa) == 0 {
            unsafe { (self.gl.BindFramebuffer)(READ_FRAMEBUFFER, self.canvas.back.frame) };
            self.canvas.reads_home = true;
        }
    }

    fn bind_frame(&mut self) {
        let Some(name) = self.object(b'F', self.at(1)) else {
            return;
        };

        let is_home = name == 0;
        let target = self.word(0);
        let frame = match is_home { true => self.canvas.back.frame, false => name };
        unsafe { (self.gl.BindFramebuffer)(target, frame) };
        if matches!(target, FRAMEBUFFER | DRAW_FRAMEBUFFER) {
            self.canvas.draws_home = is_home;
        }

        if matches!(target, FRAMEBUFFER | READ_FRAMEBUFFER) {
            self.canvas.reads_home = is_home;
        }
    }

    fn point_attribute(&mut self, is_whole: bool) {
        let offset = self.at(match is_whole { true => 4, false => 5 });
        let stride = self.at(match is_whole { true => 3, false => 4 });
        if offset < 0 || !(0..=255).contains(&stride) {
            self.fail(INVALID_VALUE);
            return;
        }

        let kind = self.word(2);
        let unit = match kind {
            0x1400 | 0x1401 => 1,
            0x1402 | 0x1403 | HALF_FLOAT if kind != HALF_FLOAT || self.canvas.shape.is_second => 2,
            FLOAT => 4,
            0x1404 | 0x1405 | 0x8368 | 0x8d9f if self.canvas.shape.is_second => 4,
            _ => {
                self.fail(INVALID_ENUM);
                return;
            }
        };
        if offset % unit != 0 || stride % unit != 0 {
            self.fail(INVALID_OPERATION);
            return;
        }

        if self.number(ARRAY_BOUND) == 0 && offset != 0 {
            self.fail(INVALID_OPERATION);
            return;
        }

        self.canvas.attribs_are_fine = false;
        let place = offset as *const c_void;
        let (index, size) = (self.word(0), self.int(1));
        unsafe {
            match is_whole {
                true => (self.gl.VertexAttribIPointer)(index, size, kind, stride as i32, place),
                false => (self.gl.VertexAttribPointer)(index, size, kind, (self.at(3) != 0) as u8, stride as i32, place),
            }
        }
    }

    fn fill_buffer(&mut self, size: usize, usage: u32, is_empty: bool) {
        if size > MOST_BYTES {
            self.fail(OUT_OF_MEMORY);
            return;
        }

        let zeros = match is_empty { true => vec![0u8; size], false => Vec::new() };
        let source = match is_empty { true => zeros.as_ptr(), false => self.bytes.as_ptr() };
        unsafe { (self.gl.BufferData)(self.word(0), size as isize, source, usage) };
    }

    fn texture(&mut self, name: &str) {
        let is_3d = name.contains("3D");
        let is_part = name.contains("Sub");
        let is_from = name.ends_with("From");
        let extra = is_3d as usize;
        let size_at = match is_part { true => 4 + extra, false => 3 };
        let format_at = match is_part { true => size_at + 2 + extra, false => size_at + 3 + extra };
        let size = [self.at(size_at), self.at(size_at + 1), match is_3d { true => self.at(size_at + 2), false => 1 }];
        let (format, kind) = (self.word(format_at), self.word(format_at + 1));
        if size[..2].iter().any(|side| *side < 0) {
            self.fail(INVALID_VALUE);
            return;
        }

        let is_bound = self.number(UNPACK_BOUND) != 0;
        if is_bound != is_from {
            self.fail(INVALID_OPERATION);
            return;
        }

        let Some(needed) = self.canvas.unpack.bytes(size, format, kind).filter(|needed| *needed <= MOST_BYTES) else {
            self.fail(match pixel_size(format, kind) {
                Some(_) => INVALID_OPERATION,
                None => INVALID_ENUM,
            });
            return;
        };

        let is_blank = !is_from && self.bytes.is_empty() && needed > 0;
        if !is_from && !is_blank && self.bytes.len() < needed {
            self.fail(INVALID_OPERATION);
            return;
        }

        if is_blank && is_part {
            self.fail(INVALID_VALUE);
            return;
        }

        let zeros = match is_blank { true => vec![0u8; needed], false => Vec::new() };
        let source = match (is_from, is_blank) {
            (true, _) => self.at(format_at + 2).max(0) as usize as *const u8,
            (_, true) => zeros.as_ptr(),
            _ => self.bytes.as_ptr(),
        };
        let [w, h, d] = size.map(|side| side as i32);
        let (target, level) = (self.word(0), self.int(1));
        let own_kind = match kind { HALF_FLOAT_OES => HALF_FLOAT, other => other };
        let (internal, first_kind) = sized_format(self.word(2), kind);
        let own_format = plain_format(format);
        unsafe {
            match (is_part, is_3d) {
                (false, false) => (self.gl.TexImage2D)(target, level, internal as i32, w, h, 0, own_format, first_kind, source),
                (false, true) => (self.gl.TexImage3D)(target, level, internal as i32, w, h, d, 0, own_format, first_kind, source),
                (true, false) => (self.gl.TexSubImage2D)(target, level, self.int(2), self.int(3), w, h, own_format, own_kind, source),
                (true, true) => {
                    (self.gl.TexSubImage3D)(target, level, self.int(2), self.int(3), self.int(4), w, h, d, own_format, own_kind, source);
                }
            }
        }
    }

    fn packed_texture(&mut self, name: &str) {
        if self.number(UNPACK_BOUND) != 0 {
            self.fail(INVALID_OPERATION);
            return;
        }

        let (a, size, data) = (std::array::from_fn::<i32, 9, _>(|index| self.int(index)), self.bytes.len() as i32, self.bytes.as_ptr());
        let target = self.word(0);
        unsafe {
            match name {
                "compressedTexImage2D" => (self.gl.CompressedTexImage2D)(target, a[1], a[2] as u32, a[3], a[4], 0, size, data),
                "compressedTexImage3D" => (self.gl.CompressedTexImage3D)(target, a[1], a[2] as u32, a[3], a[4], a[5], 0, size, data),
                "compressedTexSubImage2D" => {
                    (self.gl.CompressedTexSubImage2D)(target, a[1], a[2], a[3], a[4], a[5], a[6] as u32, size, data);
                }
                _ => (self.gl.CompressedTexSubImage3D)(target, a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8] as u32, size, data),
            }
        }
    }

    fn uniform_list(&mut self, plain: impl Fn(&str) -> *mut c_void) {
        let (place, parts) = (self.int(0), self.at(1).clamp(1, 4) as usize);
        let count = (self.bytes.len() / (4 * parts)) as i32;
        let ending = match self.at(2) { 0 => "fv", 1 => "iv", _ => "uiv" };
        let function = plain(&format!("glUniform{parts}{ending}"));
        if count == 0 || function.is_null() {
            self.fail(INVALID_VALUE);
            return;
        }

        let values = words(self.bytes, u32::from_ne_bytes);
        unsafe {
            let run: unsafe extern "C" fn(i32, i32, *const u32) = std::mem::transmute(function);
            run(place, count, values.as_ptr());
        }
    }

    fn uniform_matrix(&mut self, plain: impl Fn(&str) -> *mut c_void) {
        let (columns, rows) = (self.at(1).clamp(2, 4), self.at(2).clamp(2, 4));
        let count = (self.bytes.len() as i64 / (4 * columns * rows)) as i32;
        let shape = match columns == rows { true => columns.to_string(), false => format!("{columns}x{rows}") };
        let function = plain(&format!("glUniformMatrix{shape}fv"));
        if count == 0 || function.is_null() {
            self.fail(INVALID_VALUE);
            return;
        }

        let values = words(self.bytes, u32::from_ne_bytes);
        unsafe {
            let run: unsafe extern "C" fn(i32, i32, u8, *const u32) = std::mem::transmute(function);
            run(self.int(0), count, (self.at(3) != 0) as u8, values.as_ptr());
        }
    }

    fn clear_buffer(&mut self) {
        let (buffer, index) = (self.word(0), self.int(1));
        let needed = match buffer { 0x1800 => 16, _ => 4 };
        if self.bytes.len() < needed {
            self.fail(INVALID_VALUE);
            return;
        }

        let values = words(self.bytes, u32::from_ne_bytes);
        let place = values.as_ptr();
        unsafe {
            match self.at(2) {
                0 => (self.gl.ClearBufferfv)(buffer, index, place.cast()),
                1 => (self.gl.ClearBufferiv)(buffer, index, place.cast()),
                _ => (self.gl.ClearBufferuiv)(buffer, index, place),
            }
        }
    }

    fn choose_draw_buffers(&mut self) {
        let mut list = words(self.bytes, u32::from_ne_bytes);
        list.truncate(16);
        if self.canvas.draws_home {
            if list.len() != 1 || !matches!(list[0], 0 | BACK) {
                self.fail(INVALID_OPERATION);
                return;
            }

            list[0] = match list[0] { 0 => 0, _ => COLOR_0 };
            self.canvas.home_draw = list[0];
        }

        unsafe { (self.gl.DrawBuffers)(list.len() as i32, list.as_ptr()) };
    }

    fn choose_read_buffer(&mut self) {
        let wanted = self.word(0);
        if !self.canvas.reads_home {
            unsafe { (self.gl.ReadBuffer)(wanted) };
            return;
        }

        self.canvas.home_read = match wanted { 0 => 0, _ => COLOR_0 };
        unsafe { (self.gl.ReadBuffer)(self.canvas.home_read) };
    }

    fn set_store(&mut self) {
        let (name, value) = (self.word(0), self.at(1));
        let packing = match matches!(name, 0x0d02..=0x0d05) { true => &mut self.canvas.pack, false => &mut self.canvas.unpack };
        if !packing.set(name, value) {
            self.fail(INVALID_VALUE);
            return;
        }

        unsafe { (self.gl.PixelStorei)(name, value as i32) };
    }

    fn set_varyings(&mut self) {
        let Some(program) = self.object(b'P', self.at(0)) else {
            return;
        };

        let text = String::from_utf8_lossy(self.bytes);
        let names: Vec<CString> = text.split('\n').filter_map(|name| CString::new(name).ok()).collect();
        let places: Vec<_> = names.iter().map(|name| name.as_ptr()).collect();
        unsafe { (self.gl.TransformFeedbackVaryings)(program, places.len() as i32, places.as_ptr(), self.word(1)) };
    }

    fn set_source(&mut self) {
        let Some(shader) = self.object(b'S', self.at(0)) else {
            return;
        };

        let text = shaders::clean(&String::from_utf8_lossy(self.bytes));
        let (place, length) = (text.as_ptr().cast::<c_char>(), text.len() as i32);
        unsafe { (self.gl.ShaderSource)(shader, 1, &place, &length) };
    }

    fn resolved<R>(&mut self, run: impl FnOnce(&mut Self) -> R) -> R {
        if !self.canvas.reads_home || !self.canvas.shape.is_smooth {
            return run(self);
        }

        let drawn = self.number(DRAW_FRAMEBUFFER - 3) as u32;
        let has_scissor = unsafe { (self.gl.IsEnabled)(SCISSOR) } != 0;
        let (w, h) = (self.canvas.shape.width as i32, self.canvas.shape.height as i32);
        unsafe {
            (self.gl.Disable)(SCISSOR);
            (self.gl.BindFramebuffer)(DRAW_FRAMEBUFFER, self.canvas.back.smooth_frame);
            (self.gl.BlitFramebuffer)(0, 0, w, h, 0, 0, w, h, 0x4000, 0x2600);
            (self.gl.BindFramebuffer)(DRAW_FRAMEBUFFER, drawn);
            (self.gl.BindFramebuffer)(READ_FRAMEBUFFER, self.canvas.back.smooth_frame);
            if has_scissor {
                (self.gl.Enable)(SCISSOR);
            }
        }

        let result = run(self);
        unsafe { (self.gl.BindFramebuffer)(READ_FRAMEBUFFER, self.canvas.back.frame) };

        result
    }

    fn bound_size(&self, is_texture: bool, name: u32, level: i32) -> Option<(i32, i32)> {
        let (mut width, mut height) = ([0i32; 4], [0i32; 4]);
        let gl = self.gl;
        if !is_texture {
            let held = self.number(RENDERBUFFER_BOUND) as u32;
            unsafe {
                (gl.BindRenderbuffer)(RENDERBUFFER, name);
                (gl.GetRenderbufferParameteriv)(RENDERBUFFER, 0x8d42, width.as_mut_ptr());
                (gl.GetRenderbufferParameteriv)(RENDERBUFFER, 0x8d43, height.as_mut_ptr());
                (gl.BindRenderbuffer)(RENDERBUFFER, held);
            }

            return Some((width[0], height[0]));
        }

        let target = *self.canvas.targets.get(&name)?;
        let (binding, face) = match target {
            0x0de1 => (0x8069, target),
            0x8513 => (0x8514, 0x8515),
            0x806f => (0x806a, target),
            0x8c1a => (0x8c1d, target),
            _ => return None,
        };
        let held = self.number(binding) as u32;
        unsafe {
            (gl.BindTexture)(target, name);
            (gl.GetTexLevelParameteriv)(face, level, 0x1000, width.as_mut_ptr());
            (gl.GetTexLevelParameteriv)(face, level, 0x1001, height.as_mut_ptr());
            (gl.BindTexture)(target, held);
        }

        Some((width[0], height[0]))
    }

    fn read_size(&self) -> Option<(i32, i32)> {
        if self.canvas.reads_home {
            return Some((self.canvas.shape.width as i32, self.canvas.shape.height as i32));
        }

        let place = self.number(0x0c02) as u32;
        let read = |wanted: u32| {
            let mut value = [0i32; 4];
            unsafe { (self.gl.GetFramebufferAttachmentParameteriv)(READ_FRAMEBUFFER, place, wanted, value.as_mut_ptr()) };

            value[0]
        };

        match read(0x8cd0) {
            0x1702 => self.bound_size(true, read(0x8cd1) as u32, read(0x8cd2)),
            0x8d41 => self.bound_size(false, read(0x8cd1) as u32, 0),
            _ => None,
        }
    }

    fn copy_texture(&mut self, name: &str) {
        let mut a: [i32; 9] = std::array::from_fn(|index| self.int(index));
        let target = self.word(0);
        let at = match name { "copyTexSubImage3D" => 5, "copyTexSubImage2D" => 4, _ => 3 };
        let Some((across, down)) = self.read_size() else {
            self.fail(0x0506);
            return;
        };

        let (left, top) = (a[at].max(0), a[at + 1].max(0));
        let right = a[at].saturating_add(a[at + 2]).min(across);
        let bottom = a[at + 1].saturating_add(a[at + 3]).min(down);
        let is_inside = a[at + 2] >= 0 && a[at + 3] >= 0;
        let is_cut = is_inside && (left, top, right - left, bottom - top) != (a[at], a[at + 1], a[at + 2], a[at + 3]);
        let mut name = name;
        if is_cut {
            let shift = (left - a[at], top - a[at + 1]);
            if name == "copyTexImage2D" {
                self.zero_texture(target, a[1], a[2] as u32, a[5], a[6]);
                (name, a) = ("copyTexSubImage2D", [a[0], a[1], 0, 0, a[3], a[4], a[5], a[6], 0]);
            }

            if right <= left || bottom <= top {
                return;
            }

            let at = match name { "copyTexSubImage3D" => 5, _ => 4 };
            a[2] += shift.0;
            a[3] += shift.1;
            (a[at], a[at + 1], a[at + 2], a[at + 3]) = (left, top, right - left, bottom - top);
        }

        self.resolved(|turn| unsafe {
            match name {
                "copyTexImage2D" => (turn.gl.CopyTexImage2D)(target, a[1], a[2] as u32, a[3], a[4], a[5], a[6], 0),
                "copyTexSubImage2D" => (turn.gl.CopyTexSubImage2D)(target, a[1], a[2], a[3], a[4], a[5], a[6], a[7]),
                _ => (turn.gl.CopyTexSubImage3D)(target, a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8]),
            }
        });
    }

    fn read_pixels(&mut self, to_buffer: bool) -> Reply {
        let is_bound = self.number(PACK_BOUND) != 0;
        let [x, y, w, h] = [0, 1, 2, 3].map(|index| self.int(index));
        let (format, kind) = (self.word(4), self.word(5));
        let needed = self.canvas.pack.bytes([w as i64, h as i64, 1], format, kind);
        let Some(needed) = needed.filter(|needed| is_bound == to_buffer && *needed <= MOST_READ) else {
            self.fail(INVALID_OPERATION);
            return Reply::default();
        };

        if to_buffer {
            let place = self.at(6).max(0) as usize as *mut u8;
            self.resolved(|turn| unsafe { (turn.gl.ReadPixels)(x, y, w, h, format, kind, place) });

            return Reply::default();
        }

        let room = needed as i32 + SPARE_ROW;
        let mut out = vec![0u8; room as usize];
        self.resolved(|turn| unsafe { (turn.gl.ReadnPixelsEXT)(x, y, w, h, format, kind, room, out.as_mut_ptr()) });
        out.truncate(needed);

        Reply { bytes: Bulk(out), ..Reply::default() }
    }

    fn read_buffer(&mut self) -> Reply {
        let (offset, size) = (self.at(1), self.at(2));
        if offset < 0 || size <= 0 || size as usize > MOST_READ {
            self.fail(INVALID_VALUE);
            return Reply::default();
        }

        let place = unsafe { (self.gl.MapBufferRange)(self.word(0), offset as isize, size as isize, 1) };
        if place.is_null() {
            return Reply::default();
        }

        let bytes = unsafe { std::slice::from_raw_parts(place.cast::<u8>(), size as usize) }.to_vec();
        unsafe { (self.gl.UnmapBuffer)(self.word(0)) };

        Reply { bytes: Bulk(bytes), ..Reply::default() }
    }

    fn program_number(&self, program: u32, name: u32) -> i32 {
        let mut values = [0i32; 16];
        unsafe { (self.gl.GetProgramiv)(program, name, values.as_mut_ptr()) };

        values[0]
    }

    fn uniform_places(&self, program: u32, name: &str, size: i32) -> Vec<i32> {
        let place = |name: String| {
            let name = CString::new(name).unwrap_or_default();

            unsafe { (self.gl.GetUniformLocation)(program, name.as_ptr()) }
        };

        match name.strip_suffix("[0]") {
            Some(base) => (0..size.min(1024)).map(|index| place(format!("{base}[{index}]"))).collect(),
            None => vec![place(name.to_string())],
        }
    }

    fn describe_program(&mut self) -> Reply {
        let Some(program) = self.object(b'P', self.at(0)).filter(|program| *program != 0) else {
            return Reply::default();
        };

        let log = text_of(self.program_number(program, 0x8b84), |room, length, place| unsafe {
            (self.gl.GetProgramInfoLog)(program, room, length, place);
        });
        let mut uniforms = Vec::new();
        for index in 0..self.program_number(program, 0x8b86).clamp(0, 4096) as u32 {
            let (mut size, mut kind) = (0, 0);
            let name = text_of(1024, |room, length, place| unsafe {
                (self.gl.GetActiveUniform)(program, index, room, length, &mut size, &mut kind, place);
            });
            let details = [0x8a3a, 0x8a3b, 0x8a3c, 0x8a3d, 0x8a3e].map(|wanted| {
                let mut value = 0;
                unsafe { (self.gl.GetActiveUniformsiv)(program, 1, &index, wanted, &mut value) };

                value
            });
            let places = self.uniform_places(program, &name, size);
            uniforms.push(format!("[{name:?},{size},{kind},{places:?},{details:?}]"));
        }

        let mut attributes = Vec::new();
        for index in 0..self.program_number(program, 0x8b89).clamp(0, 256) as u32 {
            let (mut size, mut kind) = (0, 0);
            let name = text_of(1024, |room, length, place| unsafe {
                (self.gl.GetActiveAttrib)(program, index, room, length, &mut size, &mut kind, place);
            });
            let own = CString::new(name.as_str()).unwrap_or_default();
            let place = unsafe { (self.gl.GetAttribLocation)(program, own.as_ptr()) };
            attributes.push(format!("[{name:?},{size},{kind},{place}]"));
        }

        let mut blocks = Vec::new();
        for index in 0..self.program_number(program, 0x8a36).clamp(0, 256) as u32 {
            blocks.push(self.describe_block(program, index));
        }

        let state = [0x8b82, 0x8b83, 0x8b85, 0x8c83, 0x8c7f].map(|name| self.program_number(program, name));
        let text = format!(
            "{{\"state\":{state:?},\"uniforms\":[{}],\"attributes\":[{}],\"blocks\":[{}]}}",
            uniforms.join(","),
            attributes.join(","),
            blocks.join(",")
        );

        Reply { text, bytes: Bulk(log.into_bytes()), ..Reply::default() }
    }

    fn describe_block(&self, program: u32, index: u32) -> String {
        let name = text_of(1024, |room, length, place| unsafe {
            (self.gl.GetActiveUniformBlockName)(program, index, room, length, place);
        });
        let read = |wanted: u32, count: usize| {
            let mut values = vec![0i32; count.max(16)];
            unsafe { (self.gl.GetActiveUniformBlockiv)(program, index, wanted, values.as_mut_ptr()) };
            values.truncate(count);

            values
        };
        let count = read(0x8a42, 1)[0].clamp(0, 4096) as usize;
        let numbers = [0x8a3f, 0x8a40, 0x8a44, 0x8a46].map(|wanted| read(wanted, 1)[0]);

        format!("[{name:?},{numbers:?},{:?}]", read(0x8a43, count))
    }

    fn shader_state(&mut self) -> Reply {
        let Some(shader) = self.object(b'S', self.at(0)).filter(|shader| *shader != 0) else {
            return Reply::default();
        };

        let read = |name: u32| {
            let mut value = [0i32; 4];
            unsafe { (self.gl.GetShaderiv)(shader, name, value.as_mut_ptr()) };

            value[0]
        };
        let text = text_of(read(0x8b84), |room, length, place| unsafe { (self.gl.GetShaderInfoLog)(shader, room, length, place) });

        Reply { text, ..numbers(&[read(0x8b81)]) }
    }

    fn get_numbers(&self) -> Reply {
        let name = self.word(0);
        let count = self.at(2).clamp(1, NUMBERS as i64) as usize;
        let mut whole = [0i32; NUMBERS];
        let mut parts = [0f32; NUMBERS];
        let mut flags = [0u8; NUMBERS];
        unsafe {
            match self.at(1) {
                0 => (self.gl.GetIntegerv)(name, whole.as_mut_ptr()),
                1 => (self.gl.GetFloatv)(name, parts.as_mut_ptr()),
                _ => (self.gl.GetBooleanv)(name, flags.as_mut_ptr()),
            }
        }

        let list = (0..count).map(|index| whole[index] as f64 + parts[index] as f64 + flags[index] as f64);

        Reply { numbers: list.collect(), ..Reply::default() }
    }

    fn get_binding(&self) -> Reply {
        let name = self.number(self.word(0)) as u32;
        let kind = self.at(1) as u8;

        Reply { numbers: vec![self.id_of(kind, name)], ..Reply::default() }
    }

    fn get_attachment(&mut self) -> Reply {
        let is_home = match self.word(0) { READ_FRAMEBUFFER => self.canvas.reads_home, _ => self.canvas.draws_home };
        let attachment = match (is_home, self.word(1)) {
            (true, BACK) => COLOR_0,
            (true, 0x1801) => 0x8d00,
            (true, 0x1802) => 0x8d20,
            (_, other) => other,
        };
        let read = |name: u32| {
            let mut value = [0i32; 4];
            unsafe { (self.gl.GetFramebufferAttachmentParameteriv)(self.word(0), attachment, name, value.as_mut_ptr()) };

            value[0]
        };
        let value = read(self.word(2));
        if self.word(2) != 0x8cd1 || is_home || value == 0 {
            return numbers(&[value]);
        }

        let is_texture = read(0x8cd0) == 0x1702;
        let kind = match is_texture { true => b'T', false => b'R' };

        Reply { numbers: vec![self.id_of(kind, value as u32), is_texture as i32 as f64], ..Reply::default() }
    }

    fn get_attribute(&mut self) -> Reply {
        let (index, name) = (self.word(0), self.word(1));
        if name == 0x8626 {
            let mut parts = [0f32; 4];
            unsafe { (self.gl.GetVertexAttribfv)(index, name, parts.as_mut_ptr()) };

            return Reply { numbers: parts.map(f64::from).to_vec(), ..Reply::default() };
        }

        if name == 0x8645 {
            let mut place = ptr::null_mut();
            unsafe { (self.gl.GetVertexAttribPointerv)(index, name, &mut place) };

            return Reply { numbers: vec![place as usize as f64], ..Reply::default() };
        }

        let mut value = [0i32; 4];
        unsafe { (self.gl.GetVertexAttribiv)(index, name, value.as_mut_ptr()) };

        match name {
            ATTRIB_BUFFER => Reply { numbers: vec![self.id_of(b'B', value[0] as u32)], ..Reply::default() },
            _ => numbers(&value[..1]),
        }
    }

    fn get_uniform(&mut self) -> Reply {
        let Some(program) = self.object(b'P', self.at(0)) else {
            return Reply::default();
        };

        let place = self.int(1);
        let count = self.at(3).clamp(1, 16) as usize;
        let mut whole = [0i32; 16];
        let mut parts = [0f32; 16];
        let mut plain = [0u32; 16];
        unsafe {
            match self.at(2) {
                0 => (self.gl.GetUniformfv)(program, place, parts.as_mut_ptr()),
                1 => (self.gl.GetUniformiv)(program, place, whole.as_mut_ptr()),
                _ => (self.gl.GetUniformuiv)(program, place, plain.as_mut_ptr()),
            }
        }

        let list = (0..count).map(|index| whole[index] as f64 + parts[index] as f64 + plain[index] as f64);

        Reply { numbers: list.collect(), ..Reply::default() }
    }

    fn get_parameter(&mut self, name: &str) -> Reply {
        let (first, wanted, is_float) = (self.word(0), self.word(1), self.at(2) != 0);
        let mut whole = [0i32; 16];
        let mut parts = [0f32; 16];
        let sampler = match name {
            "getSamplerParameter" => self.object(b'L', self.at(0)),
            _ => Some(0),
        };
        let Some(sampler) = sampler else {
            return Reply::default();
        };

        unsafe {
            match (name, is_float) {
                ("getTexParameter", true) => (self.gl.GetTexParameterfv)(first, wanted, parts.as_mut_ptr()),
                ("getTexParameter", false) => (self.gl.GetTexParameteriv)(first, wanted, whole.as_mut_ptr()),
                ("getSamplerParameter", true) => (self.gl.GetSamplerParameterfv)(sampler, wanted, parts.as_mut_ptr()),
                ("getSamplerParameter", false) => (self.gl.GetSamplerParameteriv)(sampler, wanted, whole.as_mut_ptr()),
                ("getRenderbufferParameter", _) => (self.gl.GetRenderbufferParameteriv)(first, wanted, whole.as_mut_ptr()),
                ("getBufferParameter", _) => (self.gl.GetBufferParameteriv)(first, wanted, whole.as_mut_ptr()),
                _ => (self.gl.GetQueryiv)(first, wanted, whole.as_mut_ptr()),
            }
        }

        Reply { numbers: vec![whole[0] as f64 + parts[0] as f64], ..Reply::default() }
    }

    fn get_indexed(&self) -> Reply {
        let (name, index, is_buffer) = (self.word(0), self.word(1), self.at(2) != 0);
        if !is_buffer {
            let mut value = [0i64; 4];
            unsafe { (self.gl.GetInteger64i_v)(name, index, value.as_mut_ptr()) };

            return Reply { numbers: vec![value[0] as f64], ..Reply::default() };
        }

        let mut value = [0i32; 4];
        unsafe { (self.gl.GetIntegeri_v)(name, index, value.as_mut_ptr()) };

        Reply { numbers: vec![self.id_of(b'B', value[0] as u32)], ..Reply::default() }
    }

    fn get_query(&mut self) -> Reply {
        let Some(query) = self.object(b'Q', self.at(0)) else {
            return Reply::default();
        };

        let mut value = [0u32; 4];
        unsafe { (self.gl.GetQueryObjectuiv)(query, self.word(1), value.as_mut_ptr()) };

        Reply { numbers: vec![value[0] as f64], ..Reply::default() }
    }

    fn get_varying(&mut self) -> Reply {
        let Some(program) = self.object(b'P', self.at(0)) else {
            return Reply::default();
        };

        let (mut size, mut kind) = (0, 0);
        let text = text_of(1024, |room, length, place| unsafe {
            (self.gl.GetTransformFeedbackVarying)(program, self.word(1), room, length, &mut size, &mut kind, place);
        });

        Reply { text, ..numbers(&[size, kind as i32]) }
    }

    fn sync_call(&mut self, name: &str) -> Reply {
        let id = self.word(0);
        if name == "fenceSync" {
            let sync = unsafe { (self.gl.FenceSync)(0x9117, 0) };
            self.canvas.syncs.insert(id, sync);

            return Reply::default();
        }

        let Some(sync) = self.canvas.syncs.get(&id).copied() else {
            self.fail(INVALID_VALUE);
            return Reply::default();
        };

        match name {
            "deleteSync" => {
                self.canvas.syncs.remove(&id);
                unsafe { (self.gl.DeleteSync)(sync) };

                Reply::default()
            }
            "clientWaitSync" => numbers(&[unsafe { (self.gl.ClientWaitSync)(sync, self.word(1) & 1, 0) } as i32]),
            _ => {
                let mut value = [0i32; 4];
                unsafe { (self.gl.GetSynciv)(sync, 0x9114, 1, ptr::null_mut(), value.as_mut_ptr()) };

                numbers(&value[..1])
            }
        }
    }

    fn text(&self) -> CString {
        CString::new(self.bytes).unwrap_or_default()
    }

    fn bind_buffer(&mut self, name: &str) {
        let at = match name { "bindBuffer" => 1, _ => 2 };
        let Some(buffer) = self.object(b'B', self.at(at)) else {
            return;
        };

        let (target, index) = (self.word(0), self.word(1));
        unsafe {
            match name {
                "bindBuffer" => (self.gl.BindBuffer)(target, buffer),
                "bindBufferBase" => (self.gl.BindBufferBase)(target, index, buffer),
                _ => (self.gl.BindBufferRange)(target, index, buffer, self.at(3) as isize, self.at(4) as isize),
            }
        }
    }

    fn invalidate(&mut self, is_part: bool) {
        let is_home = match self.word(0) { READ_FRAMEBUFFER => self.canvas.reads_home, _ => self.canvas.draws_home };
        if is_home {
            return;
        }

        let list = words(self.bytes, u32::from_ne_bytes);
        let count = list.len().min(16) as i32;
        let [x, y, w, h] = [1, 2, 3, 4].map(|index| self.int(index));
        unsafe {
            match is_part {
                true => (self.gl.InvalidateSubFramebuffer)(self.word(0), count, list.as_ptr(), x, y, w, h),
                false => (self.gl.InvalidateFramebuffer)(self.word(0), count, list.as_ptr()),
            }
        }
    }

    fn special(&mut self, call: &Call, plain: &dyn Fn(&str) -> *mut c_void, function: *mut c_void) -> Reply {
        let done = Reply::default;
        let gl = self.gl;
        match call.name {
            name if name.starts_with("create") => self.make(call, function),
            name if name.starts_with("delete") && name != "deleteSync" => self.drop_object(call, function),
            "bindBuffer" | "bindBufferBase" | "bindBufferRange" => self.bind_buffer(call.name),
            "bindFramebuffer" => self.bind_frame(),
            "bindVertexArray" => {
                let Some(array) = self.object(b'V', self.at(0)) else {
                    return done();
                };

                self.canvas.attribs_are_fine = false;
                let array = match array { 0 => self.canvas.home_array, other => other };
                unsafe { (gl.BindVertexArray)(array) };
            }
            "enableVertexAttribArray" => {
                self.canvas.attribs_are_fine = false;
                unsafe { (gl.EnableVertexAttribArray)(self.word(0)) };
            }
            "disableVertexAttribArray" => {
                self.canvas.attribs_are_fine = false;
                unsafe { (gl.DisableVertexAttribArray)(self.word(0)) };
            }
            "vertexAttribPointer" => self.point_attribute(false),
            "vertexAttribIPointer" => self.point_attribute(true),
            "pixelStorei" => self.set_store(),
            "bindAttribLocation" => {
                if let Some(program) = self.object(b'P', self.at(0)) {
                    unsafe { (gl.BindAttribLocation)(program, self.word(1), self.text().as_ptr()) };
                }
            }
            "shaderSource" => self.set_source(),
            "transformFeedbackVaryings" => self.set_varyings(),
            "bufferData" => self.fill_buffer(self.bytes.len(), self.word(1), false),
            "bufferSize" if self.at(1) < 0 => self.fail(INVALID_VALUE),
            "bufferSize" => self.fill_buffer(self.at(1).max(0) as usize, self.word(2), true),
            "bufferSubData" => {
                let size = self.bytes.len() as isize;
                unsafe { (gl.BufferSubData)(self.word(0), self.at(1) as isize, size, self.bytes.as_ptr()) };
            }
            name if name.starts_with("tex") => self.texture(name),
            name if name.starts_with("compressed") => self.packed_texture(name),
            name if name.starts_with("copyTex") => self.copy_texture(name),
            "uniformList" => self.uniform_list(plain),
            "uniformMatrix" => self.uniform_matrix(plain),
            "clearBufferList" => self.clear_buffer(),
            "drawBuffers" => self.choose_draw_buffers(),
            "readBuffer" => self.choose_read_buffer(),
            "invalidateFramebuffer" => self.invalidate(false),
            "invalidateSubFramebuffer" => self.invalidate(true),
            "blitFramebuffer" => {
                let a: [i32; 8] = std::array::from_fn(|index| self.int(index));
                let (mask, filter) = (self.word(8), self.word(9));
                let is_color_only = mask == 0x4000;
                let blit = |turn: &mut Self| unsafe {
                    (turn.gl.BlitFramebuffer)(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], mask, filter);
                };
                match is_color_only {
                    true => self.resolved(blit),
                    false => blit(self),
                }
            }
            "fenceSync" | "deleteSync" | "clientWaitSync" | "getSyncStatus" => return self.sync_call(call.name),
            "readPixelsTo" => return self.read_pixels(true),
            "readPixels" => return self.read_pixels(false),
            "getError" => {
                let own = std::mem::take(&mut self.canvas.fault);
                let error = match own { 0 => unsafe { (gl.GetError)() }, error => error };

                return numbers(&[error as i32]);
            }
            "getNumbers" => return self.get_numbers(),
            "getBinding" => return self.get_binding(),
            "isEnabled" => return numbers(&[unsafe { (gl.IsEnabled)(self.word(0)) } as i32]),
            "checkFramebufferStatus" => return numbers(&[unsafe { (gl.CheckFramebufferStatus)(self.word(0)) } as i32]),
            "getShader" => return self.shader_state(),
            "describeProgram" => return self.describe_program(),
            "getShaderPrecisionFormat" => {
                let (mut range, mut precision) = ([0i32; 2], 0);
                unsafe { (gl.GetShaderPrecisionFormat)(self.word(0), self.word(1), range.as_mut_ptr(), &mut precision) };

                return numbers(&[range[0], range[1], precision]);
            }
            "getTexParameter" | "getSamplerParameter" | "getRenderbufferParameter" | "getBufferParameter" | "getQuery" => {
                return self.get_parameter(call.name);
            }
            "getFramebufferAttachmentParameter" => return self.get_attachment(),
            "getVertexAttrib" => return self.get_attribute(),
            "getUniform" => return self.get_uniform(),
            "getFragDataLocation" => {
                let program = self.object(b'P', self.at(0)).unwrap_or(0);

                return numbers(&[unsafe { (gl.GetFragDataLocation)(program, self.text().as_ptr()) }]);
            }
            "getQueryParameter" => return self.get_query(),
            "getInternalformatSamples" => {
                let mut list = [0i32; 32];
                unsafe { (gl.GetInternalformativ)(self.word(0), self.word(1), 0x80a9, 32, list.as_mut_ptr()) };

                return numbers(&list.into_iter().filter(|count| *count > 0).collect::<Vec<_>>());
            }
            "getBufferSubData" => return self.read_buffer(),
            "getTransformFeedbackVarying" => return self.get_varying(),
            "getIndexedNumber" => return self.get_indexed(),
            _ => {}
        }

        done()
    }

    fn furnish(&mut self) {
        let gl = self.gl;
        let shape = self.canvas.shape;
        let (w, h) = (shape.width as i32, shape.height as i32);
        let samples = match shape.is_smooth { true => SMOOTH_SAMPLES, false => 0 };
        let color = match shape.has_alpha { true => 0x8058, false => 0x8051 };
        let (depth, spot) = match (shape.has_depth, shape.has_stencil) {
            (true, false) => (0x81a6, 0x8d00),
            (false, true) => (0x8d48, 0x8d20),
            _ => (0x88f0, 0x821a),
        };
        let held = self.number(RENDERBUFFER_BOUND) as u32;
        let (drawn, read) = (self.number(DRAW_FRAMEBUFFER - 3) as u32, self.number(0x8caa) as u32);
        let back = &self.canvas.back;
        let store = |buffer: u32, format: u32, samples: i32| unsafe {
            (gl.BindRenderbuffer)(RENDERBUFFER, buffer);
            (gl.RenderbufferStorageMultisample)(RENDERBUFFER, samples, format, w, h);
        };
        unsafe {
            store(back.color, color, samples);
            (gl.BindFramebuffer)(FRAMEBUFFER, back.frame);
            (gl.FramebufferRenderbuffer)(FRAMEBUFFER, COLOR_0, RENDERBUFFER, back.color);
            if shape.has_depth || shape.has_stencil {
                store(back.depth, depth, samples);
                (gl.FramebufferRenderbuffer)(FRAMEBUFFER, spot, RENDERBUFFER, back.depth);
            }

            if shape.is_smooth {
                store(back.smooth_color, color, 0);
                (gl.BindFramebuffer)(FRAMEBUFFER, back.smooth_frame);
                (gl.FramebufferRenderbuffer)(FRAMEBUFFER, COLOR_0, RENDERBUFFER, back.smooth_color);
            }

            (gl.BindRenderbuffer)(RENDERBUFFER, held);
            (gl.BindFramebuffer)(DRAW_FRAMEBUFFER, match drawn { 0 => back.frame, other => other });
            (gl.BindFramebuffer)(READ_FRAMEBUFFER, match read { 0 => back.frame, other => other });
        }

        self.wipe();
    }

    fn zero_texture(&mut self, target: u32, level: i32, internal: u32, width: i32, height: i32) {
        let Some((format, kind)) = store_format(internal) else {
            self.fail(INVALID_OPERATION);
            return;
        };

        let size = PLAIN_PACKING.bytes([width as i64, height as i64, 1], format, kind).unwrap_or(0);
        let zeros = vec![0u8; size.min(MOST_BYTES)];
        self.with_plain_unpack(|gl| unsafe {
            (gl.TexImage2D)(target, level, internal as i32, width, height, 0, format, kind, zeros.as_ptr());
        });
    }

    fn with_plain_unpack(&mut self, run: impl FnOnce(&Gl)) {
        let held = self.number(UNPACK_BOUND) as u32;
        let set = |packing: Packing| {
            let list = [
                (0x0cf5, packing.align),
                (0x0cf2, packing.row),
                (0x806e, packing.rows),
                (0x0cf4, packing.skip_pixels),
                (0x0cf3, packing.skip_rows),
                (0x806d, packing.skip_images),
            ];
            for (name, value) in list {
                unsafe { (self.gl.PixelStorei)(name, value as i32) };
            }
        };
        unsafe { (self.gl.BindBuffer)(UNPACK_BUFFER, 0) };
        set(PLAIN_PACKING);
        run(self.gl);
        set(self.canvas.unpack);
        unsafe { (self.gl.BindBuffer)(UNPACK_BUFFER, held) };
    }

    fn wipe_texture(&mut self, i: &[i64; 12]) {
        let [target, levels, internal, width, height, depth] = [i[0], i[1], i[2], i[3], i[4], i[5]].map(|value| value as i32);
        let is_deep = matches!(target, 0x806f | 0x8c1a);
        let Some((format, kind)) = store_format(internal as u32) else {
            return;
        };

        let faces: Vec<u32> = match target {
            0x8513 => (0x8515..=0x851a).collect(),
            _ => vec![target as u32],
        };
        for level in 0..levels.clamp(0, 16) {
            let (wide, tall) = ((width >> level).max(1), (height >> level).max(1));
            let layers = match target {
                0x806f => (depth >> level).max(1),
                0x8c1a => depth,
                _ => 1,
            };
            let rows = (WIPE_BYTES / (wide * 16).max(1)).clamp(1, tall);
            let zeros = vec![0u8; wide as usize * 16 * rows as usize];
            let places = faces.iter().flat_map(|face| (0..layers).map(move |layer| (*face, layer)));
            self.with_plain_unpack(|gl| {
                for (face, layer) in places {
                    for top in (0..tall).step_by(rows as usize) {
                        let high = rows.min(tall - top);
                        unsafe {
                            match is_deep {
                                true => (gl.TexSubImage3D)(face, level, 0, top, layer, wide, high, 1, format, kind, zeros.as_ptr()),
                                false => (gl.TexSubImage2D)(face, level, 0, top, wide, high, format, kind, zeros.as_ptr()),
                            }
                        }
                    }
                }
            });
        }
    }

    fn wipe_store(&mut self, internal: u32) {
        let buffer = self.number(RENDERBUFFER_BOUND) as u32;
        let (place, masks) = match internal {
            0x81a5 | 0x81a6 | 0x8cac => (0x8d00, 0x0100),
            0x8d48 => (0x8d20, 0x0400),
            0x88f0 | 0x8cad => (0x821a, 0x0500),
            _ => (COLOR_0, 0x4000),
        };
        let is_whole = store_format(internal).is_some_and(|(format, _)| matches!(format, 0x8d94 | 0x8228 | 0x8d98 | 0x8d99));
        let mut frame = 0;
        unsafe { (self.gl.GenFramebuffers)(1, &mut frame) };
        self.on_clean_frame(frame, |gl| unsafe {
            (gl.FramebufferRenderbuffer)(DRAW_FRAMEBUFFER, place, RENDERBUFFER, buffer);
            if (gl.CheckFramebufferStatus)(DRAW_FRAMEBUFFER) != 0x8cd5 {
                return;
            }

            match is_whole {
                true => (gl.ClearBufferiv)(0x1800, 0, [0i32; 4].as_ptr()),
                false => (gl.Clear)(masks),
            }
        });
        unsafe { (self.gl.DeleteFramebuffers)(1, &frame) };
    }

    fn wipe(&mut self) {
        let (frame, buffer, home_draw) = (self.canvas.back.frame, COLOR_0, self.canvas.home_draw);
        self.on_clean_frame(frame, |gl| unsafe {
            (gl.DrawBuffers)(1, &buffer);
            (gl.Clear)(0x4500);
            (gl.DrawBuffers)(1, &home_draw);
        });
    }

    fn on_clean_frame(&mut self, frame: u32, run: impl FnOnce(&Gl)) {
        let gl = self.gl;
        let drawn = self.number(DRAW_FRAMEBUFFER - 3) as u32;
        let [has_scissor, discards] = [SCISSOR, DISCARD].map(|switch| unsafe { (gl.IsEnabled)(switch) } != 0);
        let (mut color, mut depth) = ([0f32; 4], [0f32; 4]);
        let (mut mask, mut depth_mask) = ([0u8; 4], [0u8; 4]);
        let (stencil, front, rear) = (self.number(0x0b91), self.number(0x0b98), self.number(0x8ca5));
        unsafe {
            (gl.GetFloatv)(0x0c22, color.as_mut_ptr());
            (gl.GetFloatv)(0x0b73, depth.as_mut_ptr());
            (gl.GetBooleanv)(0x0c23, mask.as_mut_ptr());
            (gl.GetBooleanv)(0x0b72, depth_mask.as_mut_ptr());
            (gl.BindFramebuffer)(DRAW_FRAMEBUFFER, frame);
            (gl.Disable)(SCISSOR);
            (gl.Disable)(DISCARD);
            (gl.ColorMask)(1, 1, 1, 1);
            (gl.DepthMask)(1);
            (gl.StencilMask)(u32::MAX);
            (gl.ClearColor)(0.0, 0.0, 0.0, 0.0);
            (gl.ClearDepthf)(1.0);
            (gl.ClearStencil)(0);
            run(gl);
            (gl.ClearColor)(color[0], color[1], color[2], color[3]);
            (gl.ClearDepthf)(depth[0]);
            (gl.ClearStencil)(stencil);
            (gl.ColorMask)(mask[0], mask[1], mask[2], mask[3]);
            (gl.DepthMask)(depth_mask[0]);
            (gl.StencilMaskSeparate)(0x0404, front as u32);
            (gl.StencilMaskSeparate)(BACK, rear as u32);
            for (switch, was_on) in [(SCISSOR, has_scissor), (DISCARD, discards)] {
                if was_on {
                    (gl.Enable)(switch);
                }
            }

            (gl.BindFramebuffer)(DRAW_FRAMEBUFFER, drawn);
        }
    }

    fn set_packing(&self, packing: Packing) {
        for (name, value) in [(0x0d05, packing.align), (0x0d02, packing.row), (0x0d04, packing.skip_pixels), (0x0d03, packing.skip_rows)] {
            unsafe { (self.gl.PixelStorei)(name, value as i32) };
        }
    }

    fn show(&mut self, is_final: bool) -> bool {
        let gl = self.gl;
        let (w, h) = (self.canvas.shape.width, self.canvas.shape.height);
        if self.canvas.screen.is_none() {
            let size = w as usize * h as usize * 4;
            let file = shared_memory(size).ok();
            self.canvas.screen = file.and_then(|file| Shared::map(&file, size).ok().map(|shared| (file, shared)));
            self.canvas.is_new_screen = true;
        }

        let Some(place) = self.canvas.screen.as_ref().map(|(_, shared)| shared.bytes()) else {
            return false;
        };

        let read = self.number(0x8caa) as u32;
        let held = self.number(PACK_BOUND) as u32;
        let was_home = std::mem::replace(&mut self.canvas.reads_home, true);
        self.set_packing(PLAIN_PACKING);
        unsafe {
            (gl.BindBuffer)(PACK_BUFFER, 0);
            (gl.BindFramebuffer)(READ_FRAMEBUFFER, self.canvas.back.frame);
            (gl.ReadBuffer)(COLOR_0);
        }
        self.resolved(|turn| unsafe { (turn.gl.ReadPixels)(0, 0, w as i32, h as i32, RGBA, UNSIGNED_BYTE, place) });
        unsafe {
            (gl.ReadBuffer)(self.canvas.home_read);
            (gl.BindFramebuffer)(READ_FRAMEBUFFER, read);
            (gl.BindBuffer)(PACK_BUFFER, held);
        }
        self.canvas.reads_home = was_home;
        self.set_packing(self.canvas.pack);
        if is_final && !self.canvas.shape.keeps {
            self.wipe();
        }

        true
    }
}

impl Machine {
    fn start(only_software: bool) -> Option<Machine> {
        let egl = Egl::open(only_software)?;
        let context = egl.context()?;
        egl.enter(&context).then_some(())?;
        let gl = Gl::load(&egl)?;
        let plain = CALLS.iter().map(|call| egl.find(&real_name(call))).collect();
        let text = unsafe { (gl.GetString)(0x1f03) };
        let extensions = match text.is_null() {
            true => String::new(),
            false => unsafe { CStr::from_ptr(text) }.to_string_lossy().into_owned(),
        };
        let reset_status = egl.find("glGetGraphicsResetStatusEXT");
        let machine = Machine { egl, gl, plain, reset_status, extensions, canvases: HashMap::new(), current: None };
        machine.warm_up();
        machine.egl.close(context);

        Some(machine)
    }

    fn warm_up(&self) {
        let gl = &self.gl;
        let sources = [
            ("attribute vec4 a; varying vec2 v; void main() { v = a.xy; gl_Position = a; }", 0x8b31),
            ("precision mediump float; varying vec2 v; uniform sampler2D t; void main() { gl_FragColor = texture2D(t, v); }", 0x8b30),
            ("#version 300 es\nin vec4 a; out vec2 v; void main() { v = a.xy; gl_Position = a; }", 0x8b31),
            ("#version 300 es\nprecision highp float; in vec2 v; out vec4 c; void main() { c = vec4(sin(v), 0.0, 1.0); }", 0x8b30),
        ];
        let mut out = [0u32; 16];
        unsafe {
            for pair in sources.chunks(2) {
                let program = (gl.CreateProgram)();
                for (source, kind) in pair {
                    let shader = (gl.CreateShader)(*kind);
                    let (place, length) = (source.as_ptr().cast::<c_char>(), source.len() as i32);
                    (gl.ShaderSource)(shader, 1, &place, &length);
                    (gl.CompileShader)(shader);
                    (gl.AttachShader)(program, shader);
                }

                (gl.LinkProgram)(program);
                (gl.UseProgram)(program);
                let (mut buffer, mut color, mut frame) = (0, 0, 0);
                (gl.GenBuffers)(1, &mut buffer);
                (gl.BindBuffer)(ARRAY_BUFFER, buffer);
                (gl.BufferData)(ARRAY_BUFFER, 48, [0u8; 48].as_ptr(), 0x88e4);
                (gl.EnableVertexAttribArray)(0);
                (gl.VertexAttribPointer)(0, 4, FLOAT, 0, 0, ptr::null());
                self.generate("glGenRenderbuffers", &mut color);
                self.generate("glGenFramebuffers", &mut frame);
                (gl.BindRenderbuffer)(RENDERBUFFER, color);
                (gl.RenderbufferStorage)(RENDERBUFFER, 0x8058, 4, 4);
                (gl.BindFramebuffer)(FRAMEBUFFER, frame);
                (gl.FramebufferRenderbuffer)(FRAMEBUFFER, COLOR_0, RENDERBUFFER, color);
                (gl.Viewport)(0, 0, 4, 4);
                (gl.DrawArrays)(4, 0, 3);
                (gl.ReadPixels)(0, 0, 4, 4, RGBA, UNSIGNED_BYTE, out.as_mut_ptr().cast());
            }

            (gl.Finish)();
        }
    }

    fn generate(&self, function: &str, name: &mut u32) {
        let found = self.egl.find(function);
        if !found.is_null() {
            let run: unsafe extern "C" fn(i32, *mut u32) = unsafe { std::mem::transmute(found) };
            unsafe { run(1, name) };
        }
    }

    fn open(&mut self, id: u32, mut shape: Shape) -> bool {
        if self.canvases.contains_key(&id) {
            return false;
        }

        let oldest = self.canvases.keys().min().copied();
        if let Some(oldest) = oldest.filter(|_| self.canvases.len() >= MOST_CANVASES) {
            self.close(oldest);
        }

        let Some(context) = self.egl.context().filter(|context| self.egl.enter(context)) else {
            eprintln!("no graphics context, {} open, error {:#x}", self.canvases.len(), self.egl.error());
            return false;
        };

        shape.width = shape.width.clamp(1, MOST_SIDE);
        shape.height = shape.height.clamp(1, MOST_SIDE);
        let mut back = Back::default();
        let mut home_array = 0;
        self.generate("glGenVertexArrays", &mut home_array);
        for name in [&mut back.frame, &mut back.smooth_frame] {
            self.generate("glGenFramebuffers", name);
        }

        for name in [&mut back.color, &mut back.depth, &mut back.smooth_color] {
            self.generate("glGenRenderbuffers", name);
        }

        let canvas = Canvas {
            context,
            shape,
            names: HashMap::new(),
            ids: HashMap::new(),
            targets: HashMap::new(),
            syncs: HashMap::new(),
            back,
            home_array,
            pack: PLAIN_PACKING,
            unpack: PLAIN_PACKING,
            attribs_are_fine: false,
            draws_home: true,
            reads_home: true,
            home_read: COLOR_0,
            home_draw: COLOR_0,
            fault: 0,
            screen: None,
            is_new_screen: false,
        };
        self.canvases.insert(id, canvas);
        self.current = Some(id);
        self.with_turn(id, &[], &[], |turn| {
            unsafe {
                (turn.gl.BindVertexArray)(turn.canvas.home_array);
                (turn.gl.Viewport)(0, 0, shape.width as i32, shape.height as i32);
                (turn.gl.Scissor)(0, 0, shape.width as i32, shape.height as i32);
                if shape.is_second {
                    (turn.gl.Enable)(0x8d69);
                }
            }

            turn.furnish();
            let is_whole = unsafe { (turn.gl.CheckFramebufferStatus)(DRAW_FRAMEBUFFER) } == 0x8cd5;
            unsafe { (turn.gl.GetError)() };

            is_whole
        })
        .unwrap_or(false)
    }

    fn with_turn<R>(&mut self, id: u32, numbers: &[f64], bytes: &[u8], run: impl FnOnce(&mut Turn) -> R) -> Option<R> {
        let canvas = self.canvases.get_mut(&id)?;
        if self.current != Some(id) {
            self.egl.enter(&canvas.context);
            self.current = Some(id);
        }

        Some(run(&mut Turn { gl: &self.gl, canvas, numbers, bytes }))
    }

    fn run(&mut self, id: u32, command: &Command) -> Reply {
        let index = command.call as usize;
        let Some(call) = CALLS.get(index) else {
            return Reply::default();
        };

        let function = self.plain[index];
        if function.is_null() && (call.kind != Kind::Special || call.name.starts_with("create")) {
            return Reply::default();
        }

        let egl = &self.egl as *const Egl;
        let plain = move |name: &str| unsafe { &*egl }.find(name);

        self.with_turn(id, &command.numbers, &command.bytes.0, |turn| match call.kind {
            Kind::Special => turn.special(call, &plain, function),
            _ => {
                turn.call(call, function);

                Reply::default()
            }
        })
        .unwrap_or_default()
    }

    fn is_lost(&self) -> bool {
        if self.reset_status.is_null() {
            return false;
        }

        let read: unsafe extern "C" fn() -> u32 = unsafe { std::mem::transmute(self.reset_status) };

        unsafe { read() != 0 }
    }

    fn resize(&mut self, id: u32, width: u32, height: u32) {
        self.with_turn(id, &[], &[], |turn| {
            turn.canvas.shape.width = width.clamp(1, MOST_SIDE);
            turn.canvas.shape.height = height.clamp(1, MOST_SIDE);
            turn.canvas.screen = None;
            turn.furnish();
        });
    }

    fn close(&mut self, id: u32) {
        if let Some(canvas) = self.canvases.remove(&id) {
            self.egl.close(canvas.context);
            self.current = None;
        }
    }
}

fn real_name(call: &Call) -> String {
    let group = |verb: &str| match call.takes.as_bytes().first() {
        Some(b'P') => format!("gl{verb}Program"),
        Some(b'S') => format!("gl{verb}Shader"),
        kind => {
            let verb = match verb { "Create" => "Gen", other => other };
            let name = match kind {
                Some(b'B') => "Buffers",
                Some(b'F') => "Framebuffers",
                Some(b'Q') => "Queries",
                Some(b'R') => "Renderbuffers",
                Some(b'L') => "Samplers",
                Some(b'T') => "Textures",
                Some(b'X') => "TransformFeedbacks",
                _ => "VertexArrays",
            };

            format!("gl{verb}{name}")
        }
    };

    match call.kind == Kind::Special {
        true if call.name.starts_with("create") => group("Create"),
        true if call.name.starts_with("delete") && call.name != "deleteSync" => group("Delete"),
        _ => plain_name(call),
    }
}

fn show(machine: &mut Machine, id: u32, is_final: bool, wire: &Wire) -> bool {
    let is_shown = machine.with_turn(id, &[], &[], |turn| turn.show(is_final));
    let Some(canvas) = machine.canvases.get_mut(&id).filter(|_| is_shown == Some(true)) else {
        return wire.send(&FromGpu::Lost, &[]).is_ok();
    };

    let is_new = std::mem::take(&mut canvas.is_new_screen);
    let files: Vec<_> = canvas.screen.iter().filter(|_| is_new).map(|(file, _)| file.as_raw_fd()).collect();
    let news = FromGpu::Shown { width: canvas.shape.width, height: canvas.shape.height };
    if machine.is_lost() {
        return wire.send(&FromGpu::Lost, &[]).is_ok();
    }

    wire.send(&news, &files).is_ok()
}

fn serve(machine: &mut Machine, wire: &Wire) {
    while let Ok(received) = wire.receive::<ToGpu>() {
        let is_fine = match received.message {
            ToGpu::Open { canvas, shape } => {
                let is_open = machine.open(canvas, shape);
                let (is_hardware, extensions) = (machine.egl.is_hardware, machine.extensions.clone());

                wire.send(&FromGpu::Opened { is_open, is_hardware, extensions }, &[]).is_ok()
            }
            ToGpu::Resize { canvas, width, height } => {
                machine.resize(canvas, width, height);

                true
            }
            ToGpu::Run { canvas, wants_reply, .. } if !machine.canvases.contains_key(&canvas) => {
                !wants_reply || wire.send(&FromGpu::Lost, &[]).is_ok()
            }
            ToGpu::Run { canvas, commands, wants_reply } => {
                let reply = commands.iter().map(|command| machine.run(canvas, command)).last().unwrap_or_default();

                !wants_reply || wire.send(&FromGpu::Reply(reply), &[]).is_ok()
            }
            ToGpu::Show { canvas, is_final } => show(machine, canvas, is_final, wire),
            ToGpu::Close { canvas } => {
                machine.close(canvas);

                true
            }
        };
        if !is_fine {
            return;
        }
    }
}

pub fn run() -> ! {
    let wire = Wire::new(UnixStream::from(unsafe { OwnedFd::from_raw_fd(libc::dup(0)) }));
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) };
    let is_hidden = sandbox::isolate_graphics();
    let only_software = !is_hidden || std::env::var_os("TARN_SOFT_GL").is_some();
    let machine = Machine::start(only_software);
    let is_hardware = machine.as_ref().is_some_and(|machine| machine.egl.is_hardware);
    if let Err(error) = sandbox::confine_graphics(is_hidden, is_hardware) {
        eprintln!("Tarn can't lock down its graphics process, so WebGL is off: {error}");
        unsafe { libc::_exit(1) };
    }

    if let Some(mut machine) = machine {
        serve(&mut machine, &wire);
    }

    unsafe { libc::_exit(0) }
}

use serde::{Deserialize, Serialize};
use tiny_skia::{BlendMode, FillRule, Path, Pixmap, PixmapRef, Transform};

use crate::fonts::{FaceId, GlyphImage};
use crate::raster::Mask;

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn shift(&self, dx: f32, dy: f32) -> Rect {
        Rect { x: self.x + dx, y: self.y + dy, ..*self }
    }

    pub fn inset(&self, top: f32, right: f32, bottom: f32, left: f32) -> Rect {
        Rect {
            x: self.x + left,
            y: self.y + top,
            w: (self.w - left - right).max(0.0),
            h: (self.h - top - bottom).max(0.0),
        }
    }

    pub fn grow(&self, amount: f32) -> Rect {
        Rect { x: self.x - amount, y: self.y - amount, w: self.w + amount * 2.0, h: self.h + amount * 2.0 }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    pub fn intersects(&self, other: &Rect) -> bool {
        self.x < other.right() && other.x < self.right() && self.y < other.bottom() && other.y < self.bottom()
    }

    pub fn intersect(&self, other: &Rect) -> Rect {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);

        Rect {
            x,
            y,
            w: (self.right().min(other.right()) - x).max(0.0),
            h: (self.bottom().min(other.bottom()) - y).max(0.0),
        }
    }

    pub fn union(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);

        Rect { x, y, w: self.right().max(other.right()) - x, h: self.bottom().max(other.bottom()) - y }
    }

    pub fn scaled(&self, scale: f32) -> Rect {
        Rect { x: self.x * scale, y: self.y * scale, w: self.w * scale, h: self.h * scale }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }

    pub fn snapped(&self) -> Rect {
        let x = self.x.round();
        let y = self.y.round();

        Rect { x, y, w: self.right().round() - x, h: self.bottom().round() - y }
    }
}

pub type Color = [u8; 4];
pub type Radii = [f32; 4];

pub const fn rgb(hex: u32) -> Color {
    [(hex >> 16) as u8, (hex >> 8) as u8, hex as u8, 255]
}

pub enum Spread {
    Line { from: (f32, f32), to: (f32, f32) },
    Oval { center: (f32, f32), radii: (f32, f32) },
    Sweep { center: (f32, f32), angle: f32 },
}

pub struct Gradient {
    pub spread: Spread,
    pub repeating: bool,
    pub stops: Vec<(f32, Color)>,
}

impl Gradient {
    fn position(&self, x: f32, y: f32) -> f32 {
        match self.spread {
            Spread::Line { from, to } => {
                let (dx, dy) = (to.0 - from.0, to.1 - from.1);

                ((x - from.0) * dx + (y - from.1) * dy) / (dx * dx + dy * dy).max(1e-6)
            }
            Spread::Oval { center, radii } => ((x - center.0) / radii.0.max(1e-3)).hypot((y - center.1) / radii.1.max(1e-3)),
            Spread::Sweep { center, angle } => {
                let turn = (x - center.0).atan2(center.1 - y) - angle;

                (turn / std::f32::consts::TAU).rem_euclid(1.0)
            }
        }
    }

    fn color_at(&self, x: f32, y: f32) -> Color {
        let mut position = self.position(x, y);
        let (first, last) = (self.stops[0].0, self.stops[self.stops.len() - 1].0);
        if self.repeating && last - first > 1e-5 {
            position = first + (position - first).rem_euclid(last - first);
        }

        let after = self.stops.iter().position(|stop| stop.0 > position).unwrap_or(self.stops.len() - 1);
        let (end, over) = self.stops[after];
        let (start, under) = self.stops[after.saturating_sub(1)];
        let ratio = match end > start {
            true => ((position - start) / (end - start)).clamp(0.0, 1.0),
            false => 1.0,
        };
        if over[3] == 255 && under[3] == 255 {
            return std::array::from_fn(|index| (under[index] as f32 + (over[index] as f32 - under[index] as f32) * ratio) as u8);
        }

        let alpha = under[3] as f32 * (1.0 - ratio) + over[3] as f32 * ratio;
        let mix = |index: usize| {
            let sum = under[index] as f32 * under[3] as f32 * (1.0 - ratio) + over[index] as f32 * over[3] as f32 * ratio;

            (sum / alpha.max(1e-3)).min(255.0) as u8
        };

        [mix(0), mix(1), mix(2), alpha as u8]
    }
}

pub struct Canvas<'a> {
    pixels: &'a mut [u32],
    width: usize,
    height: usize,
    pub clip: Rect,
    pub alpha: f32,
    rounds: Vec<(Rect, Radii)>,
}

fn blend(under: u32, color: Color, coverage: u32) -> u32 {
    let alpha = color[3] as u32 * coverage / 255;
    if alpha == 0 {
        return under;
    }

    if alpha >= 255 {
        return 0xff00_0000 | (color[0] as u32) << 16 | (color[1] as u32) << 8 | color[2] as u32;
    }

    let mix = |shift: u32, over: u8| {
        let base = (under >> shift) & 0xff;

        ((base * (255 - alpha) + over as u32 * alpha + 127) / 255) << shift
    };

    mix(24, 255) | mix(16, color[0]) | mix(8, color[1]) | mix(0, color[2])
}

fn blend_premultiplied(under: u32, over: &[u8], opacity: u32) -> u32 {
    let alpha = over[3] as u32 * opacity / 255;
    let mix = |shift: u32, value: u8| {
        let base = (under >> shift) & 0xff;

        ((base * (255 - alpha) + 127) / 255 + value as u32 * opacity / 255).min(255) << shift
    };

    mix(24, over[3]) | mix(16, over[0]) | mix(8, over[1]) | mix(0, over[2])
}

fn mixed(under: u32, over: u32, coverage: u32) -> u32 {
    let part = |shift: u32| {
        let (low, high) = ((under >> shift) & 0xff, (over >> shift) & 0xff);

        ((low * (255 - coverage) + high * coverage + 127) / 255) << shift
    };

    part(24) | part(16) | part(8) | part(0)
}

fn merge(under: u32, over: u32, opacity: u32, mode: BlendMode) -> u32 {
    let over = mixed(0, over, opacity);
    if over == 0 {
        return under;
    }

    let above = 255 - (over >> 24);
    let part = |pixel: u32, shift: u32| (pixel >> shift) & 0xff;
    let plain = |shift: u32| (part(over, shift) + (part(under, shift) * above + 127) / 255).min(255);
    if mode == BlendMode::SourceOver {
        return plain(24) << 24 | plain(16) << 16 | plain(8) << 8 | plain(0);
    }

    let color = |pixel: u32| {
        let alpha = part(pixel, 24).max(1);

        [16, 8, 0].map(|shift| (part(pixel, shift) as f32 / alpha as f32).min(1.0))
    };
    let (alpha, base) = (part(over, 24) as f32 / 255.0, part(under, 24) as f32 / 255.0);
    let (source, target) = (color(over), color(under));
    let mix = blend_colors(source, target, mode);
    let channel = |index: usize| {
        let value = source[index] * alpha * (1.0 - base) + mix[index] * alpha * base + target[index] * base * (1.0 - alpha);

        (value * 255.0 + 0.5).min(255.0) as u32
    };

    plain(24) << 24 | channel(0) << 16 | channel(1) << 8 | channel(2)
}

fn luminosity(color: [f32; 3]) -> f32 {
    color[0] * 0.3 + color[1] * 0.59 + color[2] * 0.11
}

fn with_luminosity(color: [f32; 3], wanted: f32) -> [f32; 3] {
    let shift = wanted - luminosity(color);
    let moved = color.map(|value| value + shift);
    let low = moved.iter().copied().fold(f32::MAX, f32::min);
    let high = moved.iter().copied().fold(f32::MIN, f32::max);
    let squeeze = match (low < 0.0, high > 1.0) {
        (true, _) => wanted / (wanted - low).max(1e-6),
        (_, true) => (1.0 - wanted) / (high - wanted).max(1e-6),
        _ => 1.0,
    };

    moved.map(|value| wanted + (value - wanted) * squeeze)
}

fn blend_colors(source: [f32; 3], target: [f32; 3], mode: BlendMode) -> [f32; 3] {
    match mode {
        BlendMode::Color | BlendMode::Hue => return with_luminosity(source, luminosity(target)),
        BlendMode::Luminosity | BlendMode::Saturation => return with_luminosity(target, luminosity(source)),
        _ => {}
    }

    let hard = |over: f32, base: f32| match over <= 0.5 {
        true => 2.0 * over * base,
        false => 1.0 - 2.0 * (1.0 - over) * (1.0 - base),
    };

    std::array::from_fn(|index| {
        let (s, t) = (source[index], target[index]);
        match mode {
            BlendMode::Multiply => s * t,
            BlendMode::Screen => s + t - s * t,
            BlendMode::Overlay => hard(t, s),
            BlendMode::HardLight => hard(s, t),
            BlendMode::Darken => s.min(t),
            BlendMode::Lighten => s.max(t),
            BlendMode::ColorDodge => (t / (1.0 - s).max(1e-4)).min(1.0),
            BlendMode::ColorBurn => 1.0 - ((1.0 - t) / s.max(1e-4)).min(1.0),
            BlendMode::Difference => (s - t).abs(),
            BlendMode::Exclusion => s + t - 2.0 * s * t,
            BlendMode::SoftLight => (1.0 - 2.0 * s) * t * t + 2.0 * s * t,
            BlendMode::Plus => (s + t).min(1.0),
            _ => s,
        }
    })
}

pub struct Layer {
    pub pixels: Vec<u32>,
    pub width: usize,
    pub height: usize,
}

impl Layer {
    pub fn new(width: usize, height: usize) -> Layer {
        Layer { pixels: vec![0; width * height], width, height }
    }

    fn at(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return 0;
        }

        self.pixels[y as usize * self.width + x as usize]
    }

    fn sample(&self, x: f32, y: f32) -> u32 {
        let (left, top) = (x.floor(), y.floor());
        let across = ((x - left) * 255.0) as u32;
        let down = ((y - top) * 255.0) as u32;
        let (left, top) = (left as i32, top as i32);
        let upper = mixed(self.at(left, top), self.at(left + 1, top), across);
        let lower = mixed(self.at(left, top + 1), self.at(left + 1, top + 1), across);

        mixed(upper, lower, down)
    }

    pub fn cut(&mut self, path: &Path, rule: FillRule, transform: Transform) {
        let Some(mut mask) = tiny_skia::Mask::new(self.width as u32, self.height as u32) else {
            return;
        };

        mask.fill_path(path, rule, true, transform);
        for (pixel, coverage) in self.pixels.iter_mut().zip(mask.data()) {
            *pixel = mixed(0, *pixel, *coverage as u32);
        }
    }
}

struct Bounds {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl<'a> Canvas<'a> {
    pub fn new(pixels: &'a mut [u32], width: usize, height: usize) -> Canvas<'a> {
        Canvas { pixels, width, height, clip: Rect::new(0.0, 0.0, width as f32, height as f32), alpha: 1.0, rounds: Vec::new() }
    }

    pub fn with_clip(&mut self, clip: Rect, draw: impl FnOnce(&mut Canvas<'a>)) {
        let previous = self.clip;
        self.clip = previous.intersect(&clip);
        if !self.clip.is_empty() {
            draw(self);
        }

        self.clip = previous;
    }

    pub fn with_rounds(&mut self, rounds: Vec<(Rect, Radii)>, draw: impl FnOnce(&mut Canvas<'a>)) {
        let before = self.rounds.len();
        self.rounds.extend(rounds);
        draw(self);
        self.rounds.truncate(before);
    }

    fn cuts(&self, bounds: &Bounds) -> Vec<(Rect, Radii)> {
        let area = Rect::new(
            bounds.x0 as f32,
            bounds.y0 as f32,
            (bounds.x1 - bounds.x0) as f32,
            (bounds.y1 - bounds.y0) as f32,
        );
        let touches = |(rect, radii): &&(Rect, Radii)| {
            let most = radii.iter().copied().fold(0.0, f32::max);
            let inside = |shape: Rect| {
                area.x >= shape.x && area.right() <= shape.right() && area.y >= shape.y && area.bottom() <= shape.bottom()
            };

            !inside(rect.inset(most, 0.0, most, 0.0)) && !inside(rect.inset(0.0, most, 0.0, most))
        };

        self.rounds.iter().filter(touches).copied().collect()
    }

    pub fn region(&self, area: &Rect) -> Vec<u32> {
        let (width, height) = (area.w as usize, area.h as usize);
        let mut copy = vec![0; width * height];
        for (index, pixel) in copy.iter_mut().enumerate() {
            let x = (area.x as i32 + (index % width) as i32).clamp(0, self.width as i32 - 1) as usize;
            let y = (area.y as i32 + (index / width) as i32).clamp(0, self.height as i32 - 1) as usize;
            *pixel = self.pixels[y * self.width + x];
        }

        copy
    }

    pub fn stamp(&mut self, area: &Rect, pixels: &[u32], mode: BlendMode) {
        let (left, top, stride) = (area.x as i32, area.y as i32, area.w as usize);
        let opacity = (self.alpha * 255.0 + 0.5) as u32;
        let at = |x: usize, y: usize| pixels[(y as i32 - top) as usize * stride + (x as i32 - left) as usize];
        self.each_pixel(area, |x, y, under| merge(under, at(x, y), opacity, mode));
    }

    pub fn stamp_moved(&mut self, area: &Rect, layer: &Layer, back: &Transform, mode: BlendMode) {
        let opacity = (self.alpha * 255.0 + 0.5) as u32;
        self.each_pixel(area, |x, y, under| {
            let mut point = tiny_skia::Point::from_xy(x as f32 + 0.5, y as f32 + 0.5);
            back.map_point(&mut point);

            merge(under, layer.sample(point.x - 0.5, point.y - 0.5), opacity, mode)
        });
    }

    fn bounds(&self, rect: &Rect) -> Option<Bounds> {
        let visible = rect.intersect(&self.clip);
        if visible.is_empty() {
            return None;
        }

        let limit = |value: f32, max: usize| (value.max(0.0) as usize).min(max);
        let bounds = Bounds {
            x0: limit(visible.x.floor(), self.width),
            y0: limit(visible.y.floor(), self.height),
            x1: limit(visible.right().ceil(), self.width),
            y1: limit(visible.bottom().ceil(), self.height),
        };

        Some(bounds).filter(|bounds| bounds.x0 < bounds.x1 && bounds.y0 < bounds.y1)
    }

    fn opacity(&self, color: Color) -> Color {
        [color[0], color[1], color[2], (color[3] as f32 * self.alpha) as u8]
    }

    fn each_pixel(&mut self, rect: &Rect, mut paint: impl FnMut(usize, usize, u32) -> u32) {
        let Some(bounds) = self.bounds(rect) else {
            return;
        };

        let cuts = self.cuts(&bounds);
        for y in bounds.y0..bounds.y1 {
            let row = &mut self.pixels[y * self.width..][..self.width];
            let cells = row.iter_mut().enumerate().take(bounds.x1).skip(bounds.x0);
            if cuts.is_empty() {
                cells.for_each(|(x, pixel)| *pixel = paint(x, y, *pixel));
                continue;
            }

            for (x, pixel) in cells {
                let coverage = cuts.iter().map(|(rect, radii)| rounded_coverage(rect, radii, x, y)).min().unwrap_or(255);
                *pixel = mixed(*pixel, paint(x, y, *pixel), coverage);
            }
        }
    }

    pub fn fill(&mut self, rect: &Rect, color: Color) {
        let color = self.opacity(color);
        if color[3] == 0 {
            return;
        }

        let rect = rect.snapped();
        if color[3] < 255 {
            self.each_pixel(&rect, |_, _, under| blend(under, color, 255));
            return;
        }

        let Some(bounds) = self.bounds(&rect) else {
            return;
        };

        if !self.cuts(&bounds).is_empty() {
            self.each_pixel(&rect, |_, _, under| blend(under, color, 255));
            return;
        }

        let solid = blend(0, color, 255);
        for y in bounds.y0..bounds.y1 {
            self.pixels[y * self.width + bounds.x0..y * self.width + bounds.x1].fill(solid);
        }
    }

    pub fn fill_rounded(&mut self, rect: &Rect, radii: Radii, color: Color) {
        if radii.iter().all(|radius| *radius < 0.5) {
            self.fill(rect, color);
            return;
        }

        let color = self.opacity(color);
        let shape = rect.snapped();
        self.each_pixel(&shape, |x, y, under| blend(under, color, rounded_coverage(&shape, &radii, x, y)));
    }

    pub fn ring(&mut self, outer: &Rect, outer_radii: Radii, inner: &Rect, inner_radii: Radii, colors: [Color; 4]) {
        let colors = colors.map(|color| self.opacity(color));
        let outer = outer.snapped();
        let inner = inner.snapped();
        let core = inner.inset(
            inner_radii[0].max(inner_radii[1]),
            inner_radii[1].max(inner_radii[2]),
            inner_radii[2].max(inner_radii[3]),
            inner_radii[3].max(inner_radii[0]),
        );
        let paint = |canvas: &mut Canvas, part: Rect| {
            canvas.each_pixel(&part, |x, y, under| {
                let covered = rounded_coverage(&outer, &outer_radii, x, y);
                let hole = rounded_coverage(&inner, &inner_radii, x, y);

                blend(under, colors[nearest_side(&outer, &inner, x, y)], covered.saturating_sub(hole))
            });
        };
        if core.is_empty() {
            paint(self, outer);
            return;
        }

        paint(self, Rect::new(outer.x, outer.y, outer.w, core.y - outer.y));
        paint(self, Rect::new(outer.x, core.bottom(), outer.w, outer.bottom() - core.bottom()));
        paint(self, Rect::new(outer.x, core.y, core.x - outer.x, core.h));
        paint(self, Rect::new(core.right(), core.y, outer.right() - core.right(), core.h));
    }

    pub fn fill_gradient(&mut self, rect: &Rect, gradient: &Gradient) {
        let shape = rect.snapped();
        let alpha = (self.alpha * 255.0) as u32;
        self.each_pixel(&shape, |x, y, under| {
            let color = gradient.color_at(x as f32 + 0.5 - shape.x, y as f32 + 0.5 - shape.y);

            blend(under, color, alpha)
        });
    }

    pub fn shadow(&mut self, rect: &Rect, radii: Radii, blur: f32, color: Color, hole: &Rect) {
        let color = self.opacity(color);
        let spread = blur.max(0.5);
        let shape = *rect;
        let hole = hole.snapped();
        self.each_pixel(&rect.grow(blur), |x, y, under| {
            if rounded_coverage(&hole, &radii, x, y) == 255 {
                return under;
            }

            let distance = rounded_distance(&shape, &radii, x as f32 + 0.5, y as f32 + 0.5);
            let ratio = (0.5 - distance / (2.0 * spread)).clamp(0.0, 1.0);
            let smooth = ratio * ratio * (3.0 - 2.0 * ratio);

            blend(under, color, (smooth * 255.0) as u32)
        });
    }

    pub fn mask(&mut self, mask: &Mask, x: i32, y: i32, color: Color) {
        let color = self.opacity(color);
        let left = x + mask.left;
        let top = y + mask.top;
        let area = Rect::new(left as f32, top as f32, mask.width as f32, mask.height as f32);
        self.each_pixel(&area, |px, py, under| {
            let column = (px as i32 - left) as usize;
            let row = (py as i32 - top) as usize;

            blend(under, color, mask.data[row * mask.width as usize + column] as u32)
        });
    }

    pub fn image(&mut self, image: PixmapRef, x: f32, y: f32, radii: Radii) {
        let left = x.round() as i32;
        let top = y.round() as i32;
        let area = Rect::new(left as f32, top as f32, image.width() as f32, image.height() as f32);
        let opacity = (self.alpha * 255.0) as u32;
        let stride = image.width() as usize;
        let rounded = radii.iter().any(|radius| *radius >= 0.5);
        let data = image.data();
        self.each_pixel(&area, |px, py, under| {
            let column = (px as i32 - left) as usize;
            let row = (py as i32 - top) as usize;
            let coverage = match rounded {
                true => rounded_coverage(&area, &radii, px, py) * opacity / 255,
                false => opacity,
            };

            blend_premultiplied(under, &data[(row * stride + column) * 4..][..4], coverage)
        });
    }

    pub fn tint(&mut self, image: PixmapRef, x: f32, y: f32, color: Color) {
        let color = self.opacity(color);
        let left = x.round() as i32;
        let top = y.round() as i32;
        let area = Rect::new(left as f32, top as f32, image.width() as f32, image.height() as f32);
        let stride = image.width() as usize;
        let data = image.data();
        self.each_pixel(&area, |px, py, under| {
            let column = (px as i32 - left) as usize;
            let row = (py as i32 - top) as usize;

            blend(under, color, data[(row * stride + column) * 4 + 3] as u32)
        });
    }

    pub fn glyph(&mut self, face: FaceId, size: f32, glyph: u16, x: f32, baseline: f32, color: Color) {
        let (image, column) = crate::fonts::with(|fonts| fonts.glyph(face, size, glyph, x));
        match image {
            GlyphImage::Empty => {}
            GlyphImage::Mask(mask) => self.mask(&mask, column, baseline.round() as i32, color),
            GlyphImage::Color(color_image) => {
                self.image(color_image.pixels.as_ref(), x + color_image.left, baseline + color_image.top, [0.0; 4]);
            }
        }
    }

}

fn nearest_side(outer: &Rect, inner: &Rect, x: usize, y: usize) -> usize {
    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
    let depth = |distance: f32, width: f32| match width > 0.0 {
        true => distance / width,
        false => f32::MAX,
    };
    let depths = [
        depth(y - outer.y, inner.y - outer.y),
        depth(outer.right() - x, outer.right() - inner.right()),
        depth(outer.bottom() - y, outer.bottom() - inner.bottom()),
        depth(x - outer.x, inner.x - outer.x),
    ];

    (0..4).min_by(|a, b| depths[*a].total_cmp(&depths[*b])).unwrap_or(0)
}

fn rounded_distance(rect: &Rect, radii: &Radii, x: f32, y: f32) -> f32 {
    let center_x = rect.x + rect.w / 2.0;
    let center_y = rect.y + rect.h / 2.0;
    let radius = match (x < center_x, y < center_y) {
        (true, true) => radii[0],
        (false, true) => radii[1],
        (false, false) => radii[2],
        (true, false) => radii[3],
    };
    let dx = (x - center_x).abs() - rect.w / 2.0 + radius;
    let dy = (y - center_y).abs() - rect.h / 2.0 + radius;
    let outside = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt();

    outside + dx.max(dy).min(0.0) - radius
}

#[inline]
fn rounded_coverage(rect: &Rect, radii: &Radii, x: usize, y: usize) -> u32 {
    let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
    let round = radii[0].max(radii[1]).max(radii[2].max(radii[3])).max(0.5);
    let across = (x - rect.x).min(rect.right() - x);
    let down = (y - rect.y).min(rect.bottom() - y);
    if across >= 0.5 && down >= 0.5 && across.max(down) >= round {
        return 255;
    }

    let distance = rounded_distance(rect, radii, x, y);

    ((0.5 - distance).clamp(0.0, 1.0) * 255.0) as u32
}

pub fn resample(source: PixmapRef, width: u32, height: u32) -> Option<Pixmap> {
    let mut output = Pixmap::new(width, height)?;
    let columns = weights(source.width(), width);
    let rows = weights(source.height(), height);
    let stride = source.width() as usize * 4;
    let mut line = vec![0f32; width as usize * 4];

    for (y, (row_start, row_weights)) in rows.iter().enumerate() {
        line.fill(0.0);
        for (offset, row_weight) in row_weights.iter().enumerate() {
            let source_row = &source.data()[(row_start + offset) * stride..][..stride];
            add_row(&mut line, source_row, &columns, *row_weight);
        }

        let target = &mut output.data_mut()[y * width as usize * 4..][..width as usize * 4];
        for (byte, value) in target.iter_mut().zip(&line) {
            *byte = (value + 0.5) as u8;
        }
    }

    Some(output)
}

fn add_row(line: &mut [f32], source: &[u8], columns: &[(usize, Vec<f32>)], row_weight: f32) {
    for (pixel, (start, column_weights)) in line.as_chunks_mut::<4>().0.iter_mut().zip(columns) {
        for (sample, weight) in source[start * 4..].as_chunks::<4>().0.iter().zip(column_weights) {
            let factor = weight * row_weight;
            pixel.iter_mut().zip(sample).for_each(|(sum, value)| *sum += *value as f32 * factor);
        }
    }
}

fn weights(from: u32, to: u32) -> Vec<(usize, Vec<f32>)> {
    let ratio = from as f32 / to as f32;
    let support = ratio.max(1.0);
    (0..to)
        .map(|index| {
            let center = (index as f32 + 0.5) * ratio;
            let first = (center - support).floor().max(0.0) as usize;
            let last = ((center + support).ceil() as usize).min(from as usize);
            let mut row: Vec<f32> = (first..last)
                .map(|cell| (1.0 - (cell as f32 + 0.5 - center).abs() / support).max(0.0))
                .collect();
            let total: f32 = row.iter().sum();
            row.iter_mut().for_each(|weight| *weight /= total.max(1e-6));

            (first, row)
        })
        .collect()
}

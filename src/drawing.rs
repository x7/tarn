use std::collections::HashMap;
use std::rc::Rc;

use rquickjs::{Object, TypedArray};
use tiny_skia::{
    BlendMode, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path, PathBuilder,
    Pattern, Pixmap, PixmapPaint, Point, RadialGradient, Shader, SpreadMode, Stroke, StrokeDash, SweepGradient, Transform,
};

use crate::canvas::{Color, resample};
use crate::dom::NodeId;
use crate::effects;
use crate::fonts::{self, FaceId, GlyphImage};
use crate::layout::is_emoji;
use crate::natives::{Bytes, define};
use crate::page::Page;
use crate::script::on_page;
use crate::webgl::Glass;

const MOST_SIDE: u32 = 16_384;
const MOST_PIXELS: usize = 48_000_000;
const PICTURE_CACHE: usize = 24 * 1024 * 1024;

const OPS: [&str; 32] = [
    "beginPath", "closePath", "moveTo", "lineTo", "quadraticCurveTo", "bezierCurveTo", "arc", "ellipse", "arcTo", "rect",
    "roundRect", "save", "restore", "reset", "scale", "rotate", "translate", "transform", "setTransform", "fillRect",
    "strokeRect", "clearRect", "fill", "stroke", "clip", "lineWidth", "miterLimit", "globalAlpha", "lineDashOffset",
    "shadowBlur", "shadowOffset", "setLineDash",
];

#[derive(Clone)]
enum Ink {
    Plain(Color),
    Blend(Rc<Ramp>),
    Tile { picture: Rc<Pixmap>, transform: Transform },
}

struct Ramp {
    kind: u32,
    at: Vec<f32>,
    stops: Vec<(f32, Color)>,
}

#[derive(Clone)]
pub struct Font {
    pub size: f32,
    pub faces: Rc<[FaceId]>,
}

#[derive(Clone)]
struct State {
    transform: Transform,
    fill: Ink,
    stroke: Ink,
    pen: Stroke,
    dash: Vec<f32>,
    dash_offset: f32,
    alpha: f32,
    blend: BlendMode,
    is_smooth: bool,
    shadow: Color,
    shadow_blur: f32,
    shadow_offset: (f32, f32),
    clip: Option<Rc<Mask>>,
    font: Option<Font>,
}

impl Default for State {
    fn default() -> State {
        State {
            transform: Transform::identity(),
            fill: Ink::Plain([0, 0, 0, 255]),
            stroke: Ink::Plain([0, 0, 0, 255]),
            pen: Stroke { width: 1.0, miter_limit: 10.0, ..Stroke::default() },
            dash: Vec::new(),
            dash_offset: 0.0,
            alpha: 1.0,
            blend: BlendMode::SourceOver,
            is_smooth: true,
            shadow: [0; 4],
            shadow_blur: 0.0,
            shadow_offset: (0.0, 0.0),
            clip: None,
            font: None,
        }
    }
}

pub struct Surface {
    pub image: Rc<Pixmap>,
    pub is_tainted: bool,
    state: State,
    saved: Vec<State>,
    path: PathBuilder,
}

#[derive(Default)]
pub struct Surfaces {
    pub list: HashMap<NodeId, Surface>,
    pictures: HashMap<String, Rc<Pixmap>>,
    colors: HashMap<String, Option<Color>>,
}

fn shade(color: Color, alpha: f32) -> tiny_skia::Color {
    let mut shade = tiny_skia::Color::from_rgba8(color[0], color[1], color[2], color[3]);
    shade.apply_opacity(alpha);

    shade
}

fn oval_curve(path: &mut PathBuilder, place: &Transform, start: f32, sweep: f32) {
    let steps = (sweep.abs() / std::f32::consts::FRAC_PI_2).ceil().max(1.0);
    let step = sweep / steps;
    let bend = 4.0 / 3.0 * (step / 4.0).tan();
    for index in 0..steps as usize {
        let from = start + step * index as f32;
        let (sin, cos) = from.sin_cos();
        let (end_sin, end_cos) = (from + step).sin_cos();
        let mut points = [
            Point::from_xy(cos - bend * sin, sin + bend * cos),
            Point::from_xy(end_cos + bend * end_sin, end_sin - bend * end_cos),
            Point::from_xy(end_cos, end_sin),
        ];
        place.map_points(&mut points);
        path.cubic_to(points[0].x, points[0].y, points[1].x, points[1].y, points[2].x, points[2].y);
    }
}

impl Surface {
    fn new(width: u32, height: u32) -> Option<Surface> {
        Some(Surface {
            image: Rc::new(Pixmap::new(width, height)?),
            is_tainted: false,
            state: State::default(),
            saved: Vec::new(),
            path: PathBuilder::new(),
        })
    }

    fn point(&self, x: f32, y: f32) -> Point {
        let mut point = Point::from_xy(x, y);
        self.state.transform.map_point(&mut point);

        point
    }

    fn reach(&mut self, x: f32, y: f32) {
        let point = self.point(x, y);
        match self.path.is_empty() {
            true => self.path.move_to(point.x, point.y),
            false => self.path.line_to(point.x, point.y),
        }
    }

    fn ellipse(&mut self, at: &[f32], turn: f32, start: f32, end: f32, is_backwards: bool) {
        let [x, y, rx, ry] = *at else {
            return;
        };

        let full = std::f32::consts::TAU;
        let sweep = match is_backwards {
            false if end - start >= full => full,
            true if start - end >= full => -full,
            false => (end - start).rem_euclid(full),
            true => -(start - end).rem_euclid(full),
        };
        let place = Transform::from_translate(x, y).pre_rotate(turn.to_degrees()).pre_scale(rx.max(0.0), ry.max(0.0));
        let mut first = Point::from_xy(start.cos(), start.sin());
        place.map_point(&mut first);
        self.reach(first.x, first.y);
        if sweep != 0.0 {
            oval_curve(&mut self.path, &self.state.transform.pre_concat(place), start, sweep);
        }
    }

    fn arc_to(&mut self, at: &[f32]) {
        let [x1, y1, x2, y2, radius] = *at else {
            return;
        };

        let back = self.state.transform.invert().unwrap_or_default();
        let Some(mut from) = self.path.last_point() else {
            self.reach(x1, y1);
            return;
        };

        back.map_point(&mut from);
        let (ax, ay) = (from.x - x1, from.y - y1);
        let (bx, by) = (x2 - x1, y2 - y1);
        let (a, b) = (ax.hypot(ay), bx.hypot(by));
        let cross = ax * by - ay * bx;
        if a < 1e-4 || b < 1e-4 || cross.abs() < 1e-4 || radius <= 0.0 {
            self.reach(x1, y1);
            return;
        }

        let half = ((ax * bx + ay * by) / (a * b)).clamp(-1.0, 1.0).acos() / 2.0;
        let along = radius / half.tan();
        let (sx, sy) = (x1 + ax / a * along, y1 + ay / a * along);
        let (ex, ey) = (x1 + bx / b * along, y1 + by / b * along);
        let reach = radius / half.sin();
        let (mx, my) = (ax / a + bx / b, ay / a + by / b);
        let middle = mx.hypot(my).max(1e-6);
        let (cx, cy) = (x1 + mx / middle * reach, y1 + my / middle * reach);
        let start = (sy - cy).atan2(sx - cx);
        let end = (ey - cy).atan2(ex - cx);
        self.ellipse(&[cx, cy, radius, radius], 0.0, start, end, cross > 0.0);
    }

    fn rectangle(&self, x: f32, y: f32, w: f32, h: f32) -> Option<Path> {
        let mut path = PathBuilder::new();
        path.move_to(x, y);
        path.line_to(x + w, y);
        path.line_to(x + w, y + h);
        path.line_to(x, y + h);
        path.close();

        path.finish()
    }

    fn add(&mut self, path: Option<Path>) {
        if let Some(path) = path.and_then(|path| path.transform(self.state.transform)) {
            self.path.push_path(&path);
        }
    }

    fn act(&mut self, name: &str, at: &[f32]) {
        let n = |index: usize| at.get(index).copied().unwrap_or(0.0);
        match name {
            "beginPath" => self.path = PathBuilder::new(),
            "closePath" => self.path.close(),
            "moveTo" => {
                let point = self.point(n(0), n(1));
                self.path.move_to(point.x, point.y);
            }
            "lineTo" => self.reach(n(0), n(1)),
            "quadraticCurveTo" => {
                self.reach_first(n(0), n(1));
                let (control, end) = (self.point(n(0), n(1)), self.point(n(2), n(3)));
                self.path.quad_to(control.x, control.y, end.x, end.y);
            }
            "bezierCurveTo" => {
                self.reach_first(n(0), n(1));
                let (first, second, end) = (self.point(n(0), n(1)), self.point(n(2), n(3)), self.point(n(4), n(5)));
                self.path.cubic_to(first.x, first.y, second.x, second.y, end.x, end.y);
            }
            "arc" => self.ellipse(&[n(0), n(1), n(2), n(2)], 0.0, n(3), n(4), n(5) != 0.0),
            "ellipse" => self.ellipse(&[n(0), n(1), n(2), n(3)], n(4), n(5), n(6), n(7) != 0.0),
            "arcTo" => self.arc_to(at),
            "rect" => self.add(self.rectangle(n(0), n(1), n(2), n(3))),
            "roundRect" => {
                let (x, y) = (n(0).min(n(0) + n(2)), n(1).min(n(1) + n(3)));
                let rect = crate::canvas::Rect::new(x, y, n(2).abs(), n(3).abs());
                self.add(effects::rounded_path(&rect, [n(4), n(5), n(6), n(7)]));
            }
            "save" => self.saved.push(self.state.clone()),
            "restore" => self.state = self.saved.pop().unwrap_or_else(|| self.state.clone()),
            "reset" => {
                Rc::make_mut(&mut self.image).fill(tiny_skia::Color::TRANSPARENT);
                self.state = State::default();
                self.saved.clear();
                self.path = PathBuilder::new();
            }
            "scale" => self.state.transform = self.state.transform.pre_scale(n(0), n(1)),
            "rotate" => self.state.transform = self.state.transform.pre_rotate(n(0).to_degrees()),
            "translate" => self.state.transform = self.state.transform.pre_translate(n(0), n(1)),
            "transform" => {
                self.state.transform = self.state.transform.pre_concat(Transform::from_row(n(0), n(1), n(2), n(3), n(4), n(5)));
            }
            "setTransform" => self.state.transform = Transform::from_row(n(0), n(1), n(2), n(3), n(4), n(5)),
            "fillRect" => self.paint_shape(self.rectangle(n(0), n(1), n(2), n(3)), false),
            "strokeRect" => self.paint_shape(self.rectangle(n(0), n(1), n(2), n(3)), true),
            "clearRect" => self.clear(n(0), n(1), n(2), n(3)),
            "fill" => self.paint_path(false, rule_of(n(0))),
            "stroke" => self.paint_path(true, FillRule::Winding),
            "clip" => self.clip(rule_of(n(0))),
            "lineWidth" => self.state.pen.width = n(0),
            "miterLimit" => self.state.pen.miter_limit = n(0),
            "globalAlpha" => self.state.alpha = n(0).clamp(0.0, 1.0),
            "lineDashOffset" => self.state.dash_offset = n(0),
            "shadowBlur" => self.state.shadow_blur = n(0),
            "shadowOffset" => self.state.shadow_offset = (n(0), n(1)),
            "setLineDash" => self.state.dash = at.to_vec(),
            _ => {}
        }
    }

    fn reach_first(&mut self, x: f32, y: f32) {
        if self.path.is_empty() {
            self.reach(x, y);
        }
    }

    fn clear(&mut self, x: f32, y: f32, w: f32, h: f32) {
        let Some(path) = self.rectangle(x, y, w, h) else {
            return;
        };

        let is_whole = self.state.clip.is_none() && self.covers_all(&path);
        let image = Rc::make_mut(&mut self.image);
        if is_whole {
            image.fill(tiny_skia::Color::TRANSPARENT);
            return;
        }

        let paint = Paint { blend_mode: BlendMode::Clear, ..Paint::default() };
        image.fill_path(&path, &paint, FillRule::Winding, self.state.transform, self.state.clip.as_deref());
    }

    fn covers_all(&self, path: &Path) -> bool {
        let transform = self.state.transform;
        if transform.kx != 0.0 || transform.ky != 0.0 {
            return false;
        }

        let bounds = path.bounds().transform(transform);

        bounds.is_some_and(|bounds| {
            let (w, h) = (self.image.width() as f32, self.image.height() as f32);

            bounds.left() <= 0.0 && bounds.top() <= 0.0 && bounds.right() >= w && bounds.bottom() >= h
        })
    }

    fn clip(&mut self, rule: FillRule) {
        let (width, height) = (self.image.width(), self.image.height());
        let path = std::mem::take(&mut self.path).finish();
        let fresh = || Mask::new(width, height).expect("a mask as large as the canvas");
        let mut mask = match (&self.state.clip, &path) {
            (Some(mask), Some(_)) => (**mask).clone(),
            _ => fresh(),
        };
        if let Some(path) = &path {
            match self.state.clip.is_some() {
                true => mask.intersect_path(path, rule, true, Transform::identity()),
                false => mask.fill_path(path, rule, true, Transform::identity()),
            }

            self.path.push_path(path);
        }

        self.state.clip = Some(Rc::new(mask));
    }

    fn paint_shape(&mut self, path: Option<Path>, is_stroke: bool) {
        if let Some(path) = path {
            self.draw(&path, self.state.transform, is_stroke, FillRule::Winding);
        }
    }

    fn paint_path(&mut self, is_stroke: bool, rule: FillRule) {
        let Some(path) = std::mem::take(&mut self.path).finish() else {
            return;
        };

        self.path.push_path(&path);
        if !is_stroke {
            self.draw(&path, Transform::identity(), false, rule);
            return;
        }

        let back = self.state.transform.invert();
        if let Some(path) = back.and_then(|back| path.transform(back)) {
            self.draw(&path, self.state.transform, true, rule);
        }
    }

    fn draw(&mut self, path: &Path, transform: Transform, is_stroke: bool, rule: FillRule) {
        let ink = match is_stroke {
            true => self.state.stroke.clone(),
            false => self.state.fill.clone(),
        };
        let mut pen = self.state.pen.clone();
        pen.dash = StrokeDash::new(self.state.dash.clone(), self.state.dash_offset);
        let user = self.state.transform;
        let state_alpha = self.state.alpha;
        self.compose(|image, paint, mask| {
            let place = transform.invert().map_or(user, |back| back.pre_concat(user));
            let Some(shader) = shader_of(&ink, state_alpha, place) else {
                return;
            };

            let paint = Paint { shader, ..paint };
            match is_stroke {
                true => image.stroke_path(path, &paint, &pen, transform, mask),
                false => image.fill_path(path, &paint, rule, transform, mask),
            }
        });
    }

    fn compose(&mut self, run: impl Fn(&mut Pixmap, Paint<'static>, Option<&Mask>)) {
        let blend = self.state.blend;
        let clip = self.state.clip.clone();
        let image = Rc::make_mut(&mut self.image);
        let has_shadow = self.state.shadow[3] > 0 && (self.state.shadow_blur > 0.0 || self.state.shadow_offset != (0.0, 0.0));
        let is_wide = matches!(
            blend,
            BlendMode::Source | BlendMode::SourceIn | BlendMode::SourceOut | BlendMode::DestinationIn | BlendMode::DestinationAtop
        );
        if !has_shadow && !is_wide {
            run(image, Paint { blend_mode: blend, ..Paint::default() }, clip.as_deref());
            return;
        }

        let Some(mut layer) = Pixmap::new(image.width(), image.height()) else {
            return;
        };

        run(&mut layer, Paint::default(), None);
        let paint = PixmapPaint { blend_mode: blend, ..PixmapPaint::default() };
        if has_shadow {
            let mut shadow = layer.clone();
            cast(&mut shadow, self.state.shadow, self.state.shadow_blur / 2.0);
            let (dx, dy) = (self.state.shadow_offset.0 as i32, self.state.shadow_offset.1 as i32);
            image.draw_pixmap(dx, dy, shadow.as_ref(), &paint, Transform::identity(), clip.as_deref());
        }

        image.draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::identity(), clip.as_deref());
    }

    fn picture(&mut self, source: &Pixmap, at: &[f32]) {
        let [mut sx, mut sy, mut sw, mut sh, dx, dy, dw, dh] = *at else {
            return;
        };

        if sw < 0.0 {
            (sx, sw) = (sx + sw, -sw);
        }

        if sh < 0.0 {
            (sy, sh) = (sy + sh, -sh);
        }

        if sw <= 0.0 || sh <= 0.0 || dw == 0.0 || dh == 0.0 {
            return;
        }

        let transform = self.state.transform;
        let scale = (dw / sw * transform.sx.hypot(transform.ky)).abs().min((dh / sh * transform.sy.hypot(transform.kx)).abs());
        let smaller = (scale < 0.5 && scale > 0.0 && self.state.is_smooth).then(|| shrink(source, (sx, sy, sw, sh), scale)).flatten();
        let (picture, sx, sy, sw, sh) = match &smaller {
            Some(small) => (small, 0.0, 0.0, small.width() as f32, small.height() as f32),
            None => (source, sx, sy, sw, sh),
        };
        let quality = match self.state.is_smooth && (scale - 1.0).abs() > 1e-3 || transform.kx != 0.0 {
            true => FilterQuality::Bilinear,
            false => FilterQuality::Nearest,
        };
        let place = Transform::from_translate(dx, dy).pre_scale(dw / sw, dh / sh).pre_translate(-sx, -sy);
        let Some(path) = self.rectangle(dx, dy, dw, dh) else {
            return;
        };

        let alpha = self.state.alpha;
        self.compose(|image, paint, mask| {
            let shader = Pattern::new(picture.as_ref(), SpreadMode::Pad, quality, alpha, place);
            let paint = Paint { shader, blend_mode: paint.blend_mode, ..Paint::default() };
            image.fill_path(&path, &paint, FillRule::Winding, transform, mask);
        });
    }
}

fn rule_of(value: f32) -> FillRule {
    match value != 0.0 {
        true => FillRule::EvenOdd,
        false => FillRule::Winding,
    }
}

fn shrink(source: &Pixmap, area: (f32, f32, f32, f32), scale: f32) -> Option<Pixmap> {
    let (x, y) = (area.0.max(0.0) as i32, area.1.max(0.0) as i32);
    let width = (area.2 as u32).min(source.width().saturating_sub(x as u32));
    let height = (area.3 as u32).min(source.height().saturating_sub(y as u32));
    let part = source.clone_rect(tiny_skia::IntRect::from_xywh(x, y, width, height)?)?;
    let side = |length: u32| ((length as f32 * scale).ceil() as u32).max(1);

    resample(part.as_ref(), side(width), side(height))
}

fn cast(layer: &mut Pixmap, color: Color, sigma: f32) {
    for pixel in layer.data_mut().as_chunks_mut::<4>().0 {
        let alpha = pixel[3] as u32 * color[3] as u32 / 255;
        let part = |value: u8| (value as u32 * alpha / 255) as u8;
        *pixel = [part(color[0]), part(color[1]), part(color[2]), alpha as u8];
    }

    let width = layer.width() as usize;
    let mut words: Vec<u32> = layer.data().as_chunks::<4>().0.iter().map(|pixel| u32::from_le_bytes(*pixel)).collect();
    effects::blur(&mut words, width, sigma);
    for (pixel, word) in layer.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *pixel = word.to_le_bytes();
    }
}

fn shader_of(ink: &Ink, alpha: f32, place: Transform) -> Option<Shader<'_>> {
    let ramp = match ink {
        Ink::Plain(color) => return Some(Shader::SolidColor(shade(*color, alpha))),
        Ink::Blend(ramp) => ramp,
        Ink::Tile { picture, transform } => {
            let place = place.pre_concat(*transform);

            return Some(Pattern::new((**picture).as_ref(), SpreadMode::Repeat, FilterQuality::Bilinear, alpha, place));
        }
    };
    let stops: Vec<_> = ramp.stops.iter().map(|(at, color)| GradientStop::new(*at, shade(*color, alpha))).collect();
    let at = |index: usize| ramp.at.get(index).copied().unwrap_or(0.0);
    match ramp.kind {
        0 => LinearGradient::new(Point::from_xy(at(0), at(1)), Point::from_xy(at(2), at(3)), stops, SpreadMode::Pad, place),
        1 => {
            let (start, end) = (Point::from_xy(at(0), at(1)), Point::from_xy(at(3), at(4)));

            RadialGradient::new(start, at(2).max(0.0), end, at(5).max(0.0), stops, SpreadMode::Pad, place)
        }
        _ => {
            let place = place.pre_concat(Transform::from_rotate_at(at(0).to_degrees(), at(1), at(2)));

            SweepGradient::new(Point::from_xy(at(1), at(2)), 0.0, 360.0, stops, SpreadMode::Pad, place)
        }
    }
}

pub struct Piece {
    pub face: FaceId,
    pub glyph: u16,
    pub x: f32,
}

pub fn spread_text(text: &str, font: &Font, spacing: f32) -> (Vec<Piece>, f32) {
    let mut pieces = Vec::new();
    let mut pen = 0.0;
    let faces: Vec<(usize, FaceId)> = fonts::with(|fonts| {
        let next = |at: usize, ch: char| text[at + ch.len_utf8()..].chars().next();

        text.char_indices().map(|(at, ch)| (at, fonts.face_for_char(&font.faces, ch, is_emoji(ch, next(at, ch))))).collect()
    });
    let mut start = 0;
    for run in faces.chunk_by(|a, b| a.1 == b.1) {
        let end = faces.get(start + run.len()).map_or(text.len(), |(at, _)| *at);
        for glyph in fonts::with(|fonts| fonts.shape(run[0].1, font.size, &text[run[0].0..end], false, true)) {
            pieces.push(Piece { face: run[0].1, glyph: glyph.id, x: pen + glyph.dx as f32 / fonts::OFFSET_STEPS });
            pen += glyph.advance() + spacing;
        }

        start += run.len();
    }

    (pieces, pen)
}

impl Page {
    fn surface(&mut self, id: u32) -> Option<&mut Surface> {
        self.surfaces.list.get_mut(&NodeId::from_raw(id)?)
    }

    pub fn touch_surface(&mut self, id: u32) {
        let node = NodeId::from_raw(id);
        let is_shown = node.zip(self.layout.as_ref()).is_some_and(|(node, layout)| layout.box_for(node).is_some());
        self.needs_paint |= is_shown;
    }

    fn color_named(&mut self, text: &str) -> Option<Color> {
        if let Some(color) = self.surfaces.colors.get(text) {
            return *color;
        }

        let color = self.styles.color(text);
        if self.surfaces.colors.len() > 2000 {
            self.surfaces.colors.clear();
        }

        self.surfaces.colors.insert(text.to_string(), color);

        color
    }

    pub fn canvas_size(&self, node: NodeId) -> (f32, f32) {
        let side = |name: &str, fallback: u32| {
            let value = self.dom.element(node).and_then(|element| element.attr(name)).and_then(|text| text.trim().parse().ok());

            value.unwrap_or(fallback).min(MOST_SIDE) as f32
        };

        (side("width", 300), side("height", 150))
    }

    pub fn open_surface(&mut self, node: NodeId, least: f32) -> bool {
        let (width, height) = self.canvas_size(node);
        let (width, height) = (width.max(least), height.max(least));
        let others = self.surfaces.list.iter().filter(|(known, _)| **known != node);
        let used: usize = others.map(|(_, surface)| surface.image.pixels().len()).sum();
        let is_fine = used + (width * height) as usize <= MOST_PIXELS;
        let surface = Surface::new(width as u32, height as u32).filter(|_| is_fine);
        let is_open = surface.is_some();
        self.surfaces.list.remove(&node);
        if let Some(surface) = surface {
            self.surfaces.list.insert(node, surface);
        }

        self.touch_surface(node.raw());

        is_open
    }

    pub fn picture_for(&mut self, source: u32) -> Option<(Rc<Pixmap>, bool)> {
        let node = NodeId::from_raw(source)?;
        self.look_through(node, false);
        if let Some(blank) = self.glasses.get(&node).and_then(Glass::blank) {
            return Some((blank, false));
        }

        if let Some(surface) = self.surfaces.list.get(&node) {
            return Some((surface.image.clone(), surface.is_tainted));
        }

        if self.dom.element(node).is_some_and(|element| element.tag() == "canvas") {
            let (width, height) = self.canvas_size(node);

            return Pixmap::new(width as u32, height as u32).map(|blank| (Rc::new(blank), false));
        }

        if let Some(picture) = self.film_frame(node) {
            return Some(picture);
        }

        let url = crate::layout::image_source(self.dom.element(node)?)?;
        let is_foreign = !self.images.is_open(&url);
        if let Some(picture) = self.surfaces.pictures.get(&*url) {
            return Some((picture.clone(), is_foreign));
        }

        let picture = Rc::new(self.images.decode_now(&url)?);
        let held: usize = self.surfaces.pictures.values().map(|picture| picture.data().len()).sum();
        if held + picture.data().len() > PICTURE_CACHE {
            self.surfaces.pictures.clear();
        }

        self.surfaces.pictures.insert(url.to_string(), picture.clone());

        Some((picture, is_foreign))
    }

    pub fn show_surfaces(&mut self) {
        for (node, surface) in &self.surfaces.list {
            self.images.show(&format!("canvas:{}", node.raw()), surface.image.clone());
        }
    }

    pub fn drop_surfaces(&mut self) {
        let dom = &self.dom;
        self.surfaces.list.retain(|node, _| dom.contains(*node));
    }

    fn draw_text(&mut self, id: u32, text: &str, at: &[f32], is_stroke: bool) -> Option<()> {
        let [x, y, squeeze, spacing] = *at else {
            return None;
        };

        let surface = self.surface(id)?;
        let font = surface.state.font.clone()?;
        let (pieces, _) = spread_text(text, &font, spacing);
        let mut path = PathBuilder::new();
        let mut pictures = Vec::new();
        fonts::with(|fonts| {
            for piece in &pieces {
                if fonts.outline(piece.face, font.size, piece.glyph, piece.x, &mut path) {
                    continue;
                }

                if let (GlyphImage::Color(image), _) = fonts.glyph(piece.face, font.size, piece.glyph, 0.0) {
                    pictures.push((image, piece.x));
                }
            }
        });
        let place = Transform::from_translate(x, y).pre_scale(squeeze, 1.0);
        surface.paint_shape(path.finish().and_then(|path| path.transform(place)), is_stroke);
        for (image, left) in pictures {
            let (w, h) = (image.pixels.width() as f32, image.pixels.height() as f32);
            surface.picture(&image.pixels, &[0.0, 0.0, w, h, x + (left + image.left) * squeeze, y + image.top, w * squeeze, h]);
        }

        self.touch_surface(id);

        Some(())
    }
}

fn floats(numbers: Vec<f64>) -> Vec<f32> {
    numbers.into_iter().map(|number| number as f32).collect()
}

fn act(id: u32, op: u32, numbers: Vec<f64>) {
    let Some(name) = OPS.get(op as usize) else {
        return;
    };

    on_page(|page| {
        if let Some(surface) = page.surface(id) {
            surface.act(name, &floats(numbers));
        }

        if matches!(*name, "fill" | "stroke" | "fillRect" | "strokeRect" | "clearRect" | "reset") {
            page.touch_surface(id);
        }
    });
}

fn hex(color: Color) -> String {
    match color[3] {
        255 => format!("#{:02x}{:02x}{:02x}", color[0], color[1], color[2]),
        alpha => format!("rgba({}, {}, {}, {})", color[0], color[1], color[2], (alpha as f32 / 2.55).round() / 100.0),
    }
}

fn set_color(id: u32, target: u32, text: String) -> String {
    on_page(|page| {
        let Some(color) = page.color_named(&text) else {
            return String::new();
        };

        if let Some(surface) = page.surface(id) {
            match target {
                0 => surface.state.fill = Ink::Plain(color),
                1 => surface.state.stroke = Ink::Plain(color),
                _ => surface.state.shadow = color,
            }
        }

        hex(color)
    })
}

fn set_ink(surface: &mut Surface, is_stroke: bool, ink: Ink) {
    match is_stroke {
        true => surface.state.stroke = ink,
        false => surface.state.fill = ink,
    }
}

fn set_ramp(id: u32, is_stroke: bool, kind: u32, at: Vec<f64>, places: Vec<f64>, colors: Vec<String>) {
    on_page(|page| {
        let mut stops: Vec<(f32, Color)> = Vec::new();
        for (place, color) in places.iter().zip(&colors) {
            stops.push((*place as f32, page.color_named(color).unwrap_or_default()));
        }

        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        if let Some(surface) = page.surface(id) {
            set_ink(surface, is_stroke, Ink::Blend(Rc::new(Ramp { kind, at: floats(at), stops })));
        }
    });
}

fn spread(picture: &Rc<Pixmap>, right: u32, below: u32) -> Rc<Pixmap> {
    let Some(mut wide) = Pixmap::new(picture.width() + right, picture.height() + below) else {
        return picture.clone();
    };

    wide.draw_pixmap(0, 0, (**picture).as_ref(), &PixmapPaint::default(), Transform::identity(), None);

    Rc::new(wide)
}

fn set_tile(id: u32, is_stroke: bool, source: u32, repeat: String, matrix: Vec<f64>) {
    on_page(|page| {
        let Some((picture, is_tainted)) = page.picture_for(source) else {
            return;
        };

        let [a, b, c, d, e, f] = floats(matrix)[..] else {
            return;
        };

        let transform = Transform::from_row(a, b, c, d, e, f);
        if let Some(surface) = page.surface(id) {
            surface.is_tainted |= is_tainted;
            let room = (surface.image.width(), surface.image.height());
            let picture = match repeat.as_str() {
                "repeat-x" => spread(&picture, 0, room.1),
                "repeat-y" => spread(&picture, room.0, 0),
                "no-repeat" => spread(&picture, room.0, room.1),
                _ => picture,
            };
            set_ink(surface, is_stroke, Ink::Tile { picture, transform });
        }
    });
}

fn set_word(id: u32, name: String, value: String) {
    on_page(|page| {
        let Some(surface) = page.surface(id) else {
            return;
        };

        let state = &mut surface.state;
        match name.as_str() {
            "lineCap" => {
                state.pen.line_cap = match value.as_str() {
                    "round" => LineCap::Round,
                    "square" => LineCap::Square,
                    _ => LineCap::Butt,
                };
            }
            "lineJoin" => {
                state.pen.line_join = match value.as_str() {
                    "round" => LineJoin::Round,
                    "bevel" => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                };
            }
            "imageSmoothingEnabled" => state.is_smooth = value == "true",
            "globalCompositeOperation" => state.blend = blend_named(&value),
            _ => {}
        }
    });
}

fn blend_named(name: &str) -> BlendMode {
    match name {
        "source-in" => BlendMode::SourceIn,
        "source-out" => BlendMode::SourceOut,
        "source-atop" => BlendMode::SourceAtop,
        "destination-over" => BlendMode::DestinationOver,
        "destination-in" => BlendMode::DestinationIn,
        "destination-out" => BlendMode::DestinationOut,
        "destination-atop" => BlendMode::DestinationAtop,
        "lighter" => BlendMode::Plus,
        "copy" => BlendMode::Source,
        "xor" => BlendMode::Xor,
        "multiply" => BlendMode::Multiply,
        "screen" => BlendMode::Screen,
        "overlay" => BlendMode::Overlay,
        "darken" => BlendMode::Darken,
        "lighten" => BlendMode::Lighten,
        "color-dodge" => BlendMode::ColorDodge,
        "color-burn" => BlendMode::ColorBurn,
        "hard-light" => BlendMode::HardLight,
        "soft-light" => BlendMode::SoftLight,
        "difference" => BlendMode::Difference,
        "exclusion" => BlendMode::Exclusion,
        "hue" => BlendMode::Hue,
        "saturation" => BlendMode::Saturation,
        "color" => BlendMode::Color,
        "luminosity" => BlendMode::Luminosity,
        _ => BlendMode::SourceOver,
    }
}

fn set_font(id: u32, size: f64, weight: u32, italic: bool, names: String) {
    on_page(|page| {
        let faces = fonts::with(|fonts| fonts.faces_named(&names, weight as u16, italic));
        if let Some(surface) = page.surface(id) {
            surface.state.font = Some(Font { size: size as f32, faces });
        }
    });
}

fn measure(id: u32, text: String, spacing: f64) -> Vec<f64> {
    on_page(|page| {
        let Some(font) = page.surface(id).and_then(|surface| surface.state.font.clone()) else {
            return Vec::new();
        };

        let (pieces, width) = spread_text(&text, &font, spacing as f32);
        let mut path = PathBuilder::new();
        let metrics = fonts::with(|fonts| {
            for piece in &pieces {
                fonts.outline(piece.face, font.size, piece.glyph, piece.x, &mut path);
                if let Some(rect) = fonts.picture_bounds(piece.face, font.size, piece.glyph, piece.x) {
                    path.push_rect(rect);
                }
            }

            let face = fonts.primary(&font.faces);

            fonts.metrics(face, font.size)
        });
        page.fetch_fonts();
        let bounds = path.finish().map_or([0.0; 4], |path| {
            let bounds = path.bounds();

            [-bounds.left(), bounds.right(), -bounds.top(), bounds.bottom()]
        });

        [&[width], &bounds[..], &[metrics.ascent, metrics.descent]].concat().into_iter().map(f64::from).collect()
    })
}

fn draw_text(id: u32, text: String, at: Vec<f64>, is_stroke: bool) {
    on_page(|page| page.draw_text(id, &text, &floats(at), is_stroke));
}

fn draw_picture(id: u32, source: u32, at: Vec<f64>) {
    on_page(|page| {
        let Some((picture, is_tainted)) = page.picture_for(source) else {
            return;
        };

        if let Some(surface) = page.surface(id) {
            surface.is_tainted |= is_tainted;
            surface.picture(&picture, &floats(at));
        }

        page.touch_surface(id);
    });
}

fn read_pixels(id: u32, x: i32, y: i32, width: u32, height: u32) -> Bytes {
    on_page(|page| {
        let mut out = vec![0; (width as usize * height as usize).min(MOST_PIXELS) * 4];
        let Some(surface) = page.surface(id).filter(|surface| !surface.is_tainted) else {
            return Bytes(out);
        };

        for (index, cell) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (column, row) = (x + (index as u32 % width) as i32, y + (index as u32 / width) as i32);
            if column < 0 || row < 0 {
                continue;
            }

            if let Some(pixel) = surface.image.pixel(column as u32, row as u32) {
                let plain = pixel.demultiply();
                *cell = [plain.red(), plain.green(), plain.blue(), plain.alpha()];
            }
        }

        Bytes(out)
    })
}

fn write_pixels(id: u32, pixels: TypedArray<u8>, width: u32, at: Vec<i32>) {
    let bytes = crate::natives::view(&pixels);
    on_page(|page| {
        let ([x, y, left, top, w, h], Some(surface)) = (at[..].try_into().unwrap_or([0; 6]), page.surface(id)) else {
            return;
        };

        let image = Rc::make_mut(&mut surface.image);
        let (across, down) = (image.width() as i32, image.height() as i32);
        let cells = image.pixels_mut();
        for row in top..top + h {
            for column in left..left + w {
                let (tx, ty) = (x + column, y + row);
                let start = (row as usize * width as usize + column as usize) * 4;
                let inside = tx >= 0 && ty >= 0 && tx < across && ty < down;
                if let Some(cell) = bytes.get(start..start + 4).filter(|_| inside) {
                    let color = tiny_skia::ColorU8::from_rgba(cell[0], cell[1], cell[2], cell[3]);
                    cells[(ty * across + tx) as usize] = color.premultiply();
                }
            }
        }

        page.touch_surface(id);
    });
}

fn hits_path(id: u32, x: f64, y: f64, rule: f64, is_stroke: bool) -> bool {
    on_page(|page| {
        let Some(surface) = page.surface(id) else {
            return false;
        };

        let Some(path) = std::mem::take(&mut surface.path).finish() else {
            return false;
        };

        surface.path.push_path(&path);
        let shift = Transform::from_translate(0.5 - x as f32, 0.5 - y as f32);
        let Some(mut spot) = Pixmap::new(1, 1) else {
            return false;
        };

        match is_stroke {
            true => spot.stroke_path(&path, &Paint::default(), &surface.state.pen, shift, None),
            false => spot.fill_path(&path, &Paint::default(), rule_of(rule as f32), shift, None),
        }

        spot.data()[3] > 127
    })
}

fn svg_path(text: String) -> Vec<f64> {
    use svgtypes::SimplePathSegment;

    let mut steps = Vec::new();
    for segment in svgtypes::SimplifyingPathParser::from(text.as_str()).map_while(Result::ok) {
        match segment {
            SimplePathSegment::MoveTo { x, y } => steps.extend([0.0, x, y]),
            SimplePathSegment::LineTo { x, y } => steps.extend([1.0, x, y]),
            SimplePathSegment::Quadratic { x1, y1, x, y } => steps.extend([2.0, x1, y1, x, y]),
            SimplePathSegment::CurveTo { x1, y1, x2, y2, x, y } => steps.extend([3.0, x1, y1, x2, y2, x, y]),
            SimplePathSegment::ClosePath => steps.push(4.0),
        }
    }

    steps
}

pub fn define_canvas(native: &Object) {
    define(native, "canvasOps", || OPS.map(str::to_string).to_vec());
    define(native, "canvasOpen", |id: u32| on_page(|page| NodeId::from_raw(id).is_some_and(|node| page.open_surface(node, 0.0))));
    define(native, "canvasAct", act);
    define(native, "canvasColor", set_color);
    define(native, "canvasRamp", set_ramp);
    define(native, "canvasTile", set_tile);
    define(native, "canvasWord", set_word);
    define(native, "canvasFont", set_font);
    define(native, "canvasMeasure", measure);
    define(native, "canvasText", draw_text);
    define(native, "canvasPicture", draw_picture);
    define(native, "canvasRead", read_pixels);
    define(native, "canvasWrite", write_pixels);
    define(native, "canvasHits", hits_path);
    define(native, "canvasSealed", |id: u32| on_page(|page| page.surface(id).is_some_and(|surface| surface.is_tainted)));
    define(native, "canvasPng", |id: u32| {
        on_page(|page| {
            let picture = page.surface(id).map(|surface| surface.image.clone());
            let blank = page.glass(id).and_then(|glass| glass.blank());

            Bytes(blank.or(picture).and_then(|picture| picture.encode_png().ok()).unwrap_or_default())
        })
    });
    define(native, "svgPath", svg_path);
}

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use tiny_skia::Pixmap;

use crate::canvas::{Canvas, Color, Rect};
use crate::fonts::{self, FaceId, Glyph};
use crate::images;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Stop,
    Plus,
    Menu,
    Close,
    Minimize,
    Maximize,
    Up,
    Down,
    Page,
    Check,
}

fn drawing(icon: Icon) -> &'static str {
    match icon {
        Icon::Back => "M13 8H3.5M7.5 3.5 3 8l4.5 4.5",
        Icon::Forward => "M3 8h9.5M8.5 3.5 13 8l-4.5 4.5",
        Icon::Reload => "M13 8a5 5 0 1 1-1.6-3.7M13 2.2v3h-3",
        Icon::Stop | Icon::Close => "M4.2 4.2l7.6 7.6M11.8 4.2l-7.6 7.6",
        Icon::Plus => "M8 3.2v9.6M3.2 8h9.6",
        Icon::Menu => "M3 4.5h10M3 8h10M3 11.5h10",
        Icon::Minimize => "M3.8 10.5h8.4",
        Icon::Maximize => "M4 4h8v8H4z",
        Icon::Up => "M4 10l4-4 4 4",
        Icon::Down => "M4 6l4 4 4-4",
        Icon::Page => "M4 2.5h5.2L12 5.3v8.2H4zM9 2.7v2.8h2.8",
        Icon::Check => "M3.6 8.4l2.9 2.9 5.9-6.4",
    }
}

type IconCache = HashMap<(Icon, u32), Option<Rc<Pixmap>>>;

thread_local! {
    static ICONS: RefCell<IconCache> = RefCell::default();
}

fn icon_image(icon: Icon, side: u32) -> Option<Rc<Pixmap>> {
    let draw = || {
        let markup = format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'><path d='{}' fill='none' stroke='#000' \
             stroke-width='1.4' stroke-linecap='round' stroke-linejoin='round'/></svg>",
            drawing(icon)
        );

        images::decode(markup.as_bytes(), side, side).map(Rc::new)
    };

    ICONS.with_borrow_mut(|icons| icons.entry((icon, side)).or_insert_with(draw).clone())
}

pub struct Line {
    glyphs: Vec<(FaceId, Glyph)>,
    size: f32,
    ascent: f32,
    descent: f32,
    pub width: f32,
}

pub fn shape(text: &str, size: f32, weight: u16) -> Line {
    fonts::with(|fonts| {
        let faces = fonts.faces_named("system-ui", weight, false);
        let mut glyphs = Vec::new();
        let mut start = 0;
        let picked: Vec<(usize, FaceId)> =
            text.char_indices().map(|(at, ch)| (at, fonts.face_for_char(&faces, ch, false))).collect();
        for run in picked.chunk_by(|first, second| first.1 == second.1) {
            let last = run[run.len() - 1].0;
            let end = last + text[last..].chars().next().map_or(0, char::len_utf8);
            for mut glyph in fonts.shape(run[0].1, size, &text[start..end], false, true) {
                glyph.cluster = glyph.cluster.saturating_add(start as u16);
                glyphs.push((run[0].1, glyph));
            }

            start = end;
        }

        let metrics = fonts.metrics(faces.first().copied().unwrap_or_default(), size);
        let width = glyphs.iter().map(|(_, glyph)| glyph.advance()).sum();

        Line { glyphs, size, ascent: metrics.ascent, descent: metrics.descent, width }
    })
}

impl Line {
    pub fn draw(&self, canvas: &mut Canvas, x: f32, middle: f32, color: Color) {
        let baseline = (middle + (self.ascent - self.descent) / 2.0).round();
        let mut pen = x;
        for (face, glyph) in &self.glyphs {
            canvas.glyph(*face, self.size, glyph.id, pen, baseline, color);
            pen += glyph.advance();
        }
    }

    pub fn offset_at(&self, x: f32, length: usize) -> usize {
        let mut pen = 0.0;
        for (_, glyph) in &self.glyphs {
            if x < pen + glyph.advance() / 2.0 {
                return glyph.cluster as usize;
            }

            pen += glyph.advance();
        }

        length
    }

    pub fn x_of(&self, offset: usize) -> f32 {
        self.glyphs.iter().filter(|(_, glyph)| (glyph.cluster as usize) < offset).map(|(_, glyph)| glyph.advance()).sum()
    }
}

#[derive(Clone, Copy)]
pub struct Ink {
    pub size: f32,
    pub weight: u16,
    pub color: Color,
}

pub struct Pen<'a, 'p> {
    pub canvas: &'a mut Canvas<'p>,
    pub scale: f32,
}

impl Pen<'_, '_> {
    fn device(&self, rect: &Rect) -> Rect {
        rect.scaled(self.scale).snapped()
    }

    pub fn fill(&mut self, rect: &Rect, radius: f32, color: Color) {
        let area = self.device(rect);
        self.canvas.fill_rounded(&area, [radius * self.scale; 4], color);
    }

    pub fn outline(&mut self, rect: &Rect, radius: f32, thickness: f32, color: Color) {
        let outer = self.device(rect);
        let line = (thickness * self.scale).round().max(1.0);
        let corner = radius * self.scale;
        self.canvas.ring(&outer, [corner; 4], &outer.grow(-line), [(corner - line).max(0.0); 4], [color; 4]);
    }

    pub fn shadow(&mut self, rect: &Rect, radius: f32, color: Color) {
        let area = self.device(rect);
        let lower = area.shift(0.0, 3.0 * self.scale);
        self.canvas.shadow(&lower, [radius * self.scale; 4], 14.0 * self.scale, color, &area);
    }

    pub fn icon(&mut self, icon: Icon, center: (f32, f32), color: Color) {
        let side = (16.0 * self.scale).round();
        if let Some(image) = icon_image(icon, side as u32) {
            let x = (center.0 * self.scale - side / 2.0).round();
            let y = (center.1 * self.scale - side / 2.0).round();
            self.canvas.tint(image.as_ref().as_ref(), x, y, color);
        }
    }

    pub fn picture(&mut self, image: &Pixmap, area: &Rect) {
        let area = self.device(area);
        if let Some(sized) = crate::canvas::resample(image.as_ref(), area.w as u32, area.h as u32) {
            self.canvas.image(sized.as_ref(), area.x, area.y, [0.0; 4]);
        }
    }

    fn draw(&mut self, line: &Line, x: f32, middle: f32, color: Color) {
        line.draw(self.canvas, x * self.scale, middle * self.scale, color);
    }

    pub fn measure(&self, text: &str, ink: Ink) -> f32 {
        shape(text, ink.size * self.scale, ink.weight).width / self.scale
    }

    pub fn text(&mut self, text: &str, area: &Rect, ink: Ink) -> f32 {
        let line = shape(text, ink.size * self.scale, ink.weight);
        let room = area.w * self.scale;
        let middle = area.y + area.h / 2.0;
        if line.width <= room {
            self.draw(&line, area.x, middle, ink.color);
            return line.width / self.scale;
        }

        let dots = shape("\u{2026}", ink.size * self.scale, ink.weight);
        let mut kept = line.offset_at((room - dots.width).max(0.0), text.len());
        while kept > 0 && line.x_of(kept) + dots.width > room {
            kept = text[..kept].char_indices().next_back().map_or(0, |(at, _)| at);
        }

        let short = shape(&format!("{}\u{2026}", text[..kept].trim_end()), ink.size * self.scale, ink.weight);
        self.draw(&short, area.x, middle, ink.color);

        short.width / self.scale
    }

    pub fn text_right(&mut self, text: &str, area: &Rect, ink: Ink) -> f32 {
        let width = self.measure(text, ink).min(area.w);
        self.text(text, &Rect::new(area.right() - width, area.y, width + 0.5, area.h), ink);

        width
    }

    pub fn clipped(&mut self, area: &Rect, draw: impl FnOnce(&mut Pen)) {
        let scale = self.scale;
        let clip = self.device(area);
        self.canvas.with_clip(clip, |canvas| draw(&mut Pen { canvas, scale }));
    }
}

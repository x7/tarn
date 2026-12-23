use std::ops::Range;

use style::computed_values::{text_wrap_mode, white_space_collapse};
use style::properties::ComputedValues;
use style::values::computed::TextAlign;
use style::values::computed::LineHeight;
use style::values::generics::box_::{BaselineShift, BaselineShiftKeyword};
use style::values::specified::box_::AlignmentBaseline;
use style::values::specified::text::{OverflowWrap, TextTransformCase, WordBreak};
use unicode_bidi::{BidiInfo, Level as BidiLevel};
use unicode_linebreak::{BreakOpportunity, linebreaks};

use crate::canvas::Rect;
use crate::fonts::{self, FaceId, Glyph, Metrics};

use super::block::{Floats, Space};
use super::css::{self, solid_margins};
use super::{BOTTOM, BoxId, Engine, Kind, LEFT, Level, RIGHT, TOP};

const OBJECT: char = '\u{fffc}';
const RUN_LIMIT: usize = 60_000;

pub struct Run {
    pub owner: BoxId,
    pub face: FaceId,
    pub size: f32,
    pub text: Range<u32>,
    pub glyphs: Range<u32>,
    pub rtl: bool,
    level: u8,
}

#[derive(Clone, Copy)]
pub enum Frag {
    Text { run: u32, first: u32, last: u32, x: f32, y: f32, w: f32 },
    Box { id: BoxId, rect: Rect, first: bool, last: bool },
    Atomic,
}

pub struct Line {
    pub y: f32,
    pub h: f32,
    pub baseline: f32,
    pub frags: Range<u32>,
}

#[derive(Clone, Copy, PartialEq)]
enum BreakAfter {
    No,
    Allowed,
    Split,
    Forced,
}

#[derive(Clone, Copy)]
enum AtomKind {
    Glyphs { run: u32, first: u32, last: u32 },
    Open(BoxId),
    Close,
    Atomic(BoxId),
    Wide(BoxId),
    Float(BoxId),
    Out(BoxId),
    Newline,
}

#[derive(Clone, Copy)]
struct Atom {
    kind: AtomKind,
    width: f32,
    space: f32,
    after: BreakAfter,
}

#[derive(Default)]
pub struct InlineLayout {
    pub text: String,
    pub runs: Vec<Run>,
    pub glyphs: Vec<Glyph>,
    pub lines: Vec<Line>,
    pub frags: Vec<Frag>,
    atoms: Vec<Atom>,
    level: u8,
}

const FIT_SLACK: f32 = 0.01;

impl InlineLayout {
    pub fn finish(&mut self) {
        self.atoms = Vec::new();
        self.text.shrink_to_fit();
        self.runs.shrink_to_fit();
        self.glyphs.shrink_to_fit();
        self.lines.shrink_to_fit();
        self.frags.shrink_to_fit();
    }

    pub fn glyphs_of(&self, first: u32, last: u32) -> &[Glyph] {
        &self.glyphs[first as usize..last as usize]
    }

    pub fn text_of(&self, run: u32, first: u32, last: u32) -> Range<usize> {
        let run = &self.runs[run as usize];
        let base = run.text.start as usize;
        let clusters = self.glyphs_of(first, last).iter().map(|glyph| glyph.cluster as usize);
        let start = clusters.clone().min().unwrap_or(0);
        let highest = clusters.max().unwrap_or(0);
        let all = &self.glyphs[run.glyphs.start as usize..run.glyphs.end as usize];
        let end = all.iter().map(|glyph| glyph.cluster as usize).filter(|cluster| *cluster > highest).min();

        base + start..end.map_or(run.text.end as usize, |end| base + end)
    }
}

enum Item {
    Text { owner: BoxId, range: Range<usize> },
    Open(BoxId),
    Close(BoxId),
    Object { id: BoxId, at: usize },
    Newline,
}

struct Collector<'e, 'a> {
    engine: &'e Engine<'a>,
    text: String,
    items: Vec<Item>,
    nowrap: Vec<Range<usize>>,
    after_space: bool,
}

impl Collector<'_, '_> {
    fn walk(&mut self, id: BoxId) {
        let entry = self.engine.at(id);
        if entry.level.is_float() || entry.level == Level::Out {
            self.items.push(Item::Object { id, at: self.text.len() });
            return;
        }

        match &entry.kind {
            Kind::Text(text) => self.text(id, text, &entry.style),
            Kind::Break => self.newline(),
            Kind::Inline => {
                self.items.push(Item::Open(id));
                for child in &entry.children {
                    self.walk(*child);
                }

                self.items.push(Item::Close(id));
            }
            _ => {
                let start = self.text.len();
                self.text.push(OBJECT);
                self.after_space = entry.level == Level::Block;
                self.items.push(Item::Object { id, at: start });
                self.mark_nowrap(&entry.style, start);
            }
        }
    }

    fn newline(&mut self) {
        self.items.push(Item::Newline);
        self.text.push('\n');
        self.after_space = true;
    }

    fn mark_nowrap(&mut self, style: &ComputedValues, start: usize) {
        if style.get_inherited_text().text_wrap_mode == text_wrap_mode::T::Nowrap {
            self.nowrap.push(start..self.text.len());
        }
    }

    fn text(&mut self, owner: BoxId, source: &str, style: &ComputedValues) {
        let inherited = style.get_inherited_text();
        let collapse = inherited.white_space_collapse;
        let keep_spaces = matches!(collapse, white_space_collapse::T::Preserve | white_space_collapse::T::BreakSpaces);
        let keep_lines = keep_spaces || collapse == white_space_collapse::T::PreserveBreaks;
        let transform = inherited.text_transform.case();
        let mut start = self.text.len();
        let mut word_start = true;

        for ch in source.chars() {
            if ch == '\n' && keep_lines {
                self.close_text(owner, start, style);
                self.newline();
                start = self.text.len();
                continue;
            }

            if ch == '\t' && keep_spaces {
                let column = self.text[start..].chars().count();
                self.text.extend(std::iter::repeat_n(' ', 8 - column % 8));
                continue;
            }

            let is_space = matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c');
            if is_space && !keep_spaces {
                if !self.after_space {
                    self.text.push(' ');
                }

                self.after_space = true;
                word_start = true;
                continue;
            }

            self.after_space = false;
            self.transformed(ch, transform, word_start);
            word_start = !ch.is_alphanumeric() && ch != '\'' && ch != '\u{2019}';
        }

        self.close_text(owner, start, style);
    }

    fn transformed(&mut self, ch: char, transform: TextTransformCase, word_start: bool) {
        match transform {
            TextTransformCase::Uppercase => self.text.extend(ch.to_uppercase()),
            TextTransformCase::Lowercase => self.text.extend(ch.to_lowercase()),
            TextTransformCase::Capitalize if word_start => self.text.extend(ch.to_uppercase()),
            _ => self.text.push(ch),
        }
    }

    fn close_text(&mut self, owner: BoxId, start: usize, style: &ComputedValues) {
        if self.text.len() == start {
            return;
        }

        self.items.push(Item::Text { owner, range: start..self.text.len() });
        self.mark_nowrap(style, start);
    }
}

pub fn is_emoji(ch: char, next: Option<char>) -> bool {
    if next == Some('\u{fe0f}') {
        return !ch.is_ascii();
    }

    matches!(ch as u32, 0x1f300..=0x1faff | 0x1f1e6..=0x1f1ff | 0x2705 | 0x274c | 0x2728 | 0x231a..=0x231b)
        && next != Some('\u{fe0e}')
}

fn joins_previous(ch: char) -> bool {
    matches!(ch as u32, 0x200b..=0x200f | 0xfe00..=0xfe0f | 0x300..=0x36f | 0x1f3fb..=0x1f3ff | 0x20d0..=0x20ff)
}

fn script_group(ch: char) -> u32 {
    match ch as u32 {
        0..=0x40 | 0x5b..=0x60 | 0x7b..=0xbf | 0x2000..=0x2bff | 0x3000..=0x303f | 0xff00..=0xff0f => 0,
        0x41..=0x24f | 0x1e00..=0x1eff => 1,
        0x370..=0x3ff | 0x1f00..=0x1fff => 2,
        0x400..=0x52f => 3,
        0x590..=0x5ff => 4,
        0x600..=0x8ff | 0xfb50..=0xfeff => 5,
        0x3040..=0x9fff | 0xac00..=0xd7af | 0x20000..=0x3ffff => 6,
        code => 100 + (code >> 7),
    }
}

fn spacing(style: &ComputedValues, size: f32) -> (f32, f32) {
    let inherited = style.get_inherited_text();

    (css::resolve(&inherited.letter_spacing.0, size), css::resolve(&inherited.word_spacing, size))
}

pub fn line_height(style: &ComputedValues, metrics: &Metrics) -> f32 {
    let font = style.get_font();
    match font.line_height {
        LineHeight::Normal => metrics.line_height(),
        LineHeight::Number(number) => font.font_size.used_size().px() * number.0,
        LineHeight::Length(length) => length.0.px(),
    }
}

pub fn font_metrics(style: &ComputedValues) -> Metrics {
    let font = style.get_font();
    fonts::with(|fonts| {
        let face = fonts.primary_face(font);

        fonts.metrics(face, font.font_size.used_size().px())
    })
}

#[derive(Clone, Copy)]
struct Aligned {
    shift: f32,
    above: f32,
    below: f32,
    edge: Option<BaselineShiftKeyword>,
}

struct Placed {
    atoms: Range<usize>,
    y: f32,
    left: f32,
    width: f32,
}

impl Engine<'_> {
    pub fn prepare_inline(&mut self, id: BoxId) {
        if self.at(id).inline.is_some() {
            return;
        }

        let mut collector =
            Collector { engine: self, text: String::new(), items: Vec::new(), nowrap: Vec::new(), after_space: true };
        for child in &self.at(id).children {
            collector.walk(*child);
        }

        let Collector { text, items, nowrap, .. } = collector;
        let mut layout = InlineLayout { text, ..InlineLayout::default() };
        layout.level = css::is_rtl(&self.at(id).style) as u8;
        let levels = bidi_levels(&layout.text, layout.level);
        let breaks = break_positions(&layout.text, &nowrap);
        for item in &items {
            self.add_item(&mut layout, item, levels.as_deref(), &breaks);
        }

        self.at_mut(id).inline = Some(Box::new(layout));
    }

    fn add_item(&mut self, layout: &mut InlineLayout, item: &Item, levels: Option<&[BidiLevel]>, breaks: &[u32]) {
        let plain = |kind: AtomKind, width: f32| Atom { kind, width, space: 0.0, after: BreakAfter::No };
        match *item {
            Item::Text { owner, ref range } => self.shape_text(layout, owner, range.clone(), levels, breaks),
            Item::Open(id) => {
                let style = &self.at(id).style;
                let border = css::borders(style);
                let padding = css::paddings(style, self.viewport.width);
                let margin = solid_margins(style, self.viewport.width);
                layout.atoms.push(plain(AtomKind::Open(id), border[LEFT] + padding[LEFT] + margin[LEFT]));
                let entry = self.at_mut(id);
                entry.border = border;
                entry.padding = padding;
            }
            Item::Close(id) => {
                let entry = self.at(id);
                let margin = solid_margins(&entry.style, self.viewport.width);
                let width = entry.border[RIGHT] + entry.padding[RIGHT] + margin[RIGHT];
                let previous = layout.atoms.last_mut().map(|atom| &mut atom.after);
                let after = previous.map_or(BreakAfter::No, |after| std::mem::replace(after, BreakAfter::No));
                layout.atoms.push(Atom { after, ..plain(AtomKind::Close, width) });
            }
            Item::Object { id, at } => {
                let entry = self.at(id);
                let kind = match entry.level {
                    Level::FloatLeft | Level::FloatRight => AtomKind::Float(id),
                    Level::Out => AtomKind::Out(id),
                    Level::Block => AtomKind::Wide(id),
                    Level::Inline => AtomKind::Atomic(id),
                };
                let after = match entry.level == Level::Inline && is_break(breaks, at + OBJECT.len_utf8()) {
                    true => BreakAfter::Allowed,
                    false => BreakAfter::No,
                };
                if entry.level == Level::Inline && is_break(breaks, at) {
                    allow_break(&mut layout.atoms);
                }

                layout.atoms.push(Atom { after, ..plain(kind, 0.0) });
            }
            Item::Newline => {
                layout.atoms.push(Atom { after: BreakAfter::Forced, ..plain(AtomKind::Newline, 0.0) });
            }
        }
    }

    fn shape_text(
        &mut self,
        layout: &mut InlineLayout,
        owner: BoxId,
        range: Range<usize>,
        levels: Option<&[BidiLevel]>,
        breaks: &[u32],
    ) {
        let style = self.at(owner).style.clone();
        let font = style.get_font();
        let size = font.font_size.used_size().px();
        if size < 0.5 {
            return;
        }

        let (letter, word) = spacing(&style, size);
        let faces = fonts::with(|fonts| fonts.faces_for(font));
        let level_at = |at: usize| levels.map_or(0, |levels| levels[at].number());
        let mut start = range.start;
        while start < range.end {
            let (end, face) = next_run(&layout.text[..range.end], start, &faces, &level_at);
            let level = level_at(start);
            let rtl = level % 2 == 1;
            let text = &layout.text[start..end];
            let mut glyphs = fonts::with(|fonts| fonts.shape(face, size, text, rtl, letter == 0.0));
            for glyph in &mut glyphs {
                let is_space = matches!(text.as_bytes().get(glyph.cluster as usize), Some(b' '));
                let extra = letter + word * is_space as u8 as f32;
                glyph.set_advance(glyph.advance() + extra);
            }

            if start == range.start && letter == 0.0 && !rtl {
                kern_across(layout, face, size, start);
            }

            let first = layout.glyphs.len() as u32;
            layout.glyphs.append(&mut glyphs);
            let run = Run {
                owner,
                face,
                size,
                text: start as u32..end as u32,
                glyphs: first..layout.glyphs.len() as u32,
                rtl,
                level,
            };
            split_atoms(layout, &run, breaks);
            layout.runs.push(run);
            start = end;
        }
    }

    fn measure_atoms(&mut self, id: BoxId, basis: f32) {
        let count = self.at(id).inline.as_ref().map_or(0, |inline| inline.atoms.len());
        for index in 0..count {
            let kind = self.at(id).inline.as_ref().unwrap().atoms[index].kind;
            let AtomKind::Atomic(child) = kind else {
                continue;
            };

            let margin = solid_margins(&self.at(child).style, basis);
            let width = self.at(child).w + margin[LEFT] + margin[RIGHT];
            self.at_mut(id).inline.as_mut().unwrap().atoms[index].width = width;
        }
    }

    pub fn inline_limits(&mut self, id: BoxId) -> (f32, f32) {
        self.prepare_inline(id);
        let atoms = self.at(id).inline.as_ref().unwrap().atoms.clone();
        let indent = css::resolve(&self.at(id).style.get_inherited_text().text_indent.length, 0.0);
        let mut widest_word = 0f32;
        let mut widest_line = 0f32;
        let mut word = indent.max(0.0);
        let mut line = indent.max(0.0);
        let mut floats = 0f32;

        for atom in &atoms {
            let (min, max) = match atom.kind {
                AtomKind::Atomic(child) | AtomKind::Float(child) | AtomKind::Wide(child) => self.outer_limits(child),
                AtomKind::Out(_) => continue,
                AtomKind::Glyphs { .. } if self.may_split(self.at(id).inline.as_ref().unwrap(), atom, true) => (atom.width.min(8.0), atom.width),
                _ => (atom.width, atom.width),
            };
            if matches!(atom.kind, AtomKind::Float(_)) {
                widest_word = widest_word.max(min);
                floats += max;
                continue;
            }

            if matches!(atom.kind, AtomKind::Wide(_)) {
                widest_word = widest_word.max(min).max(word);
                widest_line = widest_line.max(max).max(line);
                word = 0.0;
                line = 0.0;
                continue;
            }

            widest_word = widest_word.max(word + min);
            widest_line = widest_line.max(line + max);
            line += max + atom.space;
            word += min + atom.space;
            if atom.after != BreakAfter::No {
                word = 0.0;
            }

            if atom.after == BreakAfter::Forced {
                line = 0.0;
            }
        }

        (widest_word, widest_line + floats)
    }

    pub fn layout_inline(&mut self, id: BoxId, space: &Space, floats: &mut Floats) -> f32 {
        self.prepare_inline(id);
        let atoms = self.at(id).inline.as_ref().unwrap().atoms.clone();
        for atom in &atoms {
            if let AtomKind::Atomic(child) = atom.kind {
                self.layout_atomic(child, space);
            }
        }

        self.measure_atoms(id, space.width);
        let mut inline = self.at_mut(id).inline.take().unwrap();
        inline.lines.clear();
        inline.frags.clear();
        join_splits(&mut inline.atoms);
        let style = self.at(id).style.clone();
        let strut_metrics = font_metrics(&style);
        let strut = line_height(&style, &strut_metrics);
        let indent = css::resolve(&style.get_inherited_text().text_indent.length, space.width);
        let mut y = 0.0;
        let mut start = 0;
        let mut after_forced = true;

        while start < inline.atoms.len() {
            if let AtomKind::Wide(child) = inline.atoms[start].kind {
                y += self.place_wide(id, child, y, space, floats);
                inline.frags.push(Frag::Atomic);
                let frag = inline.frags.len() as u32;
                let h = self.at(child).h;
                inline.lines.push(Line { y: self.at(child).y - space.top, h, baseline: h, frags: frag - 1..frag });
                start += 1;
                after_forced = true;
                continue;
            }

            let line_indent = match start == 0 && after_forced {
                true => indent,
                false => 0.0,
            };
            let placed = self.fit_line(id, &mut inline, start, y, strut, line_indent, space, floats);
            after_forced = placed.atoms.end > 0
                && inline.atoms.get(placed.atoms.end - 1).is_some_and(|atom| atom.after == BreakAfter::Forced);
            start = placed.atoms.end.max(start + 1);
            let is_last = start >= inline.atoms.len() || after_forced;
            y = placed.y + self.emit_line(id, &mut inline, &placed, &strut_metrics, strut, is_last, space);
        }

        self.at_mut(id).inline = Some(inline);

        y
    }

    fn may_split(&self, inline: &InlineLayout, atom: &Atom, for_limits: bool) -> bool {
        let AtomKind::Glyphs { run, .. } = atom.kind else {
            return false;
        };

        let style = &self.at(inline.runs[run as usize].owner).style;

        style.get_inherited_text().text_wrap_mode == text_wrap_mode::T::Wrap && breaks_words(style, for_limits)
    }

    fn place_wide(&mut self, id: BoxId, child: BoxId, y: f32, space: &Space, floats: &mut Floats) -> f32 {
        let margin = solid_margins(&self.at(child).style, space.width);
        let child_space = Space { bfc_x: space.bfc_x, bfc_y: space.bfc_y + y + margin[TOP], ..space.clone() };
        self.layout_block(child, &child_space, Some(floats));
        let left = space.left + self.auto_margin_left(child, space.width);
        self.place(child, id, left, space.top + y + margin[TOP]);

        margin[TOP] + self.at(child).h + margin[BOTTOM]
    }

    #[allow(clippy::too_many_arguments)]
    fn fit_line(
        &mut self,
        id: BoxId,
        inline: &mut InlineLayout,
        start: usize,
        top: f32,
        strut: f32,
        indent: f32,
        space: &Space,
        floats: &mut Floats,
    ) -> Placed {
        let mut y = top;
        loop {
            let (left, right) = floats.band(space.bfc_y + y, strut, space.bfc_x, space.width);
            let available = right - left - indent;
            let mut width = 0.0;
            let mut trailing = 0.0;
            let mut best = None;
            let mut index = start;
            let mut restart = false;

            while index < inline.atoms.len() {
                let atom = inline.atoms[index];
                match atom.kind {
                    AtomKind::Wide(_) => break,
                    AtomKind::Float(child) if !floats.has(child) => {
                        self.place_inline_float(id, child, y, width, space, floats);
                        restart = floats.band(space.bfc_y + y, strut, space.bfc_x, space.width) != (left, right);
                        if restart {
                            break;
                        }

                        index += 1;
                        continue;
                    }
                    AtomKind::Out(child) => {
                        let (x, down) = match width > 0.0 && !css::was_inline(&self.at(child).style) {
                            true => (0.0, strut),
                            false => (width, 0.0),
                        };
                        self.place(child, id, space.left + left + x, space.top + y + down);
                    }
                    _ => {}
                }

                let fits = width + trailing + atom.width <= available + FIT_SLACK;
                if !fits && atom.width > 0.0 && (best.is_some() || !self.may_split(inline, &atom, false)) {
                    break;
                }

                if !fits && atom.width > 0.0 {
                    let head = split_atom(inline, index, available - width - trailing, width + trailing == 0.0);
                    if head {
                        index += 1;
                    }

                    best = Some(index).filter(|index| *index > start);
                    break;
                }

                width += trailing + atom.width;
                trailing = atom.space;
                index += 1;
                if atom.after != BreakAfter::No {
                    best = Some(index);
                }

                if atom.after == BreakAfter::Forced {
                    break;
                }
            }

            if restart {
                continue;
            }

            let reached_end = index >= inline.atoms.len()
                || matches!(inline.atoms[index].kind, AtomKind::Wide(_))
                || (index > start && inline.atoms[index - 1].after == BreakAfter::Forced);
            if reached_end {
                return Placed { atoms: start..index, y, left: left + indent, width: available };
            }

            let narrowed = right - left < space.width - 0.01;
            if best.is_none() && narrowed {
                y = floats.next_edge(space.bfc_y + y) - space.bfc_y;
                continue;
            }

            let end = best.unwrap_or_else(|| first_break(&inline.atoms, start));

            return Placed { atoms: start..end, y, left: left + indent, width: available };
        }
    }

    fn place_inline_float(
        &mut self,
        id: BoxId,
        child: BoxId,
        y: f32,
        used: f32,
        space: &Space,
        floats: &mut Floats,
    ) {
        let (left, right) = floats.band(space.bfc_y + y, 1.0, space.bfc_x, space.width);
        self.layout_float(child, space);
        let needed = self.at(child).w;
        let top = match used + needed <= right - left {
            true => y,
            false => y + font_metrics(&self.at(id).style).line_height(),
        };
        self.position_float(child, id, top, space, floats);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_line(
        &mut self,
        id: BoxId,
        inline: &mut InlineLayout,
        placed: &Placed,
        strut_metrics: &Metrics,
        strut: f32,
        is_last: bool,
        space: &Space,
    ) -> f32 {
        let atoms: Vec<Atom> = inline.atoms[placed.atoms.clone()].to_vec();
        let open = open_boxes(&inline.atoms[..placed.atoms.start]);
        let has_content = atoms.iter().any(|atom| match atom.kind {
            AtomKind::Glyphs { .. } | AtomKind::Atomic(_) | AtomKind::Newline => true,
            AtomKind::Open(_) | AtomKind::Close => atom.width > 0.0,
            _ => false,
        });
        if !has_content {
            return 0.0;
        }

        let widths = visible_widths(&atoms);
        let total: f32 = widths.iter().sum();
        let mut order: Vec<usize> = (0..atoms.len()).collect();
        reorder(&mut order, &atoms, &inline.runs, inline.level);
        let free = placed.width - total;
        let shift = aligned_shift(&self.at(id).style, free, inline.level == 1);
        let stretch = justify(&self.at(id).style, &atoms, free, is_last);
        let mut positions = vec![0f32; atoms.len()];
        let mut x = space.left + placed.left + shift;
        for index in &order {
            positions[*index] = x;
            x += widths[*index];
            if stretch > 0.0 && atoms[*index].space > 0.0 && *index + 1 < atoms.len() {
                x += stretch;
            }
        }

        let mut stack = vec![self.root_alignment(strut_metrics, strut)];
        for box_id in &open {
            let aligned = self.align_box(*box_id, stack.last().unwrap());
            stack.push(aligned);
        }

        let mut above = 0f32;
        let mut below = 0f32;
        let direct_text = atoms.iter().any(|atom| matches!(atom.kind, AtomKind::Glyphs { .. } | AtomKind::Newline));
        if !self.quirks || (direct_text && open.is_empty() && self.has_direct_text(id)) {
            above = stack[0].above;
            below = stack[0].below;
        }

        let mut aligned = Vec::with_capacity(atoms.len());
        for atom in &atoms {
            let own = match atom.kind {
                AtomKind::Open(box_id) => {
                    let own = self.align_box(box_id, stack.last().unwrap());
                    stack.push(own);
                    own
                }
                AtomKind::Close => stack.pop().unwrap(),
                AtomKind::Atomic(child) => self.align_atomic(child, stack.last().unwrap()),
                AtomKind::Glyphs { run, .. } => self.align_text(&inline.runs[run as usize], *stack.last().unwrap()),
                _ => *stack.last().unwrap(),
            };
            let counts = match atom.kind {
                AtomKind::Glyphs { .. } | AtomKind::Atomic(_) => true,
                AtomKind::Newline => above + below == 0.0,
                AtomKind::Open(_) => !self.quirks,
                _ => false,
            };
            if counts && own.edge.is_none() {
                above = above.max(own.above + own.shift);
                below = below.max(own.below - own.shift);
            }

            aligned.push(own);
        }

        for own in aligned.iter().filter(|own| own.edge.is_some()) {
            let height = own.above + own.below;
            match own.edge {
                Some(BaselineShiftKeyword::Bottom) => above = above.max(height - below),
                _ => below = below.max(height - above),
            }
        }

        let height = above + below;
        let baseline = space.top + placed.y + above;
        let frag_start = inline.frags.len() as u32;
        self.emit_boxes(id, inline, &atoms, &open, &positions, &widths, &aligned, baseline);
        for (index, atom) in atoms.iter().enumerate() {
            let own = aligned[index];
            let line_baseline = match own.edge {
                Some(BaselineShiftKeyword::Top) => baseline - above + own.above,
                Some(BaselineShiftKeyword::Bottom) => baseline + below - own.below,
                _ => baseline - own.shift,
            };
            match atom.kind {
                AtomKind::Glyphs { run, first, last } => {
                    let gap = match widths[index] > atom.width {
                        true => stretch,
                        false => 0.0,
                    };
                    let place = (positions[index], line_baseline);
                    push_text(inline, frag_start, run, first..last, place, widths[index] + gap, stretch <= 0.0);
                }
                AtomKind::Atomic(child) => {
                    let margin = solid_margins(&self.at(child).style, space.width);
                    let top = line_baseline - own.above + margin[TOP];
                    self.place(child, id, positions[index] + margin[LEFT], top);
                    inline.frags.push(Frag::Atomic);
                }
                _ => {}
            }
        }

        if total > placed.width + 0.5 && self.clips(id) {
            self.ellipsize(id, inline, frag_start, space.left + placed.left + placed.width);
        }

        inline.lines.push(Line {
            y: placed.y,
            h: height,
            baseline: above,
            frags: frag_start..inline.frags.len() as u32,
        });

        height
    }

    fn has_direct_text(&self, id: BoxId) -> bool {
        self.at(id)
            .children
            .iter()
            .any(|child| matches!(self.at(*child).kind, Kind::Text(_)) && !self.is_blank(*child))
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_boxes(
        &mut self,
        id: BoxId,
        inline: &mut InlineLayout,
        atoms: &[Atom],
        open: &[BoxId],
        positions: &[f32],
        widths: &[f32],
        aligned: &[Aligned],
        baseline: f32,
    ) {
        struct Pending {
            id: BoxId,
            left: f32,
            right: f32,
            started: bool,
            slot: usize,
            shift: f32,
        }

        let mut stack: Vec<Pending> = Vec::new();
        for box_id in open {
            let slot = inline.frags.len();
            inline.frags.push(Frag::Box { id: *box_id, rect: Rect::default(), first: false, last: false });
            stack.push(Pending { id: *box_id, left: f32::MAX, right: f32::MIN, started: false, slot, shift: 0.0 });
        }

        let mut closed = Vec::new();
        for (index, atom) in atoms.iter().enumerate() {
            if let AtomKind::Open(box_id) = atom.kind {
                let slot = inline.frags.len();
                inline.frags.push(Frag::Box { id: box_id, rect: Rect::default(), first: true, last: false });
                let shift = aligned[index].shift;
                stack.push(Pending { id: box_id, left: f32::MAX, right: f32::MIN, started: true, slot, shift });
            }

            for pending in &mut stack {
                pending.left = pending.left.min(positions[index]);
                pending.right = pending.right.max(positions[index] + widths[index]);
            }

            if matches!(atom.kind, AtomKind::Close) {
                closed.extend(stack.pop().map(|pending| (pending, true)));
            }
        }

        closed.extend(stack.into_iter().map(|pending| (pending, false)));
        for (pending, ended) in closed {
            let entry = self.at(pending.id);
            let metrics = font_metrics(&entry.style);
            let margin = solid_margins(&entry.style, self.viewport.width);
            let left = pending.left + margin[LEFT] * pending.started as u8 as f32;
            let right = pending.right - margin[RIGHT] * ended as u8 as f32;
            let top = baseline - pending.shift - metrics.ascent - entry.border[TOP] - entry.padding[TOP];
            let height = metrics.ascent + metrics.descent + entry.frame_height();
            let rect = Rect::new(left, top, (right - left).max(0.0), height);
            inline.frags[pending.slot] = Frag::Box { id: pending.id, rect, first: pending.started, last: ended };
            let entry = self.at_mut(pending.id);
            let whole = match pending.started {
                true => rect,
                false => Rect::new(entry.x, entry.y, entry.w, entry.h).union(&rect),
            };
            entry.origin = Some(id);
            entry.x = whole.x;
            entry.y = whole.y;
            entry.w = whole.w;
            entry.h = whole.h;
        }
    }

    fn root_alignment(&self, metrics: &Metrics, strut: f32) -> Aligned {
        let leading = ((strut - metrics.ascent - metrics.descent) / 2.0).floor();
        let above = metrics.ascent + leading;

        Aligned { shift: 0.0, above, below: strut - above, edge: None }
    }

    fn align_text(&self, run: &Run, parent: Aligned) -> Aligned {
        let style = &self.at(run.owner).style;
        let is_primary = fonts::with(|fonts| fonts.primary_face(style.get_font())) == run.face;
        if is_primary || !matches!(style.get_font().line_height, LineHeight::Normal) {
            return parent;
        }

        let metrics = fonts::with(|fonts| fonts.metrics(run.face, run.size));
        let own = self.root_alignment(&metrics, metrics.line_height());

        Aligned { above: parent.above.max(own.above), below: parent.below.max(own.below), ..parent }
    }

    fn align_box(&self, id: BoxId, parent: &Aligned) -> Aligned {
        let entry = self.at(id);
        let metrics = font_metrics(&entry.style);
        let own = self.root_alignment(&metrics, line_height(&entry.style, &metrics));

        self.shifted(id, own, parent)
    }

    fn align_atomic(&self, id: BoxId, parent: &Aligned) -> Aligned {
        let entry = self.at(id);
        let margin = solid_margins(&entry.style, self.viewport.width);
        let height = entry.h + margin[TOP] + margin[BOTTOM];
        let hides_baseline = css::overflow_clips(&entry.style) && entry.kind == Kind::Block && entry.inline.is_none();
        let baseline = self.last_baseline(id).filter(|_| !hides_baseline);
        let above = baseline.map_or(height, |baseline| baseline + margin[TOP]);

        self.shifted(id, Aligned { shift: 0.0, above, below: height - above, edge: None }, parent)
    }

    fn shifted(&self, id: BoxId, own: Aligned, parent: &Aligned) -> Aligned {
        let entry = self.at(id);
        let boxes = entry.style.get_box();
        let parent_metrics = entry.parent.map(|parent| font_metrics(&self.at(parent).style)).unwrap_or_default();
        let parent_size = parent_metrics.ascent + parent_metrics.descent;
        let line = line_height(&entry.style, &font_metrics(&entry.style));
        let raise = match &boxes.baseline_shift {
            BaselineShift::Keyword(BaselineShiftKeyword::Sub) => -parent_size * 0.17,
            BaselineShift::Keyword(BaselineShiftKeyword::Super) => parent_size * 0.29,
            BaselineShift::Keyword(edge) => return Aligned { edge: Some(*edge), ..own },
            BaselineShift::Length(length) => css::resolve(length, line),
        };
        let aligned = match boxes.alignment_baseline {
            AlignmentBaseline::Middle => parent_metrics.x_height / 2.0 - (own.above - own.below) / 2.0,
            AlignmentBaseline::TextTop => parent_metrics.ascent - own.above,
            AlignmentBaseline::TextBottom => own.below - parent_metrics.descent,
            _ => 0.0,
        };

        Aligned { shift: parent.shift + raise + aligned, edge: parent.edge, ..own }
    }

    pub fn last_baseline(&self, id: BoxId) -> Option<f32> {
        self.baseline_of(id, true)
    }

    pub fn first_baseline(&self, id: BoxId) -> Option<f32> {
        self.baseline_of(id, false)
    }

    fn baseline_of(&self, id: BoxId, last: bool) -> Option<f32> {
        let entry = self.at(id);
        if let Some(inline) = &entry.inline {
            let line = match last {
                true => inline.lines.last(),
                false => inline.lines.first(),
            };

            return line.map(|line| entry.content_top() + line.y + line.baseline);
        }

        let find = |child: &BoxId| {
            let kid = self.at(*child);
            if !kid.level.in_flow() {
                return None;
            }

            self.baseline_of(*child, last).map(|baseline| baseline + kid.y)
        };

        let found = match last {
            true => entry.children.iter().rev().find_map(find),
            false => entry.children.iter().find_map(find),
        };
        if !matches!(entry.kind, Kind::Flex | Kind::Grid) {
            return found;
        }

        found.or_else(|| {
            let first = entry.children.iter().map(|child| self.at(*child)).find(|child| child.level.in_flow())?;

            Some(first.y + first.h)
        })
    }

    fn ellipsize(&self, id: BoxId, inline: &mut InlineLayout, frag_start: u32, edge: f32) {
        use style::values::specified::text::TextOverflowSide;

        let style = &self.at(id).style;
        if style.get_text().text_overflow.second != TextOverflowSide::Ellipsis {
            return;
        }

        let font = style.get_font();
        let size = font.font_size.used_size().px();
        let (face, dots) = fonts::with(|fonts| {
            let face = fonts.primary_face(font);

            (face, fonts.shape(face, size, "\u{2026}", false, true))
        });
        let dots_width: f32 = dots.iter().map(Glyph::advance).sum();
        let limit = edge - dots_width;
        let mut dots_x = None;
        let mut baseline = 0.0;
        for index in frag_start as usize..inline.frags.len() {
            let Frag::Text { run, first, last, x, y, w } = inline.frags[index] else {
                continue;
            };

            baseline = y;
            if x + w <= limit && dots_x.is_none() {
                continue;
            }

            let mut end = x;
            let mut cut = first;
            while cut < last && dots_x.is_none() && end + inline.glyphs[cut as usize].advance() <= limit {
                end += inline.glyphs[cut as usize].advance();
                cut += 1;
            }

            dots_x = dots_x.or(Some(end));
            inline.frags[index] = Frag::Text { run, first, last: cut, x, y, w: (end - x).max(0.0) };
        }

        let Some(x) = dots_x else {
            return;
        };

        let first = inline.glyphs.len() as u32;
        let end = inline.text.len() as u32;
        inline.glyphs.extend(dots);
        let last = inline.glyphs.len() as u32;
        inline.runs.push(Run { owner: id, face, size, text: end..end, glyphs: first..last, rtl: false, level: 0 });
        let run = inline.runs.len() as u32 - 1;
        inline.frags.push(Frag::Text { run, first, last, x, y: baseline, w: dots_width });
    }
}

fn push_text(
    inline: &mut InlineLayout,
    frag_start: u32,
    run: u32,
    glyphs: Range<u32>,
    (x, y): (f32, f32),
    width: f32,
    can_merge: bool,
) {
    let on_this_line = can_merge && inline.frags.len() as u32 > frag_start;
    if let Some(Frag::Text { run: last_run, last, x: last_x, y: last_y, w, .. }) =
        inline.frags.last_mut().filter(|_| on_this_line)
    {
        let continues = *last_run == run && *last == glyphs.start && *last_y == y;
        if continues && (x - (*last_x + *w)).abs() < 0.05 {
            *last = glyphs.end;
            *w = x + width - *last_x;
            return;
        }
    }

    let frag = Frag::Text { run, first: glyphs.start, last: glyphs.end, x, y, w: width };
    inline.frags.push(frag);
}

fn bidi_levels(text: &str, base: u8) -> Option<Vec<BidiLevel>> {
    let needs_bidi = base == 1 || text.chars().any(|ch| matches!(ch as u32, 0x590..=0x8ff | 0xfb1d..=0xfefc));
    if !needs_bidi {
        return None;
    }

    let level = match base {
        1 => BidiLevel::rtl(),
        _ => BidiLevel::ltr(),
    };

    Some(BidiInfo::new(text, Some(level)).levels)
}

fn splits_ascii(text: &str, at: usize) -> bool {
    let bytes = text.as_bytes();
    let (Some(before), Some(after)) = (bytes.get(at.wrapping_sub(1)), bytes.get(at)) else {
        return false;
    };

    let is_mark = |byte: &u8| byte.is_ascii_graphic();
    if !is_mark(before) || !is_mark(after) {
        return false;
    }

    !(matches!(before, b'-' | b'?') && after.is_ascii_alphabetic())
}

fn break_positions(text: &str, nowrap: &[Range<usize>]) -> Vec<u32> {
    let mut ranges = nowrap.iter().peekable();

    linebreaks(text)
        .filter(|(at, kind)| *kind == BreakOpportunity::Allowed && !splits_ascii(text, *at))
        .filter(|(at, _)| {
            while ranges.next_if(|range| range.end < *at).is_some() {}

            !ranges.peek().is_some_and(|range| range.start < *at && *at <= range.end)
        })
        .map(|(at, _)| at as u32)
        .collect()
}

fn is_break(breaks: &[u32], at: usize) -> bool {
    breaks.binary_search(&(at as u32)).is_ok()
}

fn allow_break(atoms: &mut [Atom]) {
    let last = atoms.iter_mut().rev().find(|atom| !matches!(atom.kind, AtomKind::Open(_)));
    if let Some(last) = last.filter(|atom| atom.after == BreakAfter::No) {
        last.after = BreakAfter::Allowed;
    }
}

fn next_run(text: &str, start: usize, faces: &[FaceId], level_at: &impl Fn(usize) -> u8) -> (usize, FaceId) {
    let level = level_at(start);
    let mut chars = text[start..].char_indices().peekable();
    let mut current = None;
    let mut script = 0;
    while let Some((offset, ch)) = chars.next() {
        let at = start + offset;
        if offset > RUN_LIMIT || level_at(at) != level {
            return (at, current.unwrap_or(0));
        }

        let group = script_group(ch);
        let changes_script = group != 0 && script != 0 && group != script;
        if joins_previous(ch) && current.is_some() {
            continue;
        }

        let next = chars.peek().map(|(_, next)| *next);
        let face = fonts::with(|fonts| fonts.face_for_char(faces, ch, is_emoji(ch, next)));
        if current.is_some_and(|current| current != face || changes_script) {
            return (at, current.unwrap());
        }

        current = Some(face);
        if group != 0 {
            script = group;
        }
    }

    (text.len(), current.unwrap_or(0))
}

fn kern_across(layout: &mut InlineLayout, face: FaceId, size: f32, at: usize) {
    let Some(previous) = layout.runs.last().filter(|run| run.text.end as usize == at && !run.rtl) else {
        return;
    };

    let (before, after) = (layout.text[..at].chars().next_back(), layout.text[at..].chars().next());
    let (Some(before), Some(after)) = (before, after) else {
        return;
    };

    if previous.face != face || previous.size != size || before == OBJECT || after == OBJECT {
        return;
    }

    let shape = |text: &str| fonts::with(|fonts| fonts.shape(face, size, text, false, true));
    let pair = shape(&format!("{before}{after}"));
    let alone = shape(&before.to_string());
    let ([first, _], [single]) = (&pair[..], &alone[..]) else {
        return;
    };

    let change = first.advance() - single.advance();
    let last_text = layout.atoms.iter_mut().rev().find(|atom| !matches!(atom.kind, AtomKind::Open(_) | AtomKind::Close));
    let (Some(atom), Some(glyph)) = (last_text, layout.glyphs.last_mut()) else {
        return;
    };

    if change == 0.0 || !matches!(atom.kind, AtomKind::Glyphs { .. }) {
        return;
    }

    glyph.set_advance(glyph.advance() + change);
    match before == ' ' {
        true => atom.space += change,
        false => atom.width += change,
    }
}

fn split_atoms(layout: &mut InlineLayout, run: &Run, breaks: &[u32]) {
    let index = layout.runs.len() as u32;
    let base = run.text.start as usize;
    let text = &layout.text[base..run.text.end as usize];
    if is_break(breaks, base) {
        allow_break(&mut layout.atoms);
    }

    let glyphs = &layout.glyphs[run.glyphs.start as usize..run.glyphs.end as usize];
    let count = glyphs.len();
    let at = |position: usize| match run.rtl {
        true => count - 1 - position,
        false => position,
    };
    let to_atom = |from: usize, to: usize, width: f32, space: f32, after: BreakAfter| {
        let (first, last) = match run.rtl {
            true => (count - to, count - from),
            false => (from, to),
        };

        Atom {
            kind: AtomKind::Glyphs {
                run: index,
                first: run.glyphs.start + first as u32,
                last: run.glyphs.start + last as u32,
            },
            width,
            space,
            after,
        }
    };

    let mut from = 0;
    let mut width = 0.0;
    let mut space = 0.0;
    for position in 0..count {
        let glyph = &glyphs[at(position)];
        let cluster = glyph.cluster as usize;
        let starts_cluster = position == 0 || glyphs[at(position - 1)].cluster != glyph.cluster;
        if position > from && starts_cluster && is_break(breaks, base + cluster) {
            layout.atoms.push(to_atom(from, position, width, space, BreakAfter::Allowed));
            from = position;
            width = 0.0;
            space = 0.0;
        }

        if text.as_bytes().get(cluster) == Some(&b' ') {
            space += glyph.advance();
            continue;
        }

        width += space + glyph.advance();
        space = 0.0;
    }

    if from < count {
        layout.atoms.push(to_atom(from, count, width, space, BreakAfter::No));
    }
}

fn join_splits(atoms: &mut Vec<Atom>) {
    if atoms.iter().all(|atom| atom.after != BreakAfter::Split) {
        return;
    }

    let mut joined: Vec<Atom> = Vec::with_capacity(atoms.len());
    for atom in atoms.drain(..) {
        let head = joined.last_mut().filter(|head| head.after == BreakAfter::Split);
        let (Some(head), AtomKind::Glyphs { last: end, .. }) = (head, atom.kind) else {
            joined.push(atom);
            continue;
        };

        if let AtomKind::Glyphs { last, .. } = &mut head.kind {
            *last = end;
        }

        head.width += atom.width;
        head.space = atom.space;
        head.after = atom.after;
    }

    *atoms = joined;
}

fn split_atom(inline: &mut InlineLayout, index: usize, room: f32, must_fit_one: bool) -> bool {
    let atom = inline.atoms[index];
    let AtomKind::Glyphs { run, first, last } = atom.kind else {
        return false;
    };

    if inline.runs[run as usize].rtl {
        return must_fit_one;
    }

    let mut width = 0.0;
    let mut cut = first;
    while cut < last {
        let advance = inline.glyphs[cut as usize].advance();
        let forced = must_fit_one && cut == first;
        if width + advance > room && !forced {
            break;
        }

        width += advance;
        cut += 1;
    }

    if cut == first {
        return false;
    }

    if cut == last {
        return true;
    }

    let head = Atom { kind: AtomKind::Glyphs { run, first, last: cut }, width, space: 0.0, after: BreakAfter::Split };
    let tail = Atom { kind: AtomKind::Glyphs { run, first: cut, last }, width: atom.width - width, ..atom };
    inline.atoms[index] = head;
    inline.atoms.insert(index + 1, tail);

    true
}

fn first_break(atoms: &[Atom], start: usize) -> usize {
    let found = atoms[start..].iter().position(|atom| atom.after != BreakAfter::No);
    let wide = atoms[start..].iter().position(|atom| matches!(atom.kind, AtomKind::Wide(_)));
    let end = found.map_or(atoms.len(), |offset| start + offset + 1);

    wide.map_or(end, |offset| end.min(start + offset))
}

fn breaks_words(style: &ComputedValues, for_limits: bool) -> bool {
    let inherited = style.get_inherited_text();
    let anywhere = inherited.overflow_wrap == OverflowWrap::Anywhere
        || matches!(inherited.word_break, WordBreak::BreakAll | WordBreak::BreakWord);

    anywhere || (!for_limits && inherited.overflow_wrap == OverflowWrap::BreakWord)
}

fn open_boxes(atoms: &[Atom]) -> Vec<BoxId> {
    let mut stack = Vec::new();
    for atom in atoms {
        match atom.kind {
            AtomKind::Open(id) => stack.push(id),
            AtomKind::Close => {
                stack.pop();
            }
            _ => {}
        }
    }

    stack
}

fn visible_widths(atoms: &[Atom]) -> Vec<f32> {
    let is_visible = |atom: &Atom| atom.width > 0.0 && !matches!(atom.kind, AtomKind::Open(_) | AtomKind::Close);
    let last_visible = atoms.iter().rposition(is_visible).unwrap_or(0);

    atoms
        .iter()
        .enumerate()
        .map(|(index, atom)| match index < last_visible {
            true => atom.width + atom.space,
            false => atom.width,
        })
        .collect()
}

fn reorder(order: &mut [usize], atoms: &[Atom], runs: &[Run], base: u8) {
    let level_of = |atom: &Atom| match atom.kind {
        AtomKind::Glyphs { run, .. } => runs[run as usize].level,
        _ => base,
    };
    let levels: Vec<u8> = atoms.iter().map(level_of).collect();
    let highest = levels.iter().copied().max().unwrap_or(0);
    for level in (1..=highest).rev() {
        let mut start = 0;
        while start < levels.len() {
            if levels[start] < level {
                start += 1;
                continue;
            }

            let length = levels[start..].iter().take_while(|own| **own >= level).count();
            order[start..start + length].reverse();
            start += length;
        }
    }
}

fn aligned_shift(style: &ComputedValues, free: f32, rtl: bool) -> f32 {
    if free <= 0.0 {
        return 0.0;
    }

    match style.get_inherited_text().text_align {
        TextAlign::Center | TextAlign::MozCenter => free / 2.0,
        TextAlign::Right | TextAlign::MozRight => free,
        TextAlign::End if !rtl => free,
        TextAlign::Start | TextAlign::Justify if rtl => free,
        _ => 0.0,
    }
}

fn justify(style: &ComputedValues, atoms: &[Atom], free: f32, is_last: bool) -> f32 {
    if is_last || free <= 0.0 || style.get_inherited_text().text_align != TextAlign::Justify {
        return 0.0;
    }

    let gaps = atoms.iter().take(atoms.len().saturating_sub(1)).filter(|atom| atom.space > 0.0).count();

    free / gaps.max(1) as f32
}

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use style::computed_values::isolation::T as Isolation;
use style::computed_values::mix_blend_mode::T as Blend;
use style::computed_values::pointer_events;
use style::values::generics::position::ZIndex;
use style::values::generics::ClipRectOrAuto;
use style::values::specified::box_::PositionProperty;

use tiny_skia::{BlendMode, Transform};

use crate::canvas::Rect;
use crate::dom::NodeId;
use crate::effects::{self, Filter};
use crate::layout::{self, BOTTOM, BoxId, Frag, Kind, LEFT, Layout, LayoutBox, Level, TOP};

pub type Offsets = HashMap<NodeId, (f32, f32)>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    Frame,
    Inline,
    Edges,
    Open(u32),
    Close(u32),
}

pub struct Group {
    pub id: BoxId,
    pub x: f32,
    pub y: f32,
    pub alpha: f32,
    pub matrix: Option<Transform>,
    pub back: Option<Transform>,
    pub filters: Vec<Filter>,
    pub backdrop: Vec<Filter>,
    pub blend: BlendMode,
    pub bounds: Rect,
    pub end: usize,
}

pub struct Round {
    pub id: BoxId,
    pub rect: Rect,
    pub parent: Option<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: BoxId,
    pub part: Part,
    pub x: f32,
    pub y: f32,
    pub clip: Rect,
    pub round: Option<u32>,
    pub alpha: f32,
}

#[derive(Clone, Copy)]
struct Place {
    base: (f32, f32),
    clip: Rect,
    round: Option<u32>,
    port: Rect,
    alpha: f32,
    outer: Outer,
}

#[derive(Clone, Copy)]
struct Outer {
    clip: Rect,
    round: Option<u32>,
    port: Rect,
    slid: (f32, f32),
}

impl Place {
    fn new(base: (f32, f32), clip: Rect, port: Rect, alpha: f32) -> Place {
        Place { base, clip, round: None, port, alpha, outer: Outer { clip, round: None, port, slid: (0.0, 0.0) } }
    }

    fn holding(self) -> Place {
        Place { outer: Outer { clip: self.clip, round: self.round, port: self.port, slid: (0.0, 0.0) }, ..self }
    }

    fn freed(self) -> Place {
        let Outer { clip, round, port, slid } = self.outer;
        let base = (self.base.0 + slid.0, self.base.1 + slid.1);

        Place { base, clip, round, port, ..self }.holding()
    }
}

#[derive(Clone, Copy)]
struct Pending {
    id: BoxId,
    x: f32,
    y: f32,
    place: Place,
}

enum Content {
    Inline(Item),
    Atomic(Pending),
}

#[derive(Default)]
struct Layer {
    frames: Vec<Item>,
    floats: Vec<Pending>,
    contents: Vec<Content>,
    positioned: Vec<(i32, Pending)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TextPoint {
    pub id: BoxId,
    pub offset: usize,
}

pub struct Hit {
    pub node: Option<NodeId>,
    pub text: bool,
}

pub struct Scene<'a> {
    layout: &'a Layout,
    offsets: &'a Offsets,
    scroll: (f32, f32),
    area: Rect,
    pinned: HashMap<BoxId, Vec<(i32, BoxId)>>,
    above_pinned: HashSet<BoxId>,
    pub items: Vec<Item>,
    pub groups: Vec<Group>,
    pub rounds: Vec<Round>,
}

const SPILL: f32 = 40.0;

fn z_index(entry: &LayoutBox) -> Option<i32> {
    match entry.style.get_position().z_index {
        ZIndex::Integer(value) => Some(value),
        ZIndex::Auto => None,
    }
}

fn position_of(entry: &LayoutBox) -> PositionProperty {
    match entry.is_anonymous() {
        true => PositionProperty::Static,
        false => entry.style.get_box().position,
    }
}

pub fn translation(entry: &LayoutBox) -> (f32, f32) {
    let motion = effects::motion(entry);

    match effects::is_shift(&motion) {
        true => (motion.tx, motion.ty),
        false => (0.0, 0.0),
    }
}

fn has_round_corners(entry: &LayoutBox) -> bool {
    let border = entry.style.get_border();
    let corners = [
        &border.border_top_left_radius,
        &border.border_top_right_radius,
        &border.border_bottom_right_radius,
        &border.border_bottom_left_radius,
    ];

    corners.iter().any(|corner| layout::resolve(&corner.0.width.0, entry.w) >= 0.5)
}

fn has_effects(entry: &LayoutBox) -> bool {
    let effects = entry.style.get_effects();

    effects::moves(&entry.style)
        || !effects.filter.0.is_empty()
        || !effects.backdrop_filter.0.is_empty()
        || effects.mix_blend_mode != Blend::Normal
        || entry.style.get_box().isolation == Isolation::Isolate
        || effects::has_clip_path(entry)
}

fn css_clip(entry: &LayoutBox) -> Option<Rect> {
    let ClipRectOrAuto::Rect(clip) = &entry.style.get_effects().clip else {
        return None;
    };

    if entry.level != Level::Out {
        return None;
    }

    let edge = |value: &style::values::computed::LengthOrAuto, fallback: f32| {
        value.non_auto().and_then(|length| Some(length.px())).unwrap_or(fallback)
    };
    let (top, left) = (edge(&clip.top, 0.0), edge(&clip.left, 0.0));

    Some(Rect::new(left, top, edge(&clip.right, entry.w) - left, edge(&clip.bottom, entry.h) - top))
}

impl<'a> Scene<'a> {
    pub fn collect(layout: &'a Layout, offsets: &'a Offsets, scroll: (f32, f32), area: Rect) -> Scene<'a> {
        let mut scene = Scene {
            layout,
            offsets,
            scroll,
            area,
            pinned: HashMap::new(),
            above_pinned: HashSet::new(),
            items: Vec::new(),
            groups: Vec::new(),
            rounds: Vec::new(),
        };
        layout.fixed.iter().for_each(|id| scene.pin(*id));
        let port = Rect::new(0.0, 0.0, layout.viewport.width, layout.viewport.height);
        let place = Place::new((-scroll.0, -scroll.1), area, port, 1.0);
        let root = layout.get(layout.root);
        let start = Pending { id: layout.root, x: root.x - scroll.0, y: root.y - scroll.1, place };
        scene.context(start, true);

        scene
    }

    fn pin(&mut self, id: BoxId) {
        let entry = self.layout.get(id);
        let mut owner = None;
        let mut next = entry.parent;
        while let Some(at) = next {
            let above = self.layout.get(at);
            if !effects::is_shift(&effects::motion(above)) {
                owner = None;
            }

            if owner.is_none() && self.isolates(above) {
                owner = Some(at);
            }

            self.above_pinned.insert(at);
            next = above.parent;
        }

        let owner = owner.unwrap_or(self.layout.root);
        self.pinned.entry(owner).or_default().push((z_index(entry).unwrap_or(0), id));
    }

    fn add_pinned(&self, owner: BoxId, alpha: f32, positioned: &mut Vec<(i32, Pending)>) {
        for (z, id) in self.pinned.get(&owner).into_iter().flatten() {
            let rect = self.layout.page_rect(*id);
            let (dx, dy) = translation(self.layout.get(*id));
            let port = Rect::new(0.0, 0.0, self.layout.viewport.width, self.layout.viewport.height);
            let place = Place::new((0.0, 0.0), self.area, port, alpha);
            let at = positioned.iter().position(|(other, pending)| other > z || other == z && pending.id > *id);
            let pending = Pending { id: *id, x: rect.x + dx, y: rect.y + dy, place };
            positioned.insert(at.unwrap_or(positioned.len()), (*z, pending));
        }
    }

    fn context(&mut self, pending: Pending, owns_positioned: bool) {
        let Pending { id, x, y, mut place } = pending;
        let entry = self.layout.get(id);
        if entry.style.get_effects().opacity <= 0.0 {
            place.alpha = 0.0;
        }

        if let Some(clip) = css_clip(entry) {
            place.clip = place.clip.intersect(&clip.shift(x, y));
            if place.clip.is_empty() && !self.above_pinned.contains(&id) {
                return;
            }
        }

        let group = self.open_group(id, x, y, &mut place);
        let mut layer = Layer::default();
        self.items.push(Item { id, part: Part::Frame, x, y, clip: place.clip, round: place.round, alpha: place.alpha });
        self.descend(id, x, y, place, &mut layer, false);
        if !owns_positioned {
            layer.positioned.clear();
        }

        layer.positioned.sort_by_key(|(z, _)| *z);
        if owns_positioned {
            self.add_pinned(id, place.alpha, &mut layer.positioned);
        }

        let above = layer.positioned.partition_point(|(z, _)| *z < 0);
        for (_, below) in &layer.positioned[..above] {
            self.positioned(*below);
        }

        self.items.append(&mut layer.frames);
        for float in layer.floats {
            self.context(float, false);
        }

        for content in layer.contents {
            match content {
                Content::Inline(item) => self.items.push(item),
                Content::Atomic(atomic) => self.context(atomic, false),
            }
        }

        for (_, over) in &layer.positioned[above..] {
            self.positioned(*over);
        }

        if let Some(group) = group {
            self.groups[group as usize].end = self.items.len();
            self.items.push(Item { id, part: Part::Close(group), x, y, clip: place.clip, round: None, alpha: 1.0 });
        }
    }

    fn open_group(&mut self, id: BoxId, x: f32, y: f32, place: &mut Place) -> Option<u32> {
        let entry = self.layout.get(id);
        let style = entry.style.get_effects();
        let motion = effects::motion(entry);
        let is_moved = !effects::is_shift(&motion);
        let fades = style.opacity > 0.0 && style.opacity < 1.0;
        let is_leaf = entry.children.is_empty() && entry.inline.is_none();
        if fades && is_leaf {
            place.alpha *= style.opacity;
        }

        let blend = effects::blend_of(entry);
        let is_plain = style.filter.0.is_empty()
            && style.backdrop_filter.0.is_empty()
            && blend == BlendMode::SourceOver
            && !effects::has_clip_path(entry);
        if !is_moved && is_plain && (!fades || is_leaf) {
            return None;
        }

        let filters = effects::filters(entry, &style.filter.0);
        let reach = effects::reach(&filters);
        let matrix = is_moved.then(|| effects::around(&motion, x, y));
        let back = matrix.and_then(|matrix| matrix.invert());
        if matrix.is_some() && back.is_none() {
            place.alpha = 0.0;
            return None;
        }

        let clip = match &back {
            Some(back) => effects::map_rect(back, &place.clip),
            None => place.clip,
        };
        let clip = clip.grow(reach);
        let index = self.groups.len() as u32;
        self.items.push(Item { id, part: Part::Open(index), x, y, clip: place.clip, round: place.round, alpha: place.alpha });
        self.groups.push(Group {
            id,
            x,
            y,
            alpha: match fades && !is_leaf { true => style.opacity, false => 1.0 },
            matrix,
            back,
            backdrop: effects::filters(entry, &style.backdrop_filter.0),
            filters,
            blend,
            bounds: entry.overflow.shift(x, y).grow(SPILL + reach).intersect(&clip),
            end: 0,
        });
        place.clip = clip;
        place.round = None;
        place.outer.clip = place.outer.clip.grow(reach);
        place.outer.round = None;

        Some(index)
    }

    fn positioned(&mut self, pending: Pending) {
        self.context(pending, self.isolates(self.layout.get(pending.id)));
    }

    fn isolates(&self, entry: &LayoutBox) -> bool {
        z_index(entry).is_some()
            || entry.style.get_effects().opacity < 1.0
            || has_effects(entry)
            || matches!(position_of(entry), PositionProperty::Sticky | PositionProperty::Fixed)
    }

    fn descend(&mut self, id: BoxId, x: f32, y: f32, place: Place, layer: &mut Layer, only_positioned: bool) {
        let entry = self.layout.get(id);
        let mut inner = place;
        if entry.kind != Kind::Inline {
            inner.base = (x, y);
        }

        let clips = self.layout.clips(id) && !entry.is_anonymous();
        if clips {
            let port = entry.padding_rect().shift(x, y);
            inner.clip = place.clip.intersect(&port);
            if has_round_corners(entry) {
                self.rounds.push(Round { id, rect: port, parent: place.round });
                inner.round = Some(self.rounds.len() as u32 - 1);
            }

            let offset = entry.node.and_then(|node| self.offsets.get(&node)).copied().unwrap_or((0.0, 0.0));
            inner.base = (inner.base.0 - offset.0, inner.base.1 - offset.1);
            inner.outer.slid = (inner.outer.slid.0 + offset.0, inner.outer.slid.1 + offset.1);
            if self.layout.scrolls(id) {
                inner.port = entry.padding_rect().shift(x, y);
            }
        }

        if layout::holds_absolute(&entry.style) && !entry.is_anonymous() {
            inner = inner.holding();
        }

        if inner.clip.is_empty() && !entry.lets_out && !self.above_pinned.contains(&id) {
            return;
        }

        if entry.inline.is_some() && !only_positioned {
            let (x, y) = inner.base;
            let item = Item { id, part: Part::Inline, x, y, clip: inner.clip, round: inner.round, alpha: inner.alpha };
            layer.contents.push(Content::Inline(item));
        }

        let first = layer.frames.len();
        for child in &entry.children {
            self.visit(*child, inner, layer, only_positioned);
        }

        if entry.kind == Kind::Table && entry.collapsed.is_some() {
            let has_edges = |item: &&Item| {
                let cell = self.layout.get(item.id);

                item.part == Part::Frame && cell.collapsed.is_some() && cell.kind != Kind::Table
            };
            let edges: Vec<Item> = layer.frames[first..].iter().filter(has_edges).copied().collect();
            layer.frames.extend(edges.into_iter().map(|item| Item { part: Part::Edges, ..item }));
        }
    }

    fn visit(&mut self, id: BoxId, place: Place, layer: &mut Layer, only_positioned: bool) {
        let entry = self.layout.get(id);
        let position = position_of(entry);
        if position == PositionProperty::Fixed || matches!(entry.kind, Kind::Text(_) | Kind::Break | Kind::Column(_)) {
            return;
        }

        let place = match entry.level == Level::Out {
            true => place.freed(),
            false => place,
        };
        let (dx, dy) = translation(entry);
        let mut x = place.base.0 + entry.x + dx;
        let mut y = place.base.1 + entry.y + dy;
        if position == PositionProperty::Sticky {
            (x, y) = self.stick(entry, x, y, &place);
        }

        let mut reach = entry.overflow.shift(x, y);
        let motion = effects::motion(entry);
        if !effects::is_shift(&motion) {
            reach = effects::map_rect(&effects::around(&motion, x, y), &reach);
        }

        let is_seen = reach.intersects(&place.clip.grow(1.0)) || entry.lets_out && reach.intersects(&place.outer.clip.grow(1.0));
        if !is_seen && !self.above_pinned.contains(&id) {
            return;
        }

        if entry.kind == Kind::Inline {
            self.descend(id, x, y, place, layer, only_positioned);
            return;
        }

        let in_flex = entry.parent.is_some_and(|parent| matches!(self.layout.get(parent).kind, Kind::Flex | Kind::Grid));
        let is_positioned = position != PositionProperty::Static
            || (in_flex && z_index(entry).is_some())
            || entry.style.get_effects().opacity < 1.0
            || has_effects(entry);
        let pending = Pending { id, x, y, place };
        if is_positioned {
            layer.positioned.push((z_index(entry).unwrap_or(0), pending));
            if !self.isolates(entry) {
                self.descend(id, x, y, place, layer, true);
            }

            return;
        }

        let atomic = entry.level == Level::Inline;
        if entry.level.is_float() || atomic {
            if !only_positioned && atomic {
                layer.contents.push(Content::Atomic(pending));
            }

            if !only_positioned && !atomic {
                layer.floats.push(pending);
            }

            self.descend(id, x, y, place, layer, true);
            return;
        }

        if !only_positioned {
            layer.frames.push(Item { id, part: Part::Frame, x, y, clip: place.clip, round: place.round, alpha: place.alpha });
        }

        self.descend(id, x, y, place, layer, only_positioned);
    }

    fn stick(&self, entry: &LayoutBox, x: f32, y: f32, place: &Place) -> (f32, f32) {
        let Some(parent) = entry.parent.map(|parent| self.layout.get(parent)) else {
            return (x, y);
        };

        let inset = layout::insets(&entry.style, place.port.w, place.port.h);
        let content = parent.content_rect().shift(place.base.0, place.base.1);
        let mut stuck = y;
        if let Some(bottom) = inset[BOTTOM] {
            stuck = stuck.min(place.port.bottom() - bottom - entry.h).max(content.y);
        }

        if let Some(top) = inset[TOP] {
            stuck = stuck.max(place.port.y + top);
        }

        let mut side = x;
        if let Some(left) = inset[LEFT] {
            side = side.max(place.port.x + left).min((content.right() - entry.w).max(x));
        }

        (side, stuck.min((content.bottom() - entry.h).max(y)).max(y.min(stuck)))
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let mut points = vec![(x, y)];
        for item in self.items.iter().rev() {
            let (x, y) = *points.last()?;
            let hit = match item.part {
                Part::Close(group) => {
                    let back = self.groups[group as usize].back;
                    points.push(back.map_or((x, y), |back| effects::map_point(&back, x, y)));
                    None
                }
                Part::Open(_) => {
                    points.pop();
                    None
                }
                _ if !item.clip.contains(x, y) => None,
                Part::Frame => self.hit_frame(item, x, y),
                Part::Inline => self.hit_inline(item, x - item.x, y - item.y),
                Part::Edges => None,
            };
            if hit.is_some() {
                return hit;
            }
        }

        None
    }

    fn accepts(&self, entry: &LayoutBox) -> bool {
        !layout::is_hidden(&entry.style) && entry.style.get_inherited_ui().pointer_events != pointer_events::T::None
    }

    fn hit_frame(&self, item: &Item, x: f32, y: f32) -> Option<Hit> {
        let entry = self.layout.get(item.id);
        let inside = entry.size().shift(item.x, item.y).contains(x, y);

        (inside && entry.node.is_some() && self.accepts(entry)).then_some(Hit { node: entry.node, text: false })
    }

    fn hit_inline(&self, item: &Item, x: f32, y: f32) -> Option<Hit> {
        let inline = self.layout.get(item.id).inline.as_ref()?;
        inline.frags.iter().rev().find_map(|frag| {
            let (owner, inside, text) = match *frag {
                Frag::Text { run, x: left, y: baseline, w, .. } => {
                    let run = &inline.runs[run as usize];
                    let area = Rect::new(left, baseline - run.size, w, run.size * 1.3);

                    (run.owner, area.contains(x, y), true)
                }
                Frag::Box { id, rect, .. } => (id, rect.contains(x, y), false),
                Frag::Atomic => return None,
            };
            let entry = self.layout.get(owner);

            (inside && self.accepts(entry)).then_some(Hit { node: entry.node, text })
        })
    }

    pub fn text_point(&self, x: f32, y: f32) -> Option<TextPoint> {
        let mut best: Option<(f32, TextPoint)> = None;
        for item in self.items.iter().filter(|item| item.part == Part::Inline) {
            let entry = self.layout.get(item.id);
            let Some(inline) = &entry.inline else {
                continue;
            };

            for line in &inline.lines {
                let top = item.y + line.y;
                let vertical = (top - y).max(y - top - line.h).max(0.0);
                let left = item.x;
                let horizontal = (left - x).max(x - left - entry.w).max(0.0);
                let distance = vertical * 4.0 + horizontal;
                let closer = best.is_none_or(|(known, _)| distance < known);
                if !closer {
                    continue;
                }

                if let Some(offset) = offset_at(inline, line.frags.clone(), x - item.x) {
                    best = Some((distance, TextPoint { id: item.id, offset }));
                }
            }
        }

        best.map(|(_, point)| point)
    }

    pub fn node_rect(&self, node: NodeId) -> Option<Rect> {
        self.items.iter().find_map(|item| {
            let entry = self.layout.get(item.id);

            (entry.node == Some(node) && !entry.generated && item.part == Part::Frame).then_some(entry.size().shift(item.x, item.y))
        })
    }

    pub fn scroll(&self) -> (f32, f32) {
        self.scroll
    }
}

fn offset_at(inline: &layout::InlineLayout, frags: Range<u32>, x: f32) -> Option<usize> {
    let mut best: Option<(f32, usize)> = None;
    for frag in &inline.frags[frags.start as usize..frags.end as usize] {
        let Frag::Text { run, first, last, x: left, w, .. } = *frag else {
            continue;
        };

        let distance = (left - x).max(x - left - w).max(0.0);
        if best.is_some_and(|(known, _)| known <= distance) {
            continue;
        }

        let range = inline.text_of(run, first, last);
        let owner = &inline.runs[run as usize];
        let mut pen = left;
        let mut offset = match owner.rtl {
            true => range.start,
            false => range.end,
        };
        for glyph in inline.glyphs_of(first, last) {
            if x < pen + glyph.advance() / 2.0 {
                offset = owner.text.start as usize + glyph.cluster as usize;
                break;
            }

            pen += glyph.advance();
        }

        best = Some((distance, offset));
    }

    best.map(|(_, offset)| offset)
}

pub fn text_order(layout: &Layout) -> Vec<BoxId> {
    let mut order = Vec::new();
    let mut pending = vec![layout.root];
    while let Some(id) = pending.pop() {
        let entry = layout.get(id);
        if entry.inline.is_some() && !layout::is_hidden(&entry.style) {
            order.push(id);
        }

        pending.extend(entry.children.iter().rev());
    }

    order
}

pub fn spans_between(layout: &Layout, start: TextPoint, end: TextPoint) -> Vec<(BoxId, Range<usize>)> {
    let order = text_order(layout);
    let index = |point: &TextPoint| order.iter().position(|id| *id == point.id);
    let (Some(mut from), Some(mut to)) = (index(&start), index(&end)) else {
        return Vec::new();
    };

    let (mut start, mut end) = (start, end);
    if (from, start.offset) > (to, end.offset) {
        std::mem::swap(&mut from, &mut to);
        std::mem::swap(&mut start, &mut end);
    }

    (from..=to)
        .map(|position| {
            let id = order[position];
            let length = layout.get(id).inline.as_ref().map_or(0, |inline| inline.text.len());
            let first = match position == from {
                true => start.offset,
                false => 0,
            };
            let last = match position == to {
                true => end.offset,
                false => length,
            };

            (id, first..last)
        })
        .filter(|(_, range)| !range.is_empty())
        .collect()
}

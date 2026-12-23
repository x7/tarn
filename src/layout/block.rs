use style::properties::ComputedValues;
use style::values::computed::{Clear, TextAlign};
use style::values::generics::column::ColumnCount;
use style::values::generics::length::GenericLengthPercentageOrNormal;
use style::values::generics::position::PreferredRatio;

use crate::canvas::Rect;

use super::css::{self, Extent, solid_margins};
use super::{BOTTOM, BoxId, Engine, Kind, LEFT, Level, RIGHT, TOP};

#[derive(Clone, Debug, Default)]
pub struct Space {
    pub width: f32,
    pub height: Option<f32>,
    pub left: f32,
    pub top: f32,
    pub bfc_x: f32,
    pub bfc_y: f32,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MeasureKey {
    width: f32,
    height: Option<f32>,
    basis: Option<f32>,
}

struct FloatBox {
    id: BoxId,
    left: bool,
    rect: Rect,
}

#[derive(Default)]
pub struct Floats {
    list: Vec<FloatBox>,
}

impl Floats {
    pub fn has(&self, id: BoxId) -> bool {
        self.list.iter().any(|float| float.id == id)
    }

    pub fn band(&self, y: f32, height: f32, x: f32, width: f32) -> (f32, f32) {
        let mut left = 0f32;
        let mut right = width;
        for float in &self.list {
            let misses = float.rect.bottom() <= y || float.rect.y >= y + height.max(0.01) || float.rect.w <= 0.0;
            if misses {
                continue;
            }

            match float.left {
                true => left = left.max(float.rect.right() - x),
                false => right = right.min(float.rect.x - x),
            }
        }

        (left.max(0.0), right.max(left.max(0.0)))
    }

    pub fn next_edge(&self, y: f32) -> f32 {
        let next = self.list.iter().map(|float| float.rect.bottom()).filter(|bottom| *bottom > y + 0.001);

        next.reduce(f32::min).unwrap_or(y + 1.0)
    }

    fn clear_edge(&self, clear: Clear, rtl: bool) -> f32 {
        let applies = |left: bool| match clear {
            Clear::None => false,
            Clear::Both => true,
            Clear::Left => left,
            Clear::Right => !left,
            Clear::InlineStart => left != rtl,
            Clear::InlineEnd => left == rtl,
        };

        self.list.iter().filter(|float| applies(float.left)).map(|float| float.rect.bottom()).fold(f32::MIN, f32::max)
    }

    fn bottom(&self) -> f32 {
        self.list.iter().map(|float| float.rect.bottom()).fold(f32::MIN, f32::max)
    }

    fn lowest_top(&self) -> f32 {
        self.list.iter().map(|float| float.rect.y).fold(f32::MIN, f32::max)
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Strut {
    positive: f32,
    negative: f32,
}

impl Strut {
    fn add(&mut self, margin: f32) {
        self.positive = self.positive.max(margin);
        self.negative = self.negative.min(margin);
    }

    fn merge(&mut self, other: Strut) {
        self.add(other.positive);
        self.add(other.negative);
    }

    fn sum(&self) -> f32 {
        self.positive + self.negative
    }
}

impl Engine<'_> {
    pub fn layout_root(&mut self, root: BoxId) {
        let space = Space { width: self.viewport.width, height: Some(self.viewport.height), ..Space::default() };
        self.layout_block(root, &space, None);
        let margin = solid_margins(&self.at(root).style, self.viewport.width);
        let entry = self.at_mut(root);
        entry.x = margin[LEFT];
        entry.y = margin[TOP];
    }

    pub fn is_context_root(&self, id: BoxId) -> bool {
        let entry = self.at(id);
        let plain = matches!(entry.kind, Kind::Block);

        !plain
            || entry.parent.is_none()
            || !matches!(entry.level, Level::Block)
            || self.parent_is_flex(id)
            || (!entry.generated && (self.clips(id) || css::starts_formatting_context(&entry.style)))
            || self.column_count(id, 10_000.0) > 1
    }

    fn parent_is_flex(&self, id: BoxId) -> bool {
        self.at(id).parent.is_some_and(|parent| matches!(self.at(parent).kind, Kind::Flex | Kind::Grid))
    }

    fn is_shrink_to_fit(&self, id: BoxId) -> bool {
        let entry = self.at(id);

        entry.level != Level::Block || entry.kind == Kind::Table
    }

    pub fn set_frame(&mut self, id: BoxId, basis: f32) {
        let style = self.at(id).style.clone();
        let collapsed_table = self.at(id).kind == Kind::Table && is_collapsed(&style);
        if collapsed_table {
            self.collapse_table(id);
        }

        let anonymous_text = self.at(id).generated && matches!(self.at(id).kind, Kind::Text(_));
        let entry = self.at_mut(id);
        entry.border = css::borders(&style);
        entry.padding = css::paddings(&style, basis);
        if let Some(collapsed) = &entry.collapsed {
            entry.border = std::array::from_fn(|side| collapsed[side].width / 2.0);
        }

        if collapsed_table {
            entry.padding = [0.0; 4];
        }

        if matches!(entry.kind, Kind::Row | Kind::RowGroup) || anonymous_text {
            entry.border = [0.0; 4];
            entry.padding = [0.0; 4];
        }
    }

    pub fn extent_to_border_box(&mut self, id: BoxId, extent: Extent, available: f32) -> Option<f32> {
        let frame = self.at(id).frame_width();
        let limits = |engine: &mut Self| engine.content_limits(id);
        match extent {
            Extent::Auto => None,
            Extent::Fixed(value) if css::is_border_box(&self.at(id).style) => Some(value.max(frame)),
            Extent::Fixed(value) => Some(value + frame),
            Extent::MinContent => Some(limits(self).0 + frame),
            Extent::MaxContent => Some(limits(self).1 + frame),
            Extent::Stretch => Some(available),
            Extent::FitContent => {
                let (min, max) = limits(self);

                Some(max.min((available - frame).max(min)) + frame)
            }
        }
    }

    fn clamp_width(&mut self, id: BoxId, width: f32, basis: Option<f32>, available: f32) -> f32 {
        let style = self.at(id).style.clone();
        let position = style.get_position();
        let max = self.extent_to_border_box(id, css::max_size(&position.max_width, basis), available);
        let min = self.extent_to_border_box(id, css::size(&position.min_width, basis), available);

        width.min(max.unwrap_or(f32::MAX)).max(min.unwrap_or(0.0)).max(self.at(id).frame_width())
    }

    pub fn used_width(&mut self, id: BoxId, basis: f32, available: f32) -> f32 {
        let style = self.at(id).style.clone();
        let extent = css::size(&style.get_position().width, Some(basis));
        let width = match self.extent_to_border_box(id, extent, available) {
            Some(width) => width,
            None if self.is_shrink_to_fit(id) => self.extent_to_border_box(id, Extent::FitContent, available).unwrap(),
            None => available.max(0.0),
        };

        self.clamp_width(id, width, Some(basis), available)
    }

    pub fn layout_block(&mut self, id: BoxId, space: &Space, floats: Option<&mut Floats>) {
        self.set_frame(id, space.width);
        if matches!(self.at(id).kind, Kind::Image(_) | Kind::Control) {
            self.layout_replaced(id, space);
            return;
        }

        let margin = solid_margins(&self.at(id).style, space.width);
        let available = space.width - margin[LEFT] - margin[RIGHT];
        let width = self.used_width(id, space.width, available);
        self.layout_sized(id, width, None, space, floats);
    }

    pub fn layout_atomic(&mut self, id: BoxId, space: &Space) {
        self.layout_block(id, space, None);
    }

    fn known_size(&self, id: BoxId, key: &MeasureKey) -> Option<(f32, f32)> {
        let entry = self.at(id);
        let (known, w, h) = entry.measured?;
        if known == *key {
            return Some((w, h));
        }

        if entry.follows_height || known.height.is_some() || known.width != key.width {
            return None;
        }

        if known.basis != key.basis && css::follows_height(&entry.style) {
            return None;
        }

        let height = key.height.unwrap_or(h);
        let is_free = (entry.kind == Kind::Block && !self.centers_text(id)) || (height - h).abs() < 0.01;

        is_free.then_some((w, height))
    }

    pub fn layout_sized(
        &mut self,
        id: BoxId,
        width: f32,
        forced_height: Option<f32>,
        space: &Space,
        floats: Option<&mut Floats>,
    ) {
        self.set_frame(id, space.width);
        let own_context = self.is_context_root(id) || floats.is_none();
        let key = MeasureKey { width, height: forced_height, basis: space.height };
        if let Some((w, h)) = self.known_size(id, &key).filter(|_| own_context) {
            let entry = self.at_mut(id);
            entry.w = w;
            entry.h = h;
            return;
        }

        let style = self.at(id).style.clone();
        let entry = self.at_mut(id);
        entry.w = width;
        let frame_height = entry.frame_height();
        let content_width = (width - entry.frame_width()).max(0.0);
        let to_border_box = |value: f32| match css::is_border_box(&style) {
            true => value.max(frame_height),
            false => value + frame_height,
        };
        let position = style.get_position();
        let ratio_height = match &position.aspect_ratio.ratio {
            PreferredRatio::Ratio(ratio) if ratio.0.0 > 0.0 && ratio.1.0 > 0.0 => Some(width * ratio.1.0 / ratio.0.0),
            _ => None,
        };
        let css_height = css::size(&position.height, space.height).fixed().map(to_border_box).or(ratio_height);
        let min_height = css::size(&position.min_height, space.height).fixed().map_or(0.0, to_border_box);
        let max_height = css::max_size(&position.max_height, space.height).fixed().map_or(f32::MAX, to_border_box);
        let is_table_part = matches!(self.at(id).kind, Kind::Table | Kind::Cell { .. });
        let definite = forced_height.or(css_height.filter(|_| !is_table_part)).map(|height| {
            match forced_height.is_some() {
                true => height,
                false => height.min(max_height).max(min_height),
            }
        });
        let entry = self.at(id);
        let inner = Space {
            width: content_width,
            height: definite.map(|height| (height - frame_height).max(0.0)),
            left: entry.content_left(),
            top: entry.content_top(),
            bfc_x: 0.0,
            bfc_y: 0.0,
        };
        let content_height = match floats.filter(|_| !own_context) {
            Some(floats) => {
                let margin = solid_margins(&style, space.width);
                let shared = Space {
                    bfc_x: space.bfc_x + margin[LEFT].max(self.auto_margin_left(id, space.width)) + inner.left,
                    bfc_y: space.bfc_y + inner.top,
                    ..inner
                };

                self.layout_contents(id, &shared, floats, definite)
            }
            None => {
                let mut own = Floats::default();
                let height = self.layout_contents(id, &inner, &mut own, definite);

                height.max(own.bottom())
            }
        };
        let natural = content_height + frame_height;
        let floor = match is_table_part {
            true => css_height.unwrap_or(0.0).max(min_height),
            false => min_height,
        };
        let height = definite.map_or_else(|| natural.min(max_height).max(floor), |height| match is_table_part {
            true => height.max(natural),
            false => height,
        });
        let is_centered = height > natural && self.centers_text(id);
        if is_centered {
            let half = (height - natural) / 2.0;
            let entry = self.at_mut(id);
            entry.padding[TOP] += half;
            entry.padding[BOTTOM] += half;
            let centered = Space { top: inner.top + half, ..inner };
            self.layout_contents(id, &centered, &mut Floats::default(), definite);
        }

        let entry = self.at_mut(id);
        entry.h = height;
        entry.measured = (own_context && !is_centered).then_some((key, entry.w, height));
    }

    fn centers_text(&self, id: BoxId) -> bool {
        let entry = self.at(id);
        let element = entry.node.and_then(|node| self.dom.element(node));

        element.is_some_and(|element| match element.tag() {
            "select" => entry.inline_children,
            "input" => entry.inline_children && element.is_text_field(),
            "button" => entry.kind == Kind::Block,
            _ => false,
        })
    }

    fn layout_contents(&mut self, id: BoxId, space: &Space, floats: &mut Floats, definite: Option<f32>) -> f32 {
        match self.at(id).kind {
            Kind::Flex | Kind::Grid => return self.layout_flex(id, definite, space),
            Kind::Table => return self.layout_table(id, space),
            _ => {}
        }

        if self.at(id).inline_children {
            return self.layout_inline(id, space, floats);
        }

        let columns = self.column_count(id, space.width);
        if columns > 1 {
            return self.layout_columns(id, space, columns);
        }

        self.layout_flow(id, space, floats)
    }

    fn collapses(&self, id: BoxId, side: usize) -> bool {
        let entry = self.at(id);
        let style = &entry.style;
        let border = css::borders(style)[side];
        let padding = css::paddings(style, 0.0)[side];
        let auto_height = css::size(&style.get_position().height, None) == Extent::Auto;

        !self.is_context_root(id) && border == 0.0 && padding == 0.0 && (side == TOP || auto_height)
    }

    fn is_hollow(&self, id: BoxId) -> bool {
        let entry = self.at(id);
        let position = entry.style.get_position();
        let no_height = matches!(css::size(&position.height, None), Extent::Auto | Extent::Fixed(0.0))
            && matches!(css::size(&position.min_height, None), Extent::Auto | Extent::Fixed(0.0));

        no_height
            && (!entry.inline_children || entry.children.iter().all(|child| self.is_empty_inline(*child)))
            && self.collapses(id, TOP)
            && css::borders(&entry.style)[BOTTOM] == 0.0
            && css::paddings(&entry.style, 0.0)[BOTTOM] == 0.0
            && (entry.inline_children
                || entry.children.iter().filter(|child| self.at(**child).level.in_flow()).all(|child| self.is_hollow(*child)))
    }

    fn is_empty_inline(&self, id: BoxId) -> bool {
        let entry = self.at(id);
        if !entry.level.in_flow() {
            return true;
        }

        let sides = |edges: [f32; 4]| edges[LEFT] == 0.0 && edges[RIGHT] == 0.0;
        let style = &entry.style;
        let has_no_edges =
            sides(css::borders(style)) && sides(css::paddings(style, 0.0)) && sides(solid_margins(style, 0.0));

        match entry.kind {
            Kind::Inline => has_no_edges && entry.children.iter().all(|child| self.is_empty_inline(*child)),
            _ => self.is_blank(id),
        }
    }

    fn top_strut(&self, id: BoxId, width: f32) -> Strut {
        let entry = self.at(id);
        let mut strut = Strut::default();
        if entry.generated && entry.kind == Kind::Block && entry.parent.is_some_and(|parent| self.at(parent).node == entry.node)
        {
            return strut;
        }

        let margin = solid_margins(&entry.style, width);
        strut.add(margin[TOP]);
        if self.is_hollow(id) {
            strut.add(margin[BOTTOM]);
        }

        if entry.inline_children || !self.collapses(id, TOP) {
            return strut;
        }

        for child in entry.children.iter().filter(|child| self.at(**child).level.in_flow()) {
            strut.merge(self.top_strut(*child, width));
            if !self.is_hollow(*child) {
                break;
            }
        }

        strut
    }

    fn layout_flow(&mut self, id: BoxId, space: &Space, floats: &mut Floats) -> f32 {
        let children = self.at(id).children.clone();
        let mut fresh = self.collapses(id, TOP);
        let mut strut = Strut::default();
        let mut y = 0.0;
        self.at_mut(id).tail = Strut::default();

        for child in children {
            let level = self.at(child).level;
            let resting = match fresh {
                true => y,
                false => y + strut.sum(),
            };
            if level == Level::Out {
                self.place(child, id, space.left, space.top + resting);
                continue;
            }

            let clear = self.at(child).style.get_box().clear;
            let clear_edge = floats.clear_edge(clear, css::is_rtl(&self.at(id).style)) - space.bfc_y;
            if level.is_float() {
                self.layout_float(child, space);
                self.position_float(child, id, resting.max(clear_edge), space, floats);
                continue;
            }

            let top_strut = self.top_strut(child, space.width);
            let mut child_y = y;
            if !fresh {
                strut.merge(top_strut);
                child_y += strut.sum();
            }

            let is_cleared = clear_edge > child_y;
            if is_cleared {
                child_y = clear_edge;
                fresh = false;
            }

            child_y = self.layout_flow_child(child, id, child_y, space, floats);
            if self.is_hollow(child) && self.at(child).h == 0.0 && !is_cleared {
                continue;
            }

            y = child_y + self.at(child).h;
            fresh = false;
            strut = Strut::default();
            let is_anonymous = self.at(child).generated && self.at(child).node == self.at(id).node;
            if !is_anonymous {
                strut.add(solid_margins(&self.at(child).style, space.width)[BOTTOM]);
                strut.merge(self.at(child).tail);
            }
        }

        if self.collapses(id, BOTTOM) && !fresh {
            self.at_mut(id).tail = strut;

            return y;
        }

        match fresh {
            true => y,
            false => y + strut.sum(),
        }
    }

    fn layout_flow_child(&mut self, child: BoxId, id: BoxId, y: f32, space: &Space, floats: &mut Floats) -> f32 {
        let mut y = y;
        let mut left = 0.0;
        let mut width = space.width;
        let avoids_floats = self.is_context_root(child) && !floats.list.is_empty();
        if avoids_floats {
            self.set_frame(child, space.width);
            let css_width = css::size(&self.at(child).style.get_position().width, Some(space.width));
            let margin = solid_margins(&self.at(child).style, space.width);
            let needed = match self.extent_to_border_box(child, css_width, space.width) {
                Some(width) => width,
                None => self.content_limits(child).0 + self.at(child).frame_width(),
            } + margin[LEFT]
                + margin[RIGHT];
            loop {
                let (band_left, band_right) = floats.band(space.bfc_y + y, 1.0, space.bfc_x, space.width);
                left = band_left;
                width = band_right - band_left;
                if needed <= width + 0.01 || width >= space.width - 0.01 {
                    break;
                }

                y = floats.next_edge(space.bfc_y + y) - space.bfc_y;
            }
        }

        let child_space = Space {
            width,
            bfc_x: space.bfc_x + left,
            bfc_y: space.bfc_y + y,
            ..space.clone()
        };
        self.layout_block(child, &child_space, Some(floats));
        let offset = self.auto_margin_left(child, width);
        self.place(child, id, space.left + left + offset, space.top + y);

        y
    }

    pub fn auto_margin_left(&self, id: BoxId, width: f32) -> f32 {
        let entry = self.at(id);
        let is_anonymous = entry.generated && entry.parent.is_some_and(|parent| self.at(parent).node == entry.node);
        if is_anonymous && entry.kind == Kind::Block {
            return 0.0;
        }

        let margin = css::margins(&entry.style, width);
        let free = width - entry.w - margin[LEFT].unwrap_or(0.0) - margin[RIGHT].unwrap_or(0.0);
        match (margin[LEFT], margin[RIGHT]) {
            (None, None) => return (free / 2.0).max(0.0),
            (None, Some(_)) => return free.max(0.0),
            _ => {}
        }

        let start = margin[LEFT].unwrap_or(0.0);
        let align = entry.parent.map(|parent| self.at(parent).style.get_inherited_text().text_align);
        let rtl = entry.parent.is_some_and(|parent| css::is_rtl(&self.at(parent).style));
        match align {
            Some(TextAlign::MozCenter) if free > 0.0 => start + free / 2.0,
            Some(TextAlign::MozRight) if free > 0.0 => start + free,
            _ if rtl && margin[RIGHT].is_some() && free > 0.0 => start + free,
            _ => start,
        }
    }

    pub fn layout_float(&mut self, id: BoxId, space: &Space) {
        self.layout_block(id, &Space { width: space.width, height: space.height, ..Space::default() }, None);
    }

    pub fn position_float(&mut self, id: BoxId, origin: BoxId, top: f32, space: &Space, floats: &mut Floats) {
        let margin = solid_margins(&self.at(id).style, space.width);
        let entry = self.at(id);
        let is_left = entry.level == Level::FloatLeft;
        let width = entry.w + margin[LEFT] + margin[RIGHT];
        let height = entry.h + margin[TOP] + margin[BOTTOM];
        let mut y = (space.bfc_y + top).max(floats.lowest_top());
        let clear = entry.style.get_box().clear;
        y = y.max(floats.clear_edge(clear, false));
        let (left, right) = loop {
            let band = floats.band(y, height.max(1.0), space.bfc_x, space.width);
            if width <= band.1 - band.0 + 0.01 || band == (0.0, space.width) {
                break band;
            }

            y = floats.next_edge(y);
        };
        let x = match is_left {
            true => left,
            false => right - width,
        };
        self.place(id, origin, space.left + x + margin[LEFT], space.top + y - space.bfc_y + margin[TOP]);
        floats.list.push(FloatBox { id, left: is_left, rect: Rect::new(space.bfc_x + x, y, width, height) });
    }

    pub fn outer_limits(&mut self, id: BoxId) -> (f32, f32) {
        self.set_frame(id, 0.0);
        let style = self.at(id).style.clone();
        let margin = solid_margins(&style, 0.0);
        let position = style.get_position();
        let extra = margin[LEFT] + margin[RIGHT];
        let extent = css::size(&position.width, None);
        let fixed = self.extent_to_border_box(id, extent, f32::MAX);
        let (min, max) = match fixed {
            Some(width) if self.at(id).kind != Kind::Table => (width, width),
            _ => {
                let (min, max) = self.content_limits(id);
                let frame = self.at(id).frame_width();
                let floor = fixed.unwrap_or(0.0);

                (floor.max(min + frame), fixed.unwrap_or(max + frame).max(min + frame))
            }
        };
        let shrinks = css::percent_of(&position.width).is_some() && matches!(self.at(id).kind, Kind::Image(_));
        let min = match shrinks {
            true => 0.0,
            false => min,
        };

        (
            (self.clamp_width(id, min, None, f32::MAX) + extra).max(0.0),
            (self.clamp_width(id, max, None, f32::MAX) + extra).max(0.0),
        )
    }

    pub fn content_limits(&mut self, id: BoxId) -> (f32, f32) {
        if let Some(limits) = self.at(id).limits {
            return limits;
        }

        let limits = match self.at(id).kind {
            Kind::Image(_) | Kind::Control => {
                let (width, _) = self.replaced_size(id, &Space { width: f32::MAX, ..Space::default() });

                (width, width)
            }
            Kind::Flex | Kind::Grid => self.flex_limits(id),
            Kind::Table => self.table_limits(id),
            _ if self.at(id).inline_children => self.inline_limits(id),
            _ => self.flow_limits(id),
        };
        self.at_mut(id).limits = Some(limits);

        limits
    }

    fn flow_limits(&mut self, id: BoxId) -> (f32, f32) {
        let mut min = 0f32;
        let mut max = 0f32;
        let mut floats = 0f32;
        for child in self.at(id).children.clone() {
            let level = self.at(child).level;
            if level == Level::Out {
                continue;
            }

            let (child_min, child_max) = self.outer_limits(child);
            min = min.max(child_min);
            if level.is_float() {
                floats += child_max;
                max = max.max(floats);
                continue;
            }

            let beside = match self.is_context_root(child) {
                true => floats,
                false => 0.0,
            };
            max = max.max(child_max + beside);
            floats = 0.0;
        }

        let columns = self.column_count(id, 0.0);

        (min, max * columns as f32)
    }

    fn layout_replaced(&mut self, id: BoxId, space: &Space) {
        let (width, height) = self.replaced_size(id, space);
        let entry = self.at_mut(id);
        entry.w = width + entry.frame_width();
        entry.h = height + entry.frame_height();
    }

    fn natural_size(&self, id: BoxId) -> (Option<f32>, Option<f32>, Option<f32>) {
        let entry = self.at(id);
        let natural = match &entry.kind {
            Kind::Image(url) => self.images.natural_size(url),
            _ => None,
        };
        let hinted = match &entry.style.get_position().aspect_ratio.ratio {
            PreferredRatio::Ratio(ratio) if ratio.1.0 > 0.0 => Some(ratio.0.0 / ratio.1.0),
            _ => None,
        };
        let ratio = natural.filter(|size| size.1 > 0.0).map(|size| size.0 / size.1).or(hinted);

        (natural.map(|size| size.0), natural.map(|size| size.1), ratio)
    }

    pub fn replaced_size(&mut self, id: BoxId, space: &Space) -> (f32, f32) {
        let style = self.at(id).style.clone();
        let entry = self.at(id);
        let (frame_width, frame_height) = (entry.frame_width(), entry.frame_height());
        let border_box = css::is_border_box(&style);
        let basis = Some(space.width).filter(|width| *width < f32::MAX);
        let position = style.get_position();
        let inner = |extent: Extent, frame: f32, available: Option<f32>| {
            let value = match extent {
                Extent::Stretch => available?,
                other => other.fixed()?,
            };

            Some((value - frame * border_box as u8 as f32).max(0.0))
        };
        let width = inner(css::size(&position.width, basis), frame_width, basis);
        let height = inner(css::size(&position.height, space.height), frame_height, space.height);
        let max_width = inner(css::max_size(&position.max_width, basis), frame_width, basis).unwrap_or(f32::MAX);
        let max_height = inner(css::max_size(&position.max_height, space.height), frame_height, None).unwrap_or(f32::MAX);
        let min_width = inner(css::size(&position.min_width, basis), frame_width, None).unwrap_or(0.0);
        let min_height = inner(css::size(&position.min_height, space.height), frame_height, None).unwrap_or(0.0);
        let (natural_width, natural_height, ratio) = self.natural_size(id);

        let is_fluid = matches!(&self.at(id).kind, Kind::Image(url) if self.images.has_only_ratio(url));
        let natural_width = match is_fluid {
            true => basis.map(|basis| (basis - frame_width).max(0.0)),
            false => natural_width,
        };
        let mut used_width = match (width, height, ratio) {
            (Some(width), _, _) => width,
            (None, Some(height), Some(ratio)) => height * ratio,
            _ => natural_width.unwrap_or(0.0),
        };
        used_width = used_width.min(max_width).max(min_width);
        let mut used_height = match (height, ratio) {
            (Some(height), _) => height,
            (None, Some(ratio)) if ratio > 0.0 => used_width / ratio,
            _ => natural_height.unwrap_or(0.0),
        };
        if used_height > max_height {
            used_height = max_height;
            if let (None, Some(ratio)) = (width, ratio) {
                used_width = (used_height * ratio).max(min_width);
            }
        }

        (used_width, used_height.max(min_height))
    }

    fn column_gap(&self, id: BoxId) -> f32 {
        match &self.at(id).style.get_position().column_gap {
            GenericLengthPercentageOrNormal::LengthPercentage(gap) => css::resolve(&gap.0, 0.0),
            _ => self.at(id).style.get_font().font_size.used_size().px(),
        }
    }

    fn column_count(&self, id: BoxId, width: f32) -> usize {
        let entry = self.at(id);
        if entry.kind != Kind::Block || entry.generated {
            return 1;
        }

        let column = entry.style.get_column();
        let count = match column.column_count {
            ColumnCount::Integer(count) => Some(count.0 as usize),
            ColumnCount::Auto => None,
        };
        let by_width = column.column_width.non_auto().map(|wanted| {
            let gap = self.column_gap(id);

            (((width + gap) / (wanted.0.px() + gap)).floor() as usize).max(1)
        });

        match (count, by_width) {
            (Some(count), Some(fitting)) => count.min(fitting).max(1),
            (Some(count), None) => count.max(1),
            (None, Some(fitting)) => fitting,
            (None, None) => 1,
        }
    }

    fn layout_columns(&mut self, id: BoxId, space: &Space, columns: usize) -> f32 {
        let gap = self.column_gap(id);
        let width = (space.width - gap * (columns - 1) as f32) / columns as f32;
        let narrow = Space { width, ..space.clone() };
        let total = self.layout_flow(id, &narrow, &mut Floats::default());

        let mut list = id;
        while let [only] = self.at(list).children[..] {
            if self.at(only).inline_children || self.at(only).kind != Kind::Block {
                break;
            }

            list = only;
        }

        let items: Vec<BoxId> =
            self.at(list).children.iter().copied().filter(|child| self.at(*child).level == Level::Block).collect();
        let Some(first) = items.first() else {
            return total;
        };

        let start = self.at(*first).y;
        let used = items.last().map_or(0.0, |last| self.at(*last).y + self.at(*last).h) - start;
        let tallest = items.iter().map(|item| self.at(*item).h).fold(0.0, f32::max);
        let mut target = (used / columns as f32).max(tallest);
        while self.columns_needed(&items, target) > columns {
            target += 8.0;
        }

        let mut column = 0;
        let mut column_top = start;
        let mut deepest = 0f32;
        for item in items {
            let (y, h) = (self.at(item).y, self.at(item).h);
            if y + h - column_top > target + 0.5 && y > column_top {
                column += 1;
                column_top = y;
            }

            let entry = self.at_mut(item);
            entry.x += column as f32 * (width + gap);
            entry.y = start + y - column_top;
            deepest = deepest.max(entry.y + h - start);
        }

        let saved = used - deepest;
        let mut current = list;
        while current != id {
            self.at_mut(current).h -= saved;
            current = self.at(current).parent.unwrap_or(id);
        }

        total - saved
    }

    fn columns_needed(&self, items: &[BoxId], target: f32) -> usize {
        let mut count = 1;
        let mut top = items.first().map_or(0.0, |item| self.at(*item).y);
        for item in items {
            let entry = self.at(*item);
            if entry.y + entry.h - top > target + 0.5 && entry.y > top {
                count += 1;
                top = entry.y;
            }
        }

        count
    }
}

pub fn is_collapsed(style: &ComputedValues) -> bool {
    style.get_inherited_table().border_collapse == style::computed_values::border_collapse::T::Collapse
}

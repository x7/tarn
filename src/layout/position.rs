use style::properties::ComputedValues;
use style::values::specified::box_::PositionProperty;

use crate::canvas::Rect;

use super::block::{Floats, Space};
use super::css::{self, solid_margins};
use super::inline::{Frag, font_metrics};
use super::{BOTTOM, BoxId, Bullet, Engine, Kind, LEFT, Level, RIGHT, TOP};

pub fn is_fixed(style: &ComputedValues) -> bool {
    style.get_box().position == PositionProperty::Fixed
}

pub fn holds_absolute(style: &ComputedValues) -> bool {
    css::is_positioned(style) || crate::effects::moves(style) || !style.get_effects().filter.0.is_empty()
}

impl Engine<'_> {
    pub fn finish(&mut self, root: BoxId) {
        self.settle(root);
        self.measure_overflow(root);
    }

    pub fn relayout_inline(&mut self, id: BoxId) {
        let content = self.at(id).content_rect();
        let space =
            Space { width: content.w, height: Some(content.h), left: content.x, top: content.y, ..Space::default() };
        self.at_mut(id).inline = None;
        self.layout_inline(id, &space, &mut Floats::default());
        if let Some(inline) = &mut self.at_mut(id).inline {
            inline.finish();
        }

        self.measure_overflow(id);
    }

    fn settle(&mut self, id: BoxId) {
        if self.at(id).style.get_box().position == PositionProperty::Relative && !self.at(id).is_anonymous() {
            self.offset_relative(id);
        }

        if self.at(id).level == Level::Out {
            match self.at(id).kind {
                Kind::Marker(bullet) => self.place_marker(id, bullet),
                _ => self.place_absolute(id),
            }
        }

        if let Some(inline) = &mut self.at_mut(id).inline {
            inline.finish();
        }

        for index in 0..self.at(id).children.len() {
            self.settle(self.at(id).children[index]);
        }
    }

    fn offset_relative(&mut self, id: BoxId) {
        let (width, height) = match self.at(id).origin {
            Some(origin) => {
                let content = self.at(origin).content_rect();

                (content.w, content.h)
            }
            None => (self.viewport.width, self.viewport.height),
        };
        let inset = css::insets(&self.at(id).style, width, height);
        let dx = inset[LEFT].or(inset[RIGHT].map(|right| -right)).unwrap_or(0.0);
        let dy = inset[TOP].or(inset[BOTTOM].map(|bottom| -bottom)).unwrap_or(0.0);
        if dx == 0.0 && dy == 0.0 {
            return;
        }

        if self.at(id).kind == Kind::Inline {
            self.shift_inline(id, dx, dy);
            return;
        }

        let entry = self.at_mut(id);
        entry.x += dx;
        entry.y += dy;
    }

    fn shift_inline(&mut self, id: BoxId, dx: f32, dy: f32) {
        let mut members = vec![id];
        let mut next = 0;
        while next < members.len() {
            let entry = self.at_mut(members[next]);
            entry.x += dx;
            entry.y += dy;
            if next == 0 || entry.kind == Kind::Inline {
                members.extend(entry.children.iter().copied());
            }

            next += 1;
        }

        let Some(origin) = self.at(id).origin else {
            return;
        };

        let Some(mut inline) = self.at_mut(origin).inline.take() else {
            return;
        };

        for frag in &mut inline.frags {
            match frag {
                Frag::Text { run, x, y, .. } if members.contains(&inline.runs[*run as usize].owner) => {
                    *x += dx;
                    *y += dy;
                }
                Frag::Box { id, rect, .. } if members.contains(id) => *rect = rect.shift(dx, dy),
                _ => {}
            }
        }

        self.at_mut(origin).inline = Some(inline);
    }

    fn page_origin(&self, id: BoxId) -> (f32, f32) {
        let mut x = 0.0;
        let mut y = 0.0;
        let mut current = Some(id);
        while let Some(id) = current {
            let entry = self.at(id);
            x += entry.x;
            y += entry.y;
            current = entry.origin;
        }

        (x, y)
    }

    fn containing_block(&self, id: BoxId) -> Rect {
        let initial = Rect::new(0.0, 0.0, self.viewport.width, self.viewport.height);
        if is_fixed(&self.at(id).style) {
            return initial;
        }

        let mut parent = self.at(id).parent;
        while let Some(current) = parent {
            let entry = self.at(current);
            if holds_absolute(&entry.style) && !entry.is_anonymous() {
                let (x, y) = self.page_origin(current);

                return entry.padding_rect().shift(x, y);
            }

            parent = entry.parent;
        }

        initial
    }

    fn place_absolute(&mut self, id: BoxId) {
        let block = self.containing_block(id);
        let style = self.at(id).style.clone();
        let inset = css::insets(&style, block.w, block.h);
        let margin = css::margins(&style, block.w);
        let solid = solid_margins(&style, block.w);
        let position = style.get_position();
        let space = Space { width: block.w, height: Some(block.h), ..Space::default() };
        let (origin_x, origin_y) = self.at(id).origin.map_or((0.0, 0.0), |origin| self.page_origin(origin));
        let static_x = origin_x + self.at(id).x - block.x;
        let static_y = origin_y + self.at(id).y - block.y;
        let replaced = matches!(self.at(id).kind, Kind::Image(_) | Kind::Control);
        let auto_width = css::size(&position.width, Some(block.w)) == css::Extent::Auto;
        let auto_height = css::size(&position.height, Some(block.h)) == css::Extent::Auto;
        self.layout_block(id, &space, None);
        if !replaced {
            let used = inset[LEFT].unwrap_or(0.0) + inset[RIGHT].unwrap_or(0.0) + solid[LEFT] + solid[RIGHT];
            let available = match (inset[LEFT], inset[RIGHT]) {
                (None, None) => block.w - static_x.clamp(0.0, block.w) - solid[LEFT] - solid[RIGHT],
                _ => block.w - used,
            };
            let fills = auto_width && inset[LEFT].is_some() && inset[RIGHT].is_some() && self.at(id).kind != Kind::Table;
            let width = match fills {
                true => self.clamp_stretch(id, available, block.w),
                false => self.used_width(id, block.w, available),
            };
            let height = match (auto_height, inset[TOP], inset[BOTTOM]) {
                (true, Some(top), Some(bottom)) => Some((block.h - top - bottom - solid[TOP] - solid[BOTTOM]).max(0.0)),
                _ => None,
            };
            self.layout_sized(id, width, height, &space, None);
        }

        let (w, h) = (self.at(id).w, self.at(id).h);
        let (static_x, static_y) = match self.centered_in_flex(id) {
            Some((x, y)) => (static_x + x, static_y + y),
            None => (static_x, static_y),
        };
        let along = |start: Option<f32>, end: Option<f32>, first: usize, last: usize, size: f32, total: f32, fallback: f32| {
            let free = match (start, end) {
                (Some(start), Some(end)) => total - start - end - size,
                _ => 0.0,
            };
            let lead = match (margin[first], margin[last]) {
                (None, None) => (free / 2.0).max(0.0),
                (None, Some(after)) => (free - after).max(0.0),
                (Some(before), _) => before,
            };
            match (start, end) {
                (Some(start), _) => start + lead,
                (None, Some(end)) => total - end - size - solid[last],
                (None, None) => fallback + solid[first],
            }
        };
        let x = along(inset[LEFT], inset[RIGHT], LEFT, RIGHT, w, block.w, static_x);
        let y = along(inset[TOP], inset[BOTTOM], TOP, BOTTOM, h, block.h, static_y);
        let entry = self.at_mut(id);
        entry.x = block.x + x - origin_x;
        entry.y = block.y + y - origin_y;
    }

    fn centered_in_flex(&self, id: BoxId) -> Option<(f32, f32)> {
        use style::computed_values::flex_direction::T as FlexDirection;
        use style::values::specified::align::AlignFlags;

        let entry = self.at(id);
        let parent = self.at(entry.parent?);
        if parent.kind != Kind::Flex || entry.origin != entry.parent {
            return None;
        }

        let position = parent.style.get_position();
        let content = parent.content_rect();
        let justify = position.justify_content.primary().value() == AlignFlags::CENTER;
        let align = position.align_items.0.value() == AlignFlags::CENTER;
        let (across, down) = match matches!(position.flex_direction, FlexDirection::Row | FlexDirection::RowReverse) {
            true => (justify, align),
            false => (align, justify),
        };
        let offset = |centered: bool, free: f32| match centered {
            true => free / 2.0,
            false => 0.0,
        };

        Some((offset(across, content.w - entry.w), offset(down, content.h - entry.h)))
    }

    fn clamp_stretch(&mut self, id: BoxId, width: f32, basis: f32) -> f32 {
        let style = self.at(id).style.clone();
        let position = style.get_position();
        let max = css::max_size(&position.max_width, Some(basis));
        let min = css::size(&position.min_width, Some(basis));
        let max = self.extent_to_border_box(id, max, width).unwrap_or(f32::MAX);
        let min = self.extent_to_border_box(id, min, width).unwrap_or(0.0);

        width.min(max).max(min).max(0.0)
    }

    fn place_marker(&mut self, id: BoxId, bullet: Bullet) {
        let Some(item) = self.at(id).parent else {
            return;
        };

        let metrics = font_metrics(&self.at(id).style);
        let rtl = css::is_rtl(&self.at(item).style);
        let baseline = self.first_baseline(item).unwrap_or(self.at(item).content_top() + metrics.ascent);
        let (width, top) = match bullet {
            Bullet::Text => {
                self.layout_block(id, &Space { width: 10_000.0, ..Space::default() }, None);
                let own = self.first_baseline(id).unwrap_or(self.at(id).h);

                (self.at(id).w, baseline - own)
            }
            _ => {
                let size = ((metrics.ascent * 2.0 / 3.0 + 1.0) / 2.0).round();
                let entry = self.at_mut(id);
                entry.w = size;
                entry.h = size;

                (size + 8.0, baseline - (metrics.x_height + size) / 2.0)
            }
        };
        let x = match rtl {
            true => self.at(item).w + width - self.at(id).w,
            false => -width,
        };
        self.place(id, item, x, top);
    }

    pub fn measure_overflow(&mut self, id: BoxId) {
        self.measure(id);
    }

    fn measure(&mut self, id: BoxId) -> (Rect, Option<Rect>) {
        let mut kept = self.at(id).size();
        let mut loose: Option<Rect> = None;
        for index in 0..self.at(id).children.len() {
            let child = self.at(id).children[index];
            let (inside, outside) = self.measure(child);
            let entry = self.at(child);
            if is_fixed(&entry.style) || entry.origin.is_none() {
                continue;
            }

            let (dx, dy) = match entry.origin == Some(id) {
                true => (entry.x, entry.y),
                false => (entry.x - self.at(id).x, entry.y - self.at(id).y),
            };
            let motion = crate::effects::motion(entry);
            let shown = |rect: &Rect| crate::effects::map_rect(&motion, rect).shift(dx, dy);
            let escaped = match entry.level {
                Level::Out => Some(shown(&inside)),
                _ => {
                    kept = kept.union(&shown(&inside));
                    outside.as_ref().map(shown)
                }
            };
            loose = loose.into_iter().chain(escaped).reduce(|all, part| all.union(&part));
        }

        if let Some(inline) = &self.at(id).inline {
            for frag in &inline.frags {
                if let Frag::Text { x, y, w, run, .. } = frag {
                    let size = inline.runs[*run as usize].size;
                    kept = kept.union(&Rect::new(*x, y - size, *w, size * 1.3));
                }
            }
        }

        let holds = self.at(id).parent.is_none() || holds_absolute(&self.at(id).style) && !self.at(id).is_anonymous();
        if let Some(rect) = loose.take_if(|_| holds) {
            kept = kept.union(&rect);
        }

        let clips = self.clips(id);
        let entry = self.at_mut(id);
        entry.scrollable = (kept.right(), kept.bottom());
        entry.lets_out = loose.is_some();
        if clips {
            kept = entry.size();
        }

        entry.overflow = loose.map_or(kept, |loose| kept.union(&loose));

        (kept, loose)
    }
}

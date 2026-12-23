use std::ops::Range;

use style::computed_values::{background_attachment, background_clip, background_origin, object_fit};
use style::properties::ComputedValues;
use style::properties::style_structs::Background;
use style::values::computed::image::LineDirection;
use style::values::computed::{
    AngleOrPercentage, BorderStyle, Gradient as CssGradient, Image, LengthPercentage, NonNegativeLength,
    NonNegativeLengthPercentage, Position,
};
use style::values::generics::background::BackgroundSize;
use style::values::generics::image::{Circle, Ellipse, EndingShape, GradientFlags, GradientItem, ShapeExtent};
use style::values::generics::length::LengthPercentageOrAuto;
use style::values::specified::background::{BackgroundRepeat, BackgroundRepeatKeyword};
use style::values::specified::outline::OutlineStyle;
use style::values::specified::position::{HorizontalPositionKeyword, VerticalPositionKeyword};
use style::values::specified::text::TextDecorationLine;

use tiny_skia::Transform;

use crate::canvas::{Canvas, Color, Gradient, Layer, Radii, Rect, Spread};
use crate::dom::{Dom, NodeId};
use crate::fonts::OFFSET_STEPS;
use crate::images::ImageStore;
use crate::layout::{
    self, BOTTOM, BorderSide, BoxId, Bullet, Frag, InlineLayout, Kind, LEFT, Layout, LayoutBox, Level, RIGHT, TOP,
};
use crate::scene::{Group, Item, Part, Scene};
use crate::style::color_bytes;

const MOST_ZOOM: f32 = 3.0;
const MOST_PIXELS: f32 = 40_000_000.0;

pub struct Highlight {
    pub spans: Vec<(BoxId, Range<usize>)>,
    pub color: Color,
}

pub struct Painter<'a> {
    pub dom: &'a Dom,
    pub layout: &'a Layout,
    pub images: &'a ImageStore,
    pub scale: f32,
    pub origin: (f32, f32),
    pub highlights: &'a [Highlight],
    pub caret: Option<(NodeId, usize)>,
    pub films: &'a crate::films::Films,
    pub frames: &'a crate::frames::Frames,
    pub is_clear: bool,
    pub hover: Option<NodeId>,
}

fn has_background_image(style: &ComputedValues) -> bool {
    style.get_background().background_image.0.iter().any(|image| !matches!(image, Image::None))
}

fn is_light(color: Color) -> bool {
    color[0] as u32 * 3 + color[1] as u32 * 6 + color[2] as u32 > 1500
}

fn shade(color: Color, darker: bool) -> Color {
    let change = |value: u8| match darker {
        true => (value as f32 * 0.6) as u8,
        false => value.saturating_add(((255 - value) as f32 * 0.35) as u8),
    };

    [change(color[0]), change(color[1]), change(color[2]), color[3]]
}

impl Painter<'_> {
    pub fn paint(&self, canvas: &mut Canvas, scene: &Scene, area: &Rect) {
        let backdrop = self.backdrop();
        canvas.with_clip(*area, |canvas| {
            if !self.is_clear {
                canvas.fill(area, [255; 4]);
            }

            if let Some(entry) = backdrop {
                let root = self.layout.get(self.layout.root);
                let page = Rect::new(root.x - scene.scroll().0, root.y - scene.scroll().1, root.w, root.h.max(1.0));
                canvas.fill(area, self.color(entry, &entry.style.get_background().background_color));
                self.layers(canvas, entry, page, Some(*area));
            }

            self.run(canvas, scene, 0..scene.items.len());
        });
    }

    fn run(&self, canvas: &mut Canvas, scene: &Scene, range: Range<usize>) {
        let mut next = range.start;
        while next < range.end {
            let item = &scene.items[next];
            next += 1;
            if let Part::Open(index) = item.part {
                let group = &scene.groups[index as usize];
                self.group(canvas, scene, item, group, next..group.end);
                next = group.end + 1;
                continue;
            }

            if item.alpha > 0.0 {
                self.item(canvas, scene, item);
            }
        }
    }

    fn rounds(&self, scene: &Scene, item: &Item) -> Vec<(Rect, Radii)> {
        let mut rounds = Vec::new();
        let mut next = item.round;
        while let Some(index) = next {
            let round = &scene.rounds[index as usize];
            let entry = self.layout.get(round.id);
            let sides = self.sides(entry, (true, true));
            let mut radii = self.radii(&entry.style, &entry.size());
            for (corner, radius) in radii.iter_mut().enumerate() {
                let width = sides[corner].width.max(sides[(corner + 3) % 4].width);
                *radius = (*radius - width * self.scale).max(0.0);
            }

            rounds.push((self.device(&round.rect).snapped(), radii));
            next = round.parent;
        }

        rounds
    }

    fn group(&self, canvas: &mut Canvas, scene: &Scene, item: &Item, group: &Group, range: Range<usize>) {
        if item.alpha <= 0.0 || group.bounds.is_empty() {
            return;
        }

        let clip = self.device(&item.clip).snapped();
        canvas.with_rounds(self.rounds(scene, item), |canvas| {
            canvas.with_clip(clip, |canvas| self.group_inside(canvas, scene, group, range));
        });
    }

    fn group_inside(&self, canvas: &mut Canvas, scene: &Scene, group: &Group, range: Range<usize>) {
        if !group.backdrop.is_empty() {
            self.frost(canvas, group);
        }

        let matrix = group.matrix.unwrap_or_default();
        let zoom = matrix.sx.hypot(matrix.ky).max(matrix.sy.hypot(matrix.kx)).clamp(0.5, MOST_ZOOM);
        let scale = self.scale * match group.matrix.is_some() { true => zoom, false => 1.0 };
        let mut shape = match group.matrix.is_some() {
            true => group.bounds.scaled(scale),
            false => self.device(&group.bounds).intersect(&canvas.clip.grow(crate::effects::reach(&group.filters) * scale)),
        };
        shape = Rect::new(shape.x.floor(), shape.y.floor(), shape.w.ceil() + 1.0, shape.h.ceil() + 1.0);
        if shape.w * shape.h > MOST_PIXELS {
            return;
        }

        let base = match group.matrix.is_some() {
            true => (0.0, 0.0),
            false => self.origin,
        };
        let mut layer = Layer::new(shape.w as usize, shape.h as usize);
        let inner = Painter { scale, origin: (base.0 - shape.x, base.1 - shape.y), ..*self };
        let mut surface = Canvas::new(&mut layer.pixels, layer.width, layer.height);
        inner.run(&mut surface, scene, range);
        if let Some((path, rule)) = crate::effects::clip_shape(self.layout.get(group.id), group.x, group.y) {
            layer.cut(&path, rule, Transform::from_row(scale, 0.0, 0.0, scale, inner.origin.0, inner.origin.1));
        }

        crate::effects::apply(&group.filters, &mut layer.pixels, layer.width, scale);
        canvas.alpha = group.alpha;
        match &group.back {
            Some(back) => {
                let target = self.device(&crate::effects::map_rect(&matrix, &group.bounds)).grow(1.0);
                let to_page = Transform::from_scale(1.0 / self.scale, 1.0 / self.scale).pre_translate(-self.origin.0, -self.origin.1);
                let to_layer = Transform::from_row(scale, 0.0, 0.0, scale, -shape.x, -shape.y);
                canvas.stamp_moved(&target, &layer, &to_layer.pre_concat(*back).pre_concat(to_page), group.blend);
            }
            None => canvas.stamp(&shape, &layer.pixels, group.blend),
        }

        canvas.alpha = 1.0;
    }

    fn frost(&self, canvas: &mut Canvas, group: &Group) {
        let entry = self.layout.get(group.id);
        let mut area = entry.size().shift(group.x, group.y);
        if let Some(matrix) = &group.matrix {
            area = crate::effects::map_rect(matrix, &area);
        }

        let device = self.device(&area).snapped();
        let seen = device.intersect(&canvas.clip);
        let sampled = seen.snapped();
        if seen.is_empty() || sampled.w * sampled.h > MOST_PIXELS {
            return;
        }

        let mut pixels = canvas.region(&sampled);
        crate::effects::apply(&group.backdrop, &mut pixels, sampled.w as usize, self.scale);
        let radii = self.radii(&entry.style, &area);
        canvas.with_rounds(vec![(device, radii)], |canvas| {
            canvas.with_clip(seen, |canvas| canvas.stamp(&sampled, &pixels, tiny_skia::BlendMode::SourceOver));
        });
    }

    fn backdrop(&self) -> Option<&LayoutBox> {
        let root = self.layout.get(self.layout.root);
        let has_background = |entry: &LayoutBox| {
            let color = self.color(entry, &entry.style.get_background().background_color);

            color[3] > 0 || has_background_image(&entry.style)
        };
        if has_background(root) {
            return Some(root);
        }

        let body = root.children.iter().map(|child| self.layout.get(*child)).find(|child| self.is_body(child))?;

        Some(body).filter(|body| has_background(body))
    }

    fn is_body(&self, entry: &LayoutBox) -> bool {
        entry.node.is_some_and(|node| self.dom.node(node).tag() == "body")
    }

    fn color(&self, entry: &LayoutBox, color: &style::values::computed::Color) -> Color {
        color_bytes(&color.resolve_to_absolute(&entry.style.get_inherited_text().color))
    }

    fn device(&self, rect: &Rect) -> Rect {
        rect.scaled(self.scale).shift(self.origin.0, self.origin.1)
    }

    fn item(&self, canvas: &mut Canvas, scene: &Scene, item: &Item) {
        let clip = self.device(&item.clip).snapped();
        let entry = self.layout.get(item.id);
        canvas.alpha = item.alpha;
        canvas.with_rounds(self.rounds(scene, item), |canvas| {
            canvas.with_clip(clip, |canvas| match item.part {
                Part::Frame => self.frame(canvas, entry, item.x, item.y),
                Part::Inline => self.inline(canvas, entry, item.x, item.y),
                Part::Edges => self.edges(canvas, entry, item.x, item.y),
                Part::Open(_) | Part::Close(_) => {}
            });
        });
        canvas.alpha = 1.0;
    }

    fn frame(&self, canvas: &mut Canvas, entry: &LayoutBox, x: f32, y: f32) {
        if layout::is_hidden(&entry.style) {
            return;
        }

        if let Kind::Marker(bullet) = &entry.kind {
            self.bullet(canvas, entry, *bullet, x, y);
            return;
        }

        let anonymous = entry.generated && entry.node.is_none();
        let is_canvas = entry.parent.is_none()
            || (self.is_body(entry) && self.backdrop().is_some_and(|other| std::ptr::eq(other, entry)));
        let (above, below) = entry.captions;
        let rect = Rect::new(x, y + above, entry.w, entry.h - above - below);
        if !anonymous {
            self.decorate(canvas, entry, &rect, is_canvas, (true, true));
        }

        match &entry.kind {
            Kind::Image(url) => self.image(canvas, entry, url, &entry.content_rect().shift(x, y)),
            Kind::Control => {
                self.control(canvas, entry, &rect);
                self.inner_page(canvas, entry, &entry.content_rect().shift(x, y));
            }
            _ => {}
        }

        self.film(canvas, entry, &entry.content_rect().shift(x, y));

        let is_select = entry.node.is_some_and(|node| self.dom.node(node).tag() == "select");
        if is_select && !entry.generated && !has_background_image(&entry.style) {
            self.select_arrow(canvas, entry, &rect);
        }
    }

    fn radii(&self, style: &ComputedValues, rect: &Rect) -> Radii {
        let border = style.get_border();
        let radius = |corner: &style::values::computed::BorderCornerRadius| {
            layout::resolve(&corner.0.width.0, rect.w).min(rect.w / 2.0).min(rect.h / 2.0) * self.scale
        };

        let own = [
            radius(&border.border_top_left_radius),
            radius(&border.border_top_right_radius),
            radius(&border.border_bottom_right_radius),
            radius(&border.border_bottom_left_radius),
        ];
        let native = native_radius(border.border_top_style).filter(|_| own == [0.0; 4]);

        native.map_or(own, |radius| [radius * self.scale; 4])
    }

    fn decorate(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: &Rect, is_canvas: bool, ends: (bool, bool)) {
        let style = &entry.style;
        let mut radii = self.radii(style, rect);
        if !ends.0 {
            radii[0] = 0.0;
            radii[3] = 0.0;
        }

        if !ends.1 {
            radii[1] = 0.0;
            radii[2] = 0.0;
        }

        let device = self.device(rect);
        for shadow in style.get_effects().box_shadow.0.iter().rev() {
            if shadow.inset || is_canvas {
                continue;
            }

            let base = &shadow.base;
            let spread = shadow.spread.px() * self.scale;
            let moved = device.shift(base.horizontal.px() * self.scale, base.vertical.px() * self.scale).grow(spread);
            canvas.shadow(&moved, radii, base.blur.0.px() * self.scale, self.color(entry, &base.color), &device);
        }

        let sides = self.sides(entry, ends);
        if !is_canvas {
            self.background(canvas, entry, rect, radii, &sides);
        }

        if entry.collapsed.is_none() {
            self.borders(canvas, entry, rect, radii, &sides);
        }

        self.outline(canvas, entry, rect, radii);
    }

    fn sides(&self, entry: &LayoutBox, ends: (bool, bool)) -> [BorderSide; 4] {
        if let Some(collapsed) = &entry.collapsed {
            return **collapsed;
        }

        let mut sides: [BorderSide; 4] = std::array::from_fn(|side| {
            let mut found = layout::border_side(&entry.style, side);
            if entry.kind != Kind::Inline {
                found.width = entry.border[side];
            }

            found
        });
        if !ends.0 {
            sides[LEFT].width = 0.0;
        }

        if !ends.1 {
            sides[RIGHT].width = 0.0;
        }

        sides
    }

    fn background(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: &Rect, radii: Radii, sides: &[BorderSide; 4]) {
        let svg = entry.style.get_svg();
        let background = entry.style.get_background();
        let color = self.color(entry, &background.background_color);
        let mask = svg.mask_image.0.iter().find_map(layout::image_url);
        if let Some(mask) = mask {
            self.masked_fill(canvas, entry, &mask, rect, color);
            return;
        }

        let clip = background.background_clip.0.first();
        let fill = match clip {
            Some(background_clip::single_value::T::PaddingBox) => {
                rect.inset(sides[TOP].width, sides[RIGHT].width, sides[BOTTOM].width, sides[LEFT].width)
            }
            Some(background_clip::single_value::T::ContentBox) => entry.content_rect().shift(rect.x, rect.y),
            _ => *rect,
        };
        canvas.fill_rounded(&self.device(&fill), radii, color);
        self.layers(canvas, entry, *rect, None);
    }

    fn masked_fill(&self, canvas: &mut Canvas, entry: &LayoutBox, url: &str, rect: &Rect, color: Color) {
        let svg = entry.style.get_svg();
        let natural = layout::ImageSizes::natural_size(self.images, url);
        let size = svg.mask_size.0.first().map_or((rect.w, rect.h), |size| tile_size(size, natural, rect));
        let along = |position: Option<&LengthPercentage>, free: f32| {
            position.map_or(0.0, |position| layout::resolve(position, free))
        };
        let x = rect.x + along(svg.mask_position_x.0.first(), rect.w - size.0);
        let y = rect.y + along(svg.mask_position_y.0.first(), rect.h - size.1);
        let target = self.device(&Rect::new(x, y, size.0, size.1)).snapped();
        let image = self.images.get(url, target.w as u32, target.h as u32);
        if let Some(image) = image {
            canvas.with_clip(self.device(rect).snapped(), |canvas| {
                canvas.tint(image.as_ref().as_ref(), target.x, target.y, color);
            });
        }
    }

    fn layers(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: Rect, cover: Option<Rect>) {
        let background = entry.style.get_background();
        let radii = self.radii(&entry.style, &rect);
        for (index, image) in background.background_image.0.iter().enumerate().rev() {
            if matches!(image, Image::None) {
                continue;
            }

            let origin = match pick(&background.background_origin.0, index) {
                Some(background_origin::single_value::T::BorderBox) => rect,
                Some(background_origin::single_value::T::ContentBox) => entry.content_rect().shift(rect.x, rect.y),
                _ => entry.padding_rect().shift(rect.x, rect.y),
            };
            let fixed = pick(&background.background_attachment.0, index)
                == Some(&background_attachment::single_value::T::Fixed);
            let origin = match (entry.kind == Kind::Inline || entry.w == 0.0, fixed) {
                (_, true) => Rect::new(0.0, 0.0, self.layout.viewport.width, self.layout.viewport.height),
                (true, _) => rect,
                _ => origin,
            };
            let painted = cover.unwrap_or_else(|| self.device(&rect).snapped());
            let is_round = cover.is_none() && radii.iter().any(|radius| *radius >= 0.5);
            let rounds = match is_round { true => vec![(painted, radii)], false => Vec::new() };
            canvas.with_rounds(rounds, |canvas| {
                canvas.with_clip(painted, |canvas| self.layer(canvas, entry, background, index, image, &origin, cover));
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn layer(
        &self,
        canvas: &mut Canvas,
        entry: &LayoutBox,
        background: &Background,
        index: usize,
        image: &Image,
        origin: &Rect,
        cover: Option<Rect>,
    ) {
        let url = layout::image_url(image);
        let natural = url.as_ref().and_then(|url| layout::ImageSizes::natural_size(self.images, url));
        if url.is_some() && natural.is_none() {
            if let Some(url) = url {
                self.images.get(&url, 1, 1);
            }

            return;
        }

        let size = pick(&background.background_size.0, index)
            .map_or((origin.w, origin.h), |size| tile_size(size, natural, origin));
        if size.0 < 0.5 || size.1 < 0.5 {
            return;
        }

        let along = |list: &[LengthPercentage], free: f32| pick(list, index).map_or(0.0, |at| layout::resolve(at, free));
        let x = origin.x + along(&background.background_position_x.0, origin.w - size.0);
        let y = origin.y + along(&background.background_position_y.0, origin.h - size.1);
        let tile = self.device(&Rect::new(x, y, size.0, size.1)).snapped();
        if tile.is_empty() {
            return;
        }

        let repeat = pick(&background.background_repeat.0, index);
        let bounds = cover.unwrap_or(canvas.clip).intersect(&canvas.clip);
        let (columns, rows) = tiles(&tile, &bounds, repeat);
        let picture = url.and_then(|url| self.images.get(&url, tile.w as u32, tile.h as u32));
        let gradient = match image {
            Image::Gradient(gradient) => self.gradient(entry, gradient, tile.w, tile.h),
            _ => None,
        };
        for row in rows {
            for column in columns.clone() {
                let spot = tile.shift(column as f32 * tile.w, row as f32 * tile.h);
                if let Some(picture) = &picture {
                    canvas.image(picture.as_ref().as_ref(), spot.x, spot.y, [0.0; 4]);
                }

                if let Some(gradient) = &gradient {
                    canvas.fill_gradient(&spot, gradient);
                }
            }
        }
    }

    fn gradient(&self, entry: &LayoutBox, gradient: &CssGradient, width: f32, height: f32) -> Option<Gradient> {
        let at = |position: &Position| {
            let across = layout::resolve(&position.horizontal, width / self.scale) * self.scale;

            (across, layout::resolve(&position.vertical, height / self.scale) * self.scale)
        };
        let along = |length: f32| {
            move |position: &LengthPercentage| layout::resolve(position, length / self.scale) * self.scale / length.max(0.01)
        };
        let (spread, stops, flags) = match gradient {
            CssGradient::Linear { direction, items, flags, .. } => {
                let (from, to) = line_ends(direction, width, height);
                let length = (to.0 - from.0).hypot(to.1 - from.1);

                (Spread::Line { from, to }, self.stops(entry, items, along(length)), flags)
            }
            CssGradient::Radial { shape, position, items, flags, .. } => {
                let center = at(position);
                let radii = oval_radii(shape, center, (width, height), self.scale);

                (Spread::Oval { center, radii }, self.stops(entry, items, along(radii.0)), flags)
            }
            CssGradient::Conic { angle, position, items, flags, .. } => {
                let turn = |position: &AngleOrPercentage| match position {
                    AngleOrPercentage::Percentage(part) => part.0,
                    AngleOrPercentage::Angle(angle) => angle.degrees() / 360.0,
                };

                (Spread::Sweep { center: at(position), angle: angle.radians() }, self.stops(entry, items, turn), flags)
            }
        };

        Some(Gradient { spread, repeating: flags.contains(GradientFlags::REPEATING), stops: stops? })
    }

    fn stops<T>(
        &self,
        entry: &LayoutBox,
        items: &[GradientItem<style::values::computed::Color, T>],
        place: impl Fn(&T) -> f32,
    ) -> Option<Vec<(f32, Color)>> {
        let mut stops: Vec<(Option<f32>, Color)> = items
            .iter()
            .filter_map(|item| match item {
                GradientItem::SimpleColorStop(color) => Some((None, self.color(entry, color))),
                GradientItem::ComplexColorStop { color, position } => Some((Some(place(position)), self.color(entry, color))),
                GradientItem::InterpolationHint(_) => None,
            })
            .collect();
        let last = stops.len().checked_sub(1)?;
        stops[0].0.get_or_insert(0.0);
        stops[last].0.get_or_insert(1.0);
        let known: Vec<usize> = (0..stops.len()).filter(|index| stops[*index].0.is_some()).collect();
        for pair in known.windows(2) {
            let (start, end) = (stops[pair[0]].0?, stops[pair[1]].0?);
            for index in pair[0] + 1..pair[1] {
                let ratio = (index - pair[0]) as f32 / (pair[1] - pair[0]) as f32;
                stops[index].0 = Some(start + (end - start) * ratio);
            }
        }

        let mut highest = f32::MIN;
        let settle = |(at, color): (Option<f32>, Color)| {
            highest = highest.max(at.unwrap_or(0.0));

            (highest, color)
        };

        Some(stops.into_iter().map(settle).collect())
    }

    fn edges(&self, canvas: &mut Canvas, entry: &LayoutBox, x: f32, y: f32) {
        let Some(sides) = entry.collapsed.as_ref().filter(|_| !layout::is_hidden(&entry.style)) else {
            return;
        };

        let half = |side: usize| sides[side].width / 2.0;
        let rect = Rect::new(x, y, entry.w, entry.h).inset(-half(TOP), -half(RIGHT), -half(BOTTOM), -half(LEFT));
        self.borders(canvas, entry, &rect, [0.0; 4], sides);
    }

    fn borders(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: &Rect, radii: Radii, sides: &[BorderSide; 4]) {
        let width = |side: usize| match sides[side].visible && sides[side].width > 0.0 {
            true => (sides[side].width * self.scale).round().max(1.0),
            false => 0.0,
        };
        let widths = [width(TOP), width(RIGHT), width(BOTTOM), width(LEFT)];
        if widths.iter().all(|width| *width == 0.0) {
            return;
        }

        let outer = self.device(rect).snapped();
        let inner = outer.inset(widths[TOP], widths[RIGHT], widths[BOTTOM], widths[LEFT]);
        let border = entry.style.get_border();
        let styles =
            [border.border_top_style, border.border_right_style, border.border_bottom_style, border.border_left_style];
        let is_thin = |side: usize| widths[side] <= self.scale.ceil() && matches!(styles[side], BorderStyle::Inset | BorderStyle::Outset);
        let is_plain = |side: usize| widths[side] == 0.0 || is_thin(side) || matches!(styles[side], BorderStyle::Solid);
        let plain = entry.collapsed.is_some() || (0..4).all(is_plain);
        if plain && radii.iter().any(|radius| *radius >= 0.5) {
            let inner_radii = std::array::from_fn(|corner| {
                let beside = [(TOP, LEFT), (TOP, RIGHT), (BOTTOM, RIGHT), (BOTTOM, LEFT)][corner];

                (radii[corner] - widths[beside.0].max(widths[beside.1])).max(0.0)
            });
            canvas.ring(&outer, radii, &inner, inner_radii, std::array::from_fn(|side| sides[side].color));
            return;
        }

        let strips = [
            Rect::new(outer.x, outer.y, outer.w, widths[TOP]),
            Rect::new(inner.right(), inner.y, widths[RIGHT], inner.h),
            Rect::new(outer.x, inner.bottom(), outer.w, widths[BOTTOM]),
            Rect::new(outer.x, inner.y, widths[LEFT], inner.h),
        ];
        let triangle = inner.is_empty() && widths.iter().filter(|width| **width > 1.0).count() >= 2;
        if triangle {
            canvas.ring(&outer, [0.0; 4], &inner, [0.0; 4], std::array::from_fn(|side| sides[side].color));
            return;
        }

        for side in 0..4 {
            let color = match (styles[side], side) {
                (BorderStyle::Inset, TOP | LEFT) | (BorderStyle::Outset, BOTTOM | RIGHT) => shade(sides[side].color, true),
                (BorderStyle::Inset, _) => shade(sides[side].color, false),
                _ => sides[side].color,
            };
            let color = match is_thin(side) { true => sides[side].color, false => color };
            let style = match entry.collapsed.is_some() || is_thin(side) {
                true => BorderStyle::Solid,
                false => styles[side],
            };
            draw_line(canvas, &strips[side], style, color, widths[side]);
        }
    }

    fn outline(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: &Rect, radii: Radii) {
        let outline = entry.style.get_outline();
        let hidden = match outline.outline_style {
            OutlineStyle::Auto => false,
            OutlineStyle::BorderStyle(style) => style.none_or_hidden(),
        };
        let width = outline.outline_width.0.to_f32_px();
        if hidden || width <= 0.0 {
            return;
        }

        let offset = outline.outline_offset.to_f32_px();
        let inner = self.device(&rect.grow(offset));
        let thickness = (width * self.scale).round().max(1.0);
        let grown = |amount: f32| radii.map(|radius| (radius + amount) * (radius > 0.0) as u8 as f32);
        let color = self.color(entry, &outline.outline_color);
        canvas.ring(&inner.grow(thickness), grown(thickness), &inner, grown(0.0), [color; 4]);
    }

    fn image(&self, canvas: &mut Canvas, entry: &LayoutBox, url: &str, area: &Rect) {
        let natural = layout::ImageSizes::natural_size(self.images, url);
        let mut target = *area;
        let fit = entry.style.get_position().object_fit;
        if let Some((width, height)) = natural.filter(|_| fit != object_fit::T::Fill) {
            let contain = (area.w / width).min(area.h / height);
            let ratio = match fit {
                object_fit::T::Contain => contain,
                object_fit::T::Cover => (area.w / width).max(area.h / height),
                object_fit::T::ScaleDown => contain.min(1.0),
                _ => 1.0,
            };
            let position = &entry.style.get_position().object_position;
            let (w, h) = (width * ratio, height * ratio);
            let x = area.x + layout::resolve(&position.horizontal, area.w - w);
            let y = area.y + layout::resolve(&position.vertical, area.h - h);
            target = Rect::new(x, y, w, h);
        }

        let device = self.device(&target).snapped();
        let radii = self.radii(&entry.style, area);
        let Some(picture) = self.images.get(url, device.w as u32, device.h as u32) else {
            return;
        };

        canvas.with_clip(self.device(area).snapped(), |canvas| {
            canvas.image(picture.as_ref().as_ref(), device.x, device.y, radii);
        });
    }

    fn film(&self, canvas: &mut Canvas, entry: &LayoutBox, area: &Rect) {
        let Some(node) = entry.node.filter(|_| !self.films.list.is_empty()) else {
            return;
        };

        if let Some(element) = self.dom.element(node) {
            self.films.paint(canvas, node, element, &self.device(area).snapped(), self.scale, self.hover == Some(node));
        }
    }

    fn inner_page(&self, canvas: &mut Canvas, entry: &LayoutBox, area: &Rect) {
        if let Some(node) = entry.node {
            self.frames.paint(canvas, node, &self.device(area).snapped());
        }
    }

    fn control(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: &Rect) {
        let Some(element) = entry.node.and_then(|node| self.dom.element(node)) else {
            return;
        };

        let checked = element.is_checkable() && element.state.contains(stylo_dom::ElementState::CHECKED);
        if !checked {
            return;
        }

        let accent = [59, 120, 196, 255];
        let device = self.device(rect).snapped();
        if element.input_type() == "radio" {
            let radius = device.w / 2.0;
            canvas.ring(&device, [radius; 4], &device.grow(-1.0), [radius - 1.0; 4], [accent; 4]);
            let dot = device.grow(-(device.w * 0.25).round());
            canvas.fill_rounded(&dot, [dot.w / 2.0; 4], accent);
            return;
        }

        canvas.fill_rounded(&device, [2.0 * self.scale; 4], accent);
        let unit = device.w / 13.0;
        for step in 0..14 {
            let along = step as f32;
            let (x, y) = match along < 5.0 {
                true => (3.0 + along * 0.5, 6.5 + along * 0.5),
                false => (5.5 + (along - 5.0) * 0.5, 9.0 - (along - 5.0) * 0.6),
            };
            let dot = Rect::new(device.x + x * unit, device.y + y * unit - unit, 1.6 * unit, 1.6 * unit);
            canvas.fill_rounded(&dot, [0.8 * unit; 4], [255; 4]);
        }
    }

    fn select_arrow(&self, canvas: &mut Canvas, entry: &LayoutBox, rect: &Rect) {
        let color = color_bytes(&entry.style.get_inherited_text().color);
        let device = self.device(rect);
        let size = (4.0 * self.scale).round();
        let x = device.right() - 11.0 * self.scale;
        let y = (device.y + device.h / 2.0 - size / 2.0).round();
        for row in 0..size as i32 {
            let inset = row as f32;
            canvas.fill(&Rect::new((x - size + inset).round(), y + inset, (size - inset) * 2.0, 1.0), color);
        }
    }

    fn bullet(&self, canvas: &mut Canvas, entry: &LayoutBox, bullet: Bullet, x: f32, y: f32) {
        let color = color_bytes(&entry.style.get_inherited_text().color);
        let rect = self.device(&Rect::new(x, y, entry.w, entry.h)).snapped();
        let radius = [rect.w / 2.0; 4];
        match bullet {
            Bullet::Disc => canvas.fill_rounded(&rect, radius, color),
            Bullet::Circle => {
                let width = self.scale.round().max(1.0);
                canvas.ring(&rect, radius, &rect.grow(-width), [rect.w / 2.0 - width; 4], [color; 4]);
            }
            Bullet::Square => canvas.fill(&rect, color),
            Bullet::Text => {}
        }
    }

    fn inline(&self, canvas: &mut Canvas, entry: &LayoutBox, x: f32, y: f32) {
        let Some(inline) = &entry.inline else {
            return;
        };

        let id = self.layout.boxes.element_offset(entry).unwrap_or(0) as BoxId;
        for line in &inline.lines {
            let area = self.device(&Rect::new(x - 1000.0, y + line.y, entry.w + 2000.0, line.h)).grow(40.0 * self.scale);
            if !area.intersects(&canvas.clip) {
                continue;
            }

            for frag in &inline.frags[line.frags.start as usize..line.frags.end as usize] {
                match frag {
                    Frag::Box { id, rect, first, last } => {
                        let owner = self.layout.get(*id);
                        if !layout::is_hidden(&owner.style) {
                            self.decorate(canvas, owner, &rect.shift(x, y), false, (*first, *last));
                        }
                    }
                    Frag::Text { .. } => self.text(canvas, id, inline, frag, x, y),
                    Frag::Atomic => {}
                }
            }
        }

        self.caret(canvas, entry, inline, x, y);
    }

    fn text(&self, canvas: &mut Canvas, id: BoxId, inline: &InlineLayout, frag: &Frag, x: f32, y: f32) {
        let Frag::Text { run, first, last, x: left, y: baseline, w } = *frag else {
            return;
        };

        let range = inline.text_of(run, first, last);
        let run = &inline.runs[run as usize];
        let owner = self.layout.get(run.owner);
        if layout::is_hidden(&owner.style) || canvas.alpha <= 0.0 {
            return;
        }

        let glyphs = inline.glyphs_of(first, last);
        for highlight in self.highlights {
            let spans = highlight.spans.iter().filter(|(owner, span)| {
                *owner == id && span.start < range.end && span.end > range.start
            });
            for (_, span) in spans {
                let mut pen = left;
                let mut bounds: Option<(f32, f32)> = None;
                for glyph in glyphs {
                    let at = run.text.start as usize + glyph.cluster as usize;
                    if span.contains(&at) {
                        let start = bounds.map_or(pen, |bounds| bounds.0);
                        bounds = Some((start, pen + glyph.advance()));
                    }

                    pen += glyph.advance();
                }

                let (start, end) = bounds.unwrap_or((0.0, 0.0));
                let area = Rect::new(x + start, y + baseline - run.size * 0.95, end - start, run.size * 1.25);
                canvas.fill(&self.device(&area), highlight.color);
            }
        }

        let color = self.text_color(owner);
        let mut pen = (x + left) * self.scale + self.origin.0;
        let line = ((y + baseline) * self.scale + self.origin.1).round();
        self.decorations(canvas, run.owner, x + left, line, w, true);
        for glyph in glyphs {
            let dx = glyph.dx as f32 / OFFSET_STEPS;
            let dy = glyph.dy as f32 / OFFSET_STEPS;
            canvas.glyph(run.face, run.size * self.scale, glyph.id, pen + dx * self.scale, line - dy * self.scale, color);
            pen += glyph.advance() * self.scale;
        }

        self.decorations(canvas, run.owner, x + left, line, w, false);
    }

    fn text_color(&self, owner: &LayoutBox) -> Color {
        let color = color_bytes(&owner.style.get_inherited_text().color);
        let element = owner.node.and_then(|node| self.dom.element(node));
        let is_placeholder =
            element.is_some_and(|element| element.is_text_field() && element.field_value().is_empty()) && owner.generated;

        match is_placeholder {
            true => [color[0], color[1], color[2], color[3] / 2],
            false => color,
        }
    }

    fn decorations(&self, canvas: &mut Canvas, owner: BoxId, x: f32, baseline: f32, width: f32, below_text: bool) {
        let mut current = Some(owner);
        while let Some(id) = current {
            let entry = self.layout.get(id);
            let text = entry.style.get_text();
            let line = text.text_decoration_line;
            let repeated = matches!(entry.kind, Kind::Text(_));
            let wanted = match below_text {
                true => TextDecorationLine::UNDERLINE | TextDecorationLine::OVERLINE,
                false => TextDecorationLine::LINE_THROUGH,
            };
            if !repeated && line.intersects(wanted) {
                self.decoration(canvas, entry, x, baseline, width, line & wanted);
            }

            let stops = entry.level.is_float()
                || entry.level == Level::Out
                || (entry.level == Level::Inline && !matches!(entry.kind, Kind::Inline | Kind::Text(_)));
            if stops {
                return;
            }

            current = entry.parent;
        }
    }

    fn decoration(
        &self,
        canvas: &mut Canvas,
        entry: &LayoutBox,
        x: f32,
        baseline: f32,
        width: f32,
        line: TextDecorationLine,
    ) {
        use style::computed_values::text_decoration_style::T as LineStyle;

        let text = entry.style.get_text();
        let metrics = layout::font_metrics(&entry.style);
        let color = self.color(entry, &text.text_decoration_color);
        let thickness = (metrics.underline_size * self.scale).round().max(1.0);
        let offset = match line {
            line if line.contains(TextDecorationLine::UNDERLINE) => (metrics.underline_offset * self.scale).max(1.0),
            line if line.contains(TextDecorationLine::OVERLINE) => -metrics.ascent * self.scale,
            _ => -metrics.x_height * self.scale * 0.55,
        };
        let left = x * self.scale + self.origin.0;
        let strip = Rect::new(left, (baseline + offset).round(), width * self.scale, thickness);
        let style = match text.text_decoration_style {
            LineStyle::Dotted => BorderStyle::Dotted,
            LineStyle::Dashed => BorderStyle::Dashed,
            _ => BorderStyle::Solid,
        };
        draw_line(canvas, &strip, style, color, thickness);
    }

    fn caret(&self, canvas: &mut Canvas, entry: &LayoutBox, inline: &InlineLayout, x: f32, y: f32) {
        let Some((node, offset)) = self.caret else {
            return;
        };

        if entry.node != Some(node) {
            return;
        }

        let (left, line) = caret_spot(inline, offset);
        let size = inline.runs.first().map_or(entry.style.get_font().font_size.used_size().px(), |run| run.size);
        let color = color_bytes(&entry.style.get_inherited_text().color);
        let height = size * 1.2;
        let top = y + line.0 + (line.1 - height) / 2.0;
        let area = self.device(&Rect::new(x + left, top, 1.0, height)).snapped();
        let solid = match is_light(color) {
            true => [255, 255, 255, 255],
            false => [0, 0, 0, 255],
        };
        canvas.fill(&Rect { w: self.scale.round().max(1.0), ..area }, solid);
    }
}

pub fn caret_spot(inline: &InlineLayout, offset: usize) -> (f32, (f32, f32)) {
    let mut spot = (0.0, inline.lines.first().map_or((0.0, 0.0), |line| (line.y, line.h)));
    for line in &inline.lines {
        for frag in &inline.frags[line.frags.start as usize..line.frags.end as usize] {
            let Frag::Text { run, first, last, x, .. } = *frag else {
                continue;
            };

            let start = inline.runs[run as usize].text.start as usize;
            let mut pen = x;
            for glyph in inline.glyphs_of(first, last) {
                if start + glyph.cluster as usize >= offset {
                    break;
                }

                pen += glyph.advance();
            }

            if inline.text_of(run, first, last).start <= offset {
                spot = (pen, (line.y, line.h));
            }
        }
    }

    spot
}

fn draw_line(canvas: &mut Canvas, strip: &Rect, style: BorderStyle, color: Color, width: f32) {
    if strip.is_empty() || style.none_or_hidden() {
        return;
    }

    let horizontal = strip.w >= strip.h;
    let unit = match style {
        BorderStyle::Dotted => width,
        BorderStyle::Dashed => (width * 3.0).max(3.0),
        BorderStyle::Double if width >= 3.0 => {
            let part = (width / 3.0).round();
            let (first, second) = match horizontal {
                true => (Rect { h: part, ..*strip }, Rect { y: strip.bottom() - part, h: part, ..*strip }),
                false => (Rect { w: part, ..*strip }, Rect { x: strip.right() - part, w: part, ..*strip }),
            };
            canvas.fill(&first, color);
            canvas.fill(&second, color);
            return;
        }
        _ => {
            canvas.fill(strip, color);
            return;
        }
    };
    let length = strip.w.max(strip.h);
    let mut at = 0.0;
    while at < length {
        let size = unit.min(length - at);
        let dash = match horizontal {
            true => Rect::new(strip.x + at, strip.y, size, strip.h),
            false => Rect::new(strip.x, strip.y + at, strip.w, size),
        };
        canvas.fill(&dash, color);
        at += unit * 2.0;
    }
}

fn pick<T>(list: &[T], index: usize) -> Option<&T> {
    match list.is_empty() {
        true => None,
        false => list.get(index % list.len()),
    }
}

fn tile_size(
    size: &BackgroundSize<style::values::computed::NonNegativeLengthPercentage>,
    natural: Option<(f32, f32)>,
    area: &Rect,
) -> (f32, f32) {
    let (width, height) = natural.unwrap_or((area.w, area.h));
    match size {
        BackgroundSize::Cover | BackgroundSize::Contain => {
            let (across, down) = (area.w / width.max(0.01), area.h / height.max(0.01));
            let ratio = match size {
                BackgroundSize::Cover => across.max(down),
                _ => across.min(down),
            };

            (width * ratio, height * ratio)
        }
        BackgroundSize::ExplicitSize { width: wanted_width, height: wanted_height } => {
            let side = |value: &LengthPercentageOrAuto<style::values::computed::NonNegativeLengthPercentage>, basis| {
                value.non_auto().map(|value| layout::resolve(&value.0, basis))
            };
            let ratio = width / height.max(0.01);
            match (side(wanted_width, area.w), side(wanted_height, area.h)) {
                (Some(w), Some(h)) => (w, h),
                (Some(w), None) if natural.is_some() => (w, w / ratio),
                (None, Some(h)) if natural.is_some() => (h * ratio, h),
                (Some(w), None) => (w, area.h),
                (None, Some(h)) => (area.w, h),
                (None, None) => (width, height),
            }
        }
    }
}

fn tiles(tile: &Rect, bounds: &Rect, repeat: Option<&BackgroundRepeat>) -> (Range<i32>, Range<i32>) {
    let span = |mode: Option<&BackgroundRepeatKeyword>, start: f32, size: f32, from: f32, to: f32| match mode {
        Some(BackgroundRepeatKeyword::NoRepeat) => 0..1,
        _ => ((from - start) / size).floor() as i32..((to - start) / size).ceil() as i32,
    };

    (
        span(repeat.map(|repeat| &repeat.0), tile.x, tile.w, bounds.x, bounds.right()),
        span(repeat.map(|repeat| &repeat.1), tile.y, tile.h, bounds.y, bounds.bottom()),
    )
}

fn oval_radii(
    shape: &EndingShape<NonNegativeLength, NonNegativeLengthPercentage>,
    center: (f32, f32),
    size: (f32, f32),
    scale: f32,
) -> (f32, f32) {
    let (left, right) = (center.0.abs(), (size.0 - center.0).abs());
    let (top, bottom) = (center.1.abs(), (size.1 - center.1).abs());
    let near = (left.min(right), top.min(bottom));
    let far = (left.max(right), top.max(bottom));
    let root = std::f32::consts::SQRT_2;
    match shape {
        EndingShape::Circle(Circle::Radius(radius)) => (radius.0.px() * scale, radius.0.px() * scale),
        EndingShape::Ellipse(Ellipse::Radii(x, y)) => {
            (layout::resolve(&x.0, size.0 / scale) * scale, layout::resolve(&y.0, size.1 / scale) * scale)
        }
        EndingShape::Circle(Circle::Extent(extent)) => {
            let radius = match extent {
                ShapeExtent::ClosestSide | ShapeExtent::Contain => near.0.min(near.1),
                ShapeExtent::FarthestSide => far.0.max(far.1),
                ShapeExtent::ClosestCorner => near.0.hypot(near.1),
                ShapeExtent::FarthestCorner | ShapeExtent::Cover => far.0.hypot(far.1),
            };

            (radius, radius)
        }
        EndingShape::Ellipse(Ellipse::Extent(extent)) => match extent {
            ShapeExtent::ClosestSide | ShapeExtent::Contain => near,
            ShapeExtent::FarthestSide => far,
            ShapeExtent::ClosestCorner => (near.0 * root, near.1 * root),
            ShapeExtent::FarthestCorner | ShapeExtent::Cover => (far.0 * root, far.1 * root),
        },
    }
}

fn line_ends(direction: &LineDirection, width: f32, height: f32) -> ((f32, f32), (f32, f32)) {
    let angle = match direction {
        LineDirection::Angle(angle) => angle.radians(),
        LineDirection::Vertical(VerticalPositionKeyword::Top) => 0.0,
        LineDirection::Vertical(VerticalPositionKeyword::Bottom) => std::f32::consts::PI,
        LineDirection::Horizontal(HorizontalPositionKeyword::Right) => std::f32::consts::FRAC_PI_2,
        LineDirection::Horizontal(HorizontalPositionKeyword::Left) => -std::f32::consts::FRAC_PI_2,
        LineDirection::Corner(side, end) => {
            let x = match side {
                HorizontalPositionKeyword::Right => height,
                HorizontalPositionKeyword::Left => -height,
            };
            let y = match end {
                VerticalPositionKeyword::Bottom => width,
                VerticalPositionKeyword::Top => -width,
            };

            x.atan2(-y)
        }
    };
    let (sin, cos) = angle.sin_cos();
    let half = (width * sin.abs() + height * cos.abs()) / 2.0;
    let (x, y) = (width / 2.0, height / 2.0);

    ((x - sin * half, y + cos * half), (x + sin * half, y - cos * half))
}

fn native_radius(border: BorderStyle) -> Option<f32> {
    match border {
        BorderStyle::Outset => Some(3.0),
        BorderStyle::Inset => Some(2.0),
        _ => None,
    }
}

use style::properties::ComputedValues;
use style::values::computed::basic_shape::{BasicShape, ClipPath, ShapeRadius};
use style::values::computed::effects::Filter as CssFilter;
use style::values::computed::{Length, Position};
use style::values::generics::position::PositionOrAuto;
use style::values::generics::transform::{Rotate, Scale, Translate};
use style::values::specified::effects::Blend as CssBlend;
use tiny_skia::{BlendMode, FillRule, Path, PathBuilder, Point, Transform};

use crate::canvas::{Color, Rect};
use crate::layout::{self, LayoutBox};
use crate::style::color_bytes;

#[derive(Clone, Copy, Debug)]
pub enum Filter {
    Blur(f32),
    Matrix([f32; 20]),
    Shadow { dx: f32, dy: f32, blur: f32, color: Color },
}

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];

pub fn moves(style: &ComputedValues) -> bool {
    let boxes = style.get_box();

    !boxes.transform.0.is_empty()
        || !matches!(boxes.translate, Translate::None)
        || !matches!(boxes.rotate, Rotate::None)
        || !matches!(boxes.scale, Scale::None)
}

pub fn motion(entry: &LayoutBox) -> Transform {
    if !moves(&entry.style) {
        return Transform::identity();
    }

    let boxes = entry.style.get_box();
    let size = euclid::default::Size2D::new(Length::new(entry.w), Length::new(entry.h));
    let reference = euclid::default::Rect::new(euclid::default::Point2D::new(Length::new(0.0), Length::new(0.0)), size);
    let mut inner = Transform::identity();
    if let Translate::Translate(x, y, _) = &boxes.translate {
        inner = inner.pre_translate(layout::resolve(x, entry.w), layout::resolve(y, entry.h));
    }

    let origin = &boxes.transform_origin;
    let (ox, oy) = (layout::resolve(&origin.horizontal, entry.w), layout::resolve(&origin.vertical, entry.h));
    inner = inner.pre_translate(ox, oy);
    if let Rotate::Rotate(angle) = &boxes.rotate {
        inner = inner.pre_rotate(angle.degrees());
    }

    if let Rotate::Rotate3D(x, y, z, angle) = &boxes.rotate {
        if *x == 0.0 && *y == 0.0 && *z != 0.0 {
            inner = inner.pre_rotate(angle.degrees() * z.signum());
        }
    }

    if let Scale::Scale(x, y, _) = &boxes.scale {
        inner = inner.pre_scale(*x, *y);
    }

    if let Ok((matrix, _)) = boxes.transform.to_transform_3d_matrix(Some(&reference)) {
        inner = inner.pre_concat(Transform::from_row(matrix.m11, matrix.m12, matrix.m21, matrix.m22, matrix.m41, matrix.m42));
    }

    inner.pre_translate(-ox, -oy)
}

pub fn is_shift(matrix: &Transform) -> bool {
    let near = |value: f32, wanted: f32| (value - wanted).abs() < 1e-4;

    near(matrix.sx, 1.0) && near(matrix.sy, 1.0) && near(matrix.kx, 0.0) && near(matrix.ky, 0.0)
}

pub fn around(matrix: &Transform, x: f32, y: f32) -> Transform {
    Transform::from_translate(x, y).pre_concat(*matrix).pre_translate(-x, -y)
}

pub fn map_point(matrix: &Transform, x: f32, y: f32) -> (f32, f32) {
    let mut point = Point::from_xy(x, y);
    matrix.map_point(&mut point);

    (point.x, point.y)
}

pub fn map_rect(matrix: &Transform, rect: &Rect) -> Rect {
    if is_shift(matrix) {
        return rect.shift(matrix.tx, matrix.ty);
    }

    let corners = [(rect.x, rect.y), (rect.right(), rect.y), (rect.x, rect.bottom()), (rect.right(), rect.bottom())]
        .map(|(x, y)| map_point(matrix, x, y));
    let least = |pick: fn(&(f32, f32)) -> f32| corners.iter().map(pick).fold(f32::MAX, f32::min);
    let most = |pick: fn(&(f32, f32)) -> f32| corners.iter().map(pick).fold(f32::MIN, f32::max);
    let (x, y) = (least(|corner| corner.0), least(|corner| corner.1));

    Rect::new(x, y, most(|corner| corner.0) - x, most(|corner| corner.1) - y)
}

fn weighted(rows: [[f32; 3]; 3]) -> Filter {
    let mut matrix = [0.0; 20];
    for (index, row) in rows.iter().enumerate() {
        matrix[index * 5..index * 5 + 3].copy_from_slice(row);
    }

    matrix[18] = 1.0;

    Filter::Matrix(matrix)
}

fn linear(slope: f32, offset: f32) -> Filter {
    let mut matrix = [0.0; 20];
    for channel in 0..3 {
        matrix[channel * 6] = slope;
        matrix[channel * 5 + 4] = offset;
    }

    matrix[18] = 1.0;

    Filter::Matrix(matrix)
}

fn saturate(amount: f32) -> Filter {
    weighted(std::array::from_fn(|row| {
        std::array::from_fn(|column| LUMA[column] * (1.0 - amount) + match row == column { true => amount, false => 0.0 })
    }))
}

fn sepia(amount: f32) -> Filter {
    let full = [[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]];

    weighted(std::array::from_fn(|row| {
        std::array::from_fn(|column| full[row][column] * amount + match row == column { true => 1.0 - amount, false => 0.0 })
    }))
}

fn turn_hue(radians: f32) -> Filter {
    let (sin, cos) = radians.sin_cos();
    let [r, g, b] = [0.213, 0.715, 0.072];

    weighted([
        [r + cos * (1.0 - r) - sin * r, g - cos * g - sin * g, b - cos * b + sin * (1.0 - b)],
        [r - cos * r + sin * 0.143, g + cos * (1.0 - g) + sin * 0.14, b - cos * b - sin * 0.283],
        [r - cos * r - sin * (1.0 - r), g - cos * g + sin * g, b + cos * (1.0 - b) + sin * b],
    ])
}

fn fade(amount: f32) -> Filter {
    let mut matrix = [0.0; 20];
    (0..3).for_each(|channel| matrix[channel * 6] = 1.0);
    matrix[18] = amount;

    Filter::Matrix(matrix)
}

pub fn filters(entry: &LayoutBox, list: &[CssFilter]) -> Vec<Filter> {
    let current = &entry.style.get_inherited_text().color;
    let convert = |filter: &CssFilter| match filter {
        CssFilter::Blur(radius) => Some(Filter::Blur(radius.0.px())),
        CssFilter::Brightness(amount) => Some(linear(amount.0, 0.0)),
        CssFilter::Contrast(amount) => Some(linear(amount.0, 0.5 - amount.0 / 2.0)),
        CssFilter::Grayscale(amount) => Some(saturate(1.0 - amount.0)),
        CssFilter::HueRotate(angle) => Some(turn_hue(angle.radians())),
        CssFilter::Invert(amount) => Some(linear(1.0 - 2.0 * amount.0, amount.0)),
        CssFilter::Opacity(amount) => Some(fade(amount.0)),
        CssFilter::Saturate(amount) => Some(saturate(amount.0)),
        CssFilter::Sepia(amount) => Some(sepia(amount.0)),
        CssFilter::DropShadow(shadow) => Some(Filter::Shadow {
            dx: shadow.horizontal.px(),
            dy: shadow.vertical.px(),
            blur: shadow.blur.0.px(),
            color: color_bytes(&shadow.color.resolve_to_absolute(current)),
        }),
        CssFilter::Url(_) => None,
    };

    list.iter().filter_map(convert).collect()
}

pub fn reach(filters: &[Filter]) -> f32 {
    filters
        .iter()
        .map(|filter| match filter {
            Filter::Blur(radius) => radius * 3.0,
            Filter::Matrix(_) => 0.0,
            Filter::Shadow { dx, dy, blur, .. } => blur * 3.0 + dx.abs().max(dy.abs()),
        })
        .sum()
}

pub fn blend_of(entry: &LayoutBox) -> BlendMode {
    match entry.style.get_effects().mix_blend_mode {
        CssBlend::Normal => BlendMode::SourceOver,
        CssBlend::Multiply => BlendMode::Multiply,
        CssBlend::Screen => BlendMode::Screen,
        CssBlend::Overlay => BlendMode::Overlay,
        CssBlend::Darken => BlendMode::Darken,
        CssBlend::Lighten => BlendMode::Lighten,
        CssBlend::ColorDodge => BlendMode::ColorDodge,
        CssBlend::ColorBurn => BlendMode::ColorBurn,
        CssBlend::HardLight => BlendMode::HardLight,
        CssBlend::SoftLight => BlendMode::SoftLight,
        CssBlend::Difference => BlendMode::Difference,
        CssBlend::Exclusion => BlendMode::Exclusion,
        CssBlend::Hue => BlendMode::Hue,
        CssBlend::Saturation => BlendMode::Saturation,
        CssBlend::Color => BlendMode::Color,
        CssBlend::Luminosity => BlendMode::Luminosity,
        CssBlend::PlusLighter => BlendMode::Plus,
    }
}

pub fn has_clip_path(entry: &LayoutBox) -> bool {
    matches!(entry.style.get_svg().clip_path, ClipPath::Shape(..))
}

fn center(position: &PositionOrAuto<Position>, area: &Rect) -> (f32, f32) {
    match position {
        PositionOrAuto::Position(position) => {
            (area.x + layout::resolve(&position.horizontal, area.w), area.y + layout::resolve(&position.vertical, area.h))
        }
        PositionOrAuto::Auto => (area.x + area.w / 2.0, area.y + area.h / 2.0),
    }
}

fn axis_radius(radius: &ShapeRadius, basis: f32, sides: &[f32]) -> f32 {
    match radius {
        ShapeRadius::Length(length) => layout::resolve(&length.0, basis),
        ShapeRadius::FarthestSide => sides.iter().copied().fold(0.0, f32::max),
        _ => sides.iter().copied().fold(f32::MAX, f32::min).max(0.0),
    }
}

fn oval(x: f32, y: f32, rx: f32, ry: f32) -> Option<Path> {
    PathBuilder::from_oval(tiny_skia::Rect::from_xywh(x - rx, y - ry, rx * 2.0, ry * 2.0)?)
}

pub fn clip_shape(entry: &LayoutBox, x: f32, y: f32) -> Option<(Path, FillRule)> {
    let ClipPath::Shape(shape, _) = &entry.style.get_svg().clip_path else {
        return None;
    };

    let area = Rect::new(x, y, entry.w, entry.h);
    let path = match &**shape {
        BasicShape::Rect(inset) => {
            let side = |index: usize, basis: f32| {
                let sides = [&inset.rect.0, &inset.rect.1, &inset.rect.2, &inset.rect.3];

                layout::resolve(sides[index], basis)
            };
            let inner = area.inset(side(0, area.h), side(1, area.w), side(2, area.h), side(3, area.w));
            let radius = layout::resolve(&inset.round.top_left.0.width.0, area.w);

            rounded_path(&inner, [radius; 4])
        }
        BasicShape::Circle(circle) => {
            let (cx, cy) = center(&circle.position, &area);
            let basis = ((area.w * area.w + area.h * area.h) / 2.0).sqrt();
            let sides = [cx - area.x, area.right() - cx, cy - area.y, area.bottom() - cy];
            let radius = axis_radius(&circle.radius, basis, &sides);

            oval(cx, cy, radius, radius)
        }
        BasicShape::Ellipse(ellipse) => {
            let (cx, cy) = center(&ellipse.position, &area);
            let rx = axis_radius(&ellipse.semiaxis_x, area.w, &[cx - area.x, area.right() - cx]);
            let ry = axis_radius(&ellipse.semiaxis_y, area.h, &[cy - area.y, area.bottom() - cy]);

            oval(cx, cy, rx, ry)
        }
        BasicShape::Polygon(polygon) => {
            let mut path = PathBuilder::new();
            for (index, corner) in polygon.coordinates.iter().enumerate() {
                let (px, py) = (area.x + layout::resolve(&corner.0, area.w), area.y + layout::resolve(&corner.1, area.h));
                match index {
                    0 => path.move_to(px, py),
                    _ => path.line_to(px, py),
                }
            }

            path.close();
            path.finish()
        }
        BasicShape::PathOrShape(_) => return None,
    };

    let empty = || PathBuilder::from_rect(tiny_skia::Rect::from_xywh(-1e6, -1e6, 1.0, 1.0).expect("a small rect"));

    Some((path.unwrap_or_else(empty), FillRule::Winding))
}

pub fn rounded_path(rect: &Rect, radii: [f32; 4]) -> Option<Path> {
    let shape = tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.w, rect.h)?;
    if radii.iter().all(|radius| *radius <= 0.0) {
        return Some(PathBuilder::from_rect(shape));
    }

    let most = rect.w.min(rect.h) / 2.0;
    let [tl, tr, br, bl] = radii.map(|radius| radius.clamp(0.0, most));
    let bend = 0.4477;
    let (left, top, right, bottom) = (rect.x, rect.y, rect.right(), rect.bottom());
    let mut path = PathBuilder::new();
    path.move_to(left + tl, top);
    path.line_to(right - tr, top);
    path.cubic_to(right - tr * bend, top, right, top + tr * bend, right, top + tr);
    path.line_to(right, bottom - br);
    path.cubic_to(right, bottom - br * bend, right - br * bend, bottom, right - br, bottom);
    path.line_to(left + bl, bottom);
    path.cubic_to(left + bl * bend, bottom, left, bottom - bl * bend, left, bottom - bl);
    path.line_to(left, top + tl);
    path.cubic_to(left, top + tl * bend, left + tl * bend, top, left + tl, top);
    path.close();

    path.finish()
}

fn box_sizes(sigma: f32) -> [usize; 3] {
    let ideal = (12.0 * sigma * sigma / 3.0 + 1.0).sqrt();
    let mut low = ideal.floor() as usize;
    if low % 2 == 0 {
        low = low.saturating_sub(1);
    }

    let small = low as f32;
    let count = ((12.0 * sigma * sigma - 3.0 * small * small - 12.0 * small - 9.0) / (-4.0 * small - 4.0)).round();

    std::array::from_fn(|index| match (index as f32) < count { true => low, false => low + 2 })
}

fn channels(pixel: u32) -> [u32; 4] {
    [pixel >> 24, (pixel >> 16) & 0xff, (pixel >> 8) & 0xff, pixel & 0xff]
}

fn joined(parts: [u32; 4]) -> u32 {
    parts[0] << 24 | parts[1] << 16 | parts[2] << 8 | parts[3]
}

fn slide(line: &mut [u32], copy: &mut Vec<u32>, size: usize) {
    let half = size / 2;
    copy.clear();
    copy.extend(std::iter::repeat_n(line[0], half));
    copy.extend_from_slice(line);
    copy.extend(std::iter::repeat_n(line[line.len() - 1], half + 1));
    let share = (1u64 << 32).div_ceil(size as u64);
    let mut sums = [0u32; 4];
    for pixel in &copy[..size] {
        add_each(&mut sums, channels(*pixel));
    }

    for ((pixel, old), new) in line.iter_mut().zip(copy.iter()).zip(&copy[size..]) {
        let [a, r, g, b] = sums;
        let part = |sum: u32| (sum as u64 * share >> 32) as u32;
        *pixel = joined([part(a), part(r), part(g), part(b)]);
        let gone = channels(*old);
        add_each(&mut sums, channels(*new));
        for index in 0..4 {
            sums[index] -= gone[index];
        }
    }
}

#[inline]
fn add_each(sums: &mut [u32; 4], parts: [u32; 4]) {
    for index in 0..4 {
        sums[index] += parts[index];
    }
}

pub fn blur(pixels: &mut [u32], width: usize, sigma: f32) {
    if sigma < 0.3 || pixels.is_empty() || width == 0 {
        return;
    }

    let height = pixels.len() / width;
    let sizes = box_sizes(sigma);
    let mut copy = Vec::new();
    for row in pixels.chunks_exact_mut(width) {
        sizes.iter().for_each(|size| slide(row, &mut copy, *size));
    }

    let mut column = vec![0; height];
    for x in 0..width {
        (0..height).for_each(|y| column[y] = pixels[y * width + x]);
        sizes.iter().for_each(|size| slide(&mut column, &mut copy, *size));
        (0..height).for_each(|y| pixels[y * width + x] = column[y]);
    }
}

fn recolor(pixels: &mut [u32], matrix: &[f32; 20]) {
    let mut known = (0u32, recolored(0, matrix));
    for pixel in pixels {
        if *pixel != known.0 {
            known = (*pixel, recolored(*pixel, matrix));
        }

        *pixel = known.1;
    }
}

fn recolored(pixel: u32, matrix: &[f32; 20]) -> u32 {
    let [a, r, g, b] = channels(pixel).map(|value| value as f32 / 255.0);
    if a <= 0.0 {
        return 0;
    }

    let source = [r / a, g / a, b / a, a, 1.0];
    let mix = |row: usize| (0..5).map(|column| matrix[row * 5 + column] * source[column]).sum::<f32>().clamp(0.0, 1.0);
    let alpha = mix(3);
    let byte = |value: f32| (value * alpha * 255.0 + 0.5) as u32;

    joined([(alpha * 255.0 + 0.5) as u32, byte(mix(0)), byte(mix(1)), byte(mix(2))])
}

fn over(top: u32, under: u32) -> u32 {
    let rest = 255 - (top >> 24);
    let (top, under) = (channels(top), channels(under));

    joined(std::array::from_fn(|index| (top[index] + (under[index] * rest + 127) / 255).min(255)))
}

fn cast_shadow(pixels: &mut [u32], width: usize, shift: (i32, i32), sigma: f32, color: Color) {
    let height = pixels.len() / width.max(1);
    let mut shadow = vec![0u32; pixels.len()];
    for (index, cell) in shadow.iter_mut().enumerate() {
        let (x, y) = ((index % width) as i32 - shift.0, (index / width) as i32 - shift.1);
        if x < 0 || y < 0 || x >= width as i32 || y >= height as i32 {
            continue;
        }

        let alpha = (pixels[y as usize * width + x as usize] >> 24) * color[3] as u32 / 255;
        let part = |value: u8| value as u32 * alpha / 255;
        *cell = joined([alpha, part(color[0]), part(color[1]), part(color[2])]);
    }

    blur(&mut shadow, width, sigma);
    for (pixel, below) in pixels.iter_mut().zip(shadow) {
        *pixel = over(*pixel, below);
    }
}

pub fn apply(filters: &[Filter], pixels: &mut [u32], width: usize, scale: f32) {
    for filter in filters {
        match filter {
            Filter::Blur(radius) => blur(pixels, width, radius * scale),
            Filter::Matrix(matrix) => recolor(pixels, matrix),
            Filter::Shadow { dx, dy, blur, color } => {
                let shift = ((dx * scale).round() as i32, (dy * scale).round() as i32);
                cast_shadow(pixels, width, shift, blur * scale, *color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_keeps_flat_areas_and_spreads_a_dot() {
        let mut flat = vec![0xffc08040; 40 * 30];
        blur(&mut flat, 40, 6.0);
        assert!(flat.iter().all(|pixel| *pixel == 0xffc08040));

        let mut dot = vec![0u32; 21 * 21];
        dot[10 * 21 + 10] = 0xffffffff;
        blur(&mut dot, 21, 2.0);
        assert!(dot[10 * 21 + 10] > dot[10 * 21 + 12] && dot[10 * 21 + 8] == dot[10 * 21 + 12] && dot[12 * 21 + 10] == dot[10 * 21 + 12]);
    }
}

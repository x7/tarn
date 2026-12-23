use style::properties::ComputedValues;
use style::values::computed::{Length, LengthPercentage, Margin, MaxSize, Overflow, Size};
use style::values::generics::position::GenericInset;
use style::values::specified::box_::{DisplayInside, DisplayOutside};
use style::values::specified::box_::PositionProperty;

use crate::style::color_bytes;

use super::{BOTTOM, BorderSide, Edges, Level, RIGHT, TOP};

pub fn resolve(value: &LengthPercentage, basis: f32) -> f32 {
    value.resolve(Length::new(basis)).px()
}

pub fn borders(style: &ComputedValues) -> Edges {
    let border = style.get_border();
    let width = |value: app_units::Au, visible: bool| match visible {
        true => value.to_f32_px(),
        false => 0.0,
    };

    [
        width(border.border_top_width.0, !border.border_top_style.none_or_hidden()),
        width(border.border_right_width.0, !border.border_right_style.none_or_hidden()),
        width(border.border_bottom_width.0, !border.border_bottom_style.none_or_hidden()),
        width(border.border_left_width.0, !border.border_left_style.none_or_hidden()),
    ]
}

pub fn paddings(style: &ComputedValues, basis: f32) -> Edges {
    let padding = style.get_padding();

    [
        resolve(&padding.padding_top.0, basis),
        resolve(&padding.padding_right.0, basis),
        resolve(&padding.padding_bottom.0, basis),
        resolve(&padding.padding_left.0, basis),
    ]
}

fn margin(value: &Margin, basis: f32) -> Option<f32> {
    match value {
        Margin::LengthPercentage(length) => Some(resolve(length, basis)),
        _ => None,
    }
}

pub fn margins(style: &ComputedValues, basis: f32) -> [Option<f32>; 4] {
    let margins = style.get_margin();

    [
        margin(&margins.margin_top, basis),
        margin(&margins.margin_right, basis),
        margin(&margins.margin_bottom, basis),
        margin(&margins.margin_left, basis),
    ]
}

pub fn solid_margins(style: &ComputedValues, basis: f32) -> Edges {
    margins(style, basis).map(|value| value.unwrap_or(0.0))
}

pub fn insets(style: &ComputedValues, width: f32, height: f32) -> [Option<f32>; 4] {
    let position = style.get_position();
    let side = |value: &style::values::computed::Inset, basis: f32| match value {
        GenericInset::LengthPercentage(length) => Some(resolve(length, basis)),
        _ => None,
    };

    [
        side(&position.top, height),
        side(&position.right, width),
        side(&position.bottom, height),
        side(&position.left, width),
    ]
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Extent {
    Auto,
    Fixed(f32),
    MinContent,
    MaxContent,
    FitContent,
    Stretch,
}

impl Extent {
    pub fn fixed(self) -> Option<f32> {
        match self {
            Extent::Fixed(value) => Some(value),
            _ => None,
        }
    }
}

pub fn size(value: &Size, basis: Option<f32>) -> Extent {
    match value {
        Size::LengthPercentage(length) => percentage(&length.0, basis).map_or(Extent::Auto, Extent::Fixed),
        Size::MinContent => Extent::MinContent,
        Size::MaxContent => Extent::MaxContent,
        Size::FitContent | Size::FitContentFunction(_) => Extent::FitContent,
        Size::Stretch | Size::WebkitFillAvailable => Extent::Stretch,
        _ => Extent::Auto,
    }
}

pub fn max_size(value: &MaxSize, basis: Option<f32>) -> Extent {
    match value {
        MaxSize::LengthPercentage(length) => percentage(&length.0, basis).map_or(Extent::Auto, Extent::Fixed),
        MaxSize::MinContent => Extent::MinContent,
        MaxSize::MaxContent => Extent::MaxContent,
        MaxSize::FitContent | MaxSize::FitContentFunction(_) => Extent::FitContent,
        _ => Extent::Auto,
    }
}

pub fn follows_height(style: &ComputedValues) -> bool {
    let position = style.get_position();
    let is_relative = |value: &Size| match value {
        Size::LengthPercentage(length) => length.0.to_length().is_none(),
        Size::Stretch | Size::WebkitFillAvailable => true,
        _ => false,
    };
    let is_capped = match &position.max_height {
        MaxSize::LengthPercentage(length) => length.0.to_length().is_none(),
        MaxSize::Stretch | MaxSize::WebkitFillAvailable => true,
        _ => false,
    };

    is_capped || is_relative(&position.height) || is_relative(&position.min_height)
}

fn percentage(value: &LengthPercentage, basis: Option<f32>) -> Option<f32> {
    if let Some(length) = value.to_length() {
        return Some(length.px());
    }

    basis.map(|basis| resolve(value, basis))
}

pub fn percent_of(value: &Size) -> Option<f32> {
    match value {
        Size::LengthPercentage(length) => length.0.to_percentage().map(|percent| percent.0),
        _ => None,
    }
}

pub fn is_border_box(style: &ComputedValues) -> bool {
    style.get_position().box_sizing == style::computed_values::box_sizing::T::BorderBox
}

pub fn is_positioned(style: &ComputedValues) -> bool {
    style.get_box().position != PositionProperty::Static
}

pub fn is_hidden(style: &ComputedValues) -> bool {
    style.get_inherited_box().visibility != style::computed_values::visibility::T::Visible
}

pub fn overflow_clips(style: &ComputedValues) -> bool {
    let boxes = style.get_box();

    boxes.overflow_x != Overflow::Visible || boxes.overflow_y != Overflow::Visible
}

pub fn overflow_hides_width(style: &ComputedValues) -> bool {
    matches!(style.get_box().overflow_x, Overflow::Hidden | Overflow::Clip)
}

pub fn overflow_scrolls(style: &ComputedValues) -> bool {
    let boxes = style.get_box();
    let scrolls = |overflow: Overflow| matches!(overflow, Overflow::Auto | Overflow::Scroll);

    scrolls(boxes.overflow_x) || scrolls(boxes.overflow_y)
}

pub fn is_rtl(style: &ComputedValues) -> bool {
    style.get_inherited_box().direction == style::computed_values::direction::T::Rtl
}

pub fn level_of(style: &ComputedValues) -> Level {
    use style::values::computed::Float;

    let boxes = style.get_box();
    if matches!(boxes.position, PositionProperty::Absolute | PositionProperty::Fixed) {
        return Level::Out;
    }

    let rtl = is_rtl(style);
    match boxes.float {
        Float::Left => return Level::FloatLeft,
        Float::Right => return Level::FloatRight,
        Float::InlineStart if rtl => return Level::FloatRight,
        Float::InlineEnd if rtl => return Level::FloatLeft,
        Float::InlineStart => return Level::FloatLeft,
        Float::InlineEnd => return Level::FloatRight,
        Float::None => {}
    }

    match boxes.display.outside() {
        DisplayOutside::Inline => Level::Inline,
        _ => Level::Block,
    }
}

pub fn was_inline(style: &ComputedValues) -> bool {
    style.get_box().original_display.outside() == DisplayOutside::Inline
}

pub fn starts_formatting_context(style: &ComputedValues) -> bool {
    !matches!(style.get_box().display.inside(), DisplayInside::Flow)
}

pub fn border_side(style: &ComputedValues, side: usize) -> BorderSide {
    let border = style.get_border();
    let (color, line) = match side {
        TOP => (&border.border_top_color, border.border_top_style),
        RIGHT => (&border.border_right_color, border.border_right_style),
        BOTTOM => (&border.border_bottom_color, border.border_bottom_style),
        _ => (&border.border_left_color, border.border_left_style),
    };
    let current = style.get_inherited_text().color;

    BorderSide {
        width: borders(style)[side],
        color: color_bytes(&color.resolve_to_absolute(&current)),
        visible: !line.none_or_hidden(),
    }
}

pub fn has_fixed_size(style: &ComputedValues) -> bool {
    let position = style.get_position();

    size(&position.width, Some(1.0)) != Extent::Auto && size(&position.height, Some(1.0)) != Extent::Auto
}

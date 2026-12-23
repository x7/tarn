use std::rc::Rc;

use style::Atom;
use stylo_taffy::convert::resolve_calc_value;
use stylo_taffy::to_taffy_style;
use taffy::style::CalcHandle;
use taffy::{
    AvailableSpace, Baselines, BoxSizing, LayoutFlexboxContainer, LayoutGridContainer, LayoutInput, LayoutOutput,
    LayoutPartialTree, LengthPercentage, LengthPercentageAuto, Line, NodeId, RequestedAxis, RunMode, Size, SizingMode,
    Style, TraversePartialTree, compute_flexbox_layout, compute_grid_layout, compute_leaf_layout,
};

use super::block::Space;
use super::css;
use super::{BOTTOM, BoxId, Engine, Kind, LEFT, Level, RIGHT, TOP};

const CONTAINER: u64 = u64::MAX;

struct FlexTree<'e, 'a> {
    engine: &'e mut Engine<'a>,
    container: Style<Atom>,
    items: Vec<BoxId>,
    styles: Rc<[Style<Atom>]>,
    layouts: Vec<taffy::Layout>,
    basis: Option<f32>,
    baseline: Option<Option<f32>>,
}

impl TraversePartialTree for FlexTree<'_, '_> {
    type ChildIter<'b>
        = std::iter::Map<std::ops::Range<u64>, fn(u64) -> NodeId>
    where
        Self: 'b;

    fn child_ids(&self, _parent: NodeId) -> Self::ChildIter<'_> {
        (0..self.items.len() as u64).map(NodeId::new as fn(u64) -> NodeId)
    }

    fn child_count(&self, _parent: NodeId) -> usize {
        self.items.len()
    }

    fn get_child_id(&self, _parent: NodeId, index: usize) -> NodeId {
        NodeId::new(index as u64)
    }
}

impl FlexTree<'_, '_> {
    fn style(&self, node: NodeId) -> &Style<Atom> {
        match u64::from(node) {
            CONTAINER => &self.container,
            index => &self.styles[index as usize],
        }
    }

    fn measure(
        &mut self,
        item: BoxId,
        known: Size<Option<f32>>,
        available: Size<AvailableSpace>,
        axis: RequestedAxis,
    ) -> Size<f32> {
        let space = Space { width: self.basis.unwrap_or(0.0), ..Space::default() };
        let frame = (self.engine.at(item).frame_width(), self.engine.at(item).frame_height());
        let known = Size {
            width: known.width.map(|width| (width - frame.0).max(0.0)),
            height: known.height.map(|height| (height - frame.1).max(0.0)),
        };
        if matches!(self.engine.at(item).kind, Kind::Image(_) | Kind::Control) {
            let widest = match (&self.engine.at(item).kind, available.width) {
                (Kind::Image(url), AvailableSpace::MaxContent) if self.engine.images.has_only_ratio(url) => self.basis,
                _ => None,
            };
            let limit = known.width.or(available.width.into_option()).or(widest).unwrap_or(f32::MAX);
            let (width, height) = self.engine.replaced_size(item, &Space { width: limit, ..space });
            let ratio = height / width.max(0.01);

            return Size {
                width: known.width.or(known.height.map(|height| height / ratio.max(0.001))).unwrap_or(width),
                height: known.height.or(known.width.map(|width| width * ratio)).unwrap_or(height),
            };
        }

        let width = known.width.unwrap_or_else(|| {
            let (min, max) = self.engine.content_limits(item);
            match available.width {
                AvailableSpace::MinContent => min,
                AvailableSpace::MaxContent => max,
                AvailableSpace::Definite(width) => max.min(width.max(min)),
            }
        });
        if known.height.is_some() || axis == RequestedAxis::Horizontal {
            return Size { width, height: known.height.unwrap_or(0.0) };
        }

        let key = (item, (width + frame.0).to_bits(), space.width.to_bits());
        if let Some((height, baseline)) = self.engine.heights.get(&key).copied() {
            self.baseline = Some(baseline);

            return Size { width, height };
        }

        self.engine.layout_sized(item, width + frame.0, None, &space, None);
        let height = (self.engine.at(item).h - frame.1).max(0.0);
        self.engine.heights.insert(key, (height, self.engine.first_baseline(item)));

        Size { width, height }
    }
}

impl LayoutPartialTree for FlexTree<'_, '_> {
    type CoreContainerStyle<'b>
        = &'b Style<Atom>
    where
        Self: 'b;
    type CustomIdent = Atom;

    fn get_core_container_style(&self, node: NodeId) -> &Style<Atom> {
        self.style(node)
    }

    fn resolve_calc_value(&self, value: CalcHandle, basis: f32) -> f32 {
        resolve_calc_value(value, basis)
    }

    fn set_unrounded_layout(&mut self, node: NodeId, layout: &taffy::Layout) {
        let index = u64::from(node);
        if index != CONTAINER {
            self.layouts[index as usize] = *layout;
        }
    }

    fn compute_child_layout(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return LayoutOutput::HIDDEN;
        }

        let index = u64::from(node) as usize;
        let item = self.items[index];
        let styles = self.styles.clone();
        let axis = match inputs.run_mode {
            RunMode::ComputeSize => inputs.axis,
            _ => RequestedAxis::Both,
        };
        let mut output = compute_leaf_layout(inputs, &styles[index], resolve_calc_value, |known, available| {
            self.measure(item, known, available, axis)
        });
        if axis == RequestedAxis::Horizontal {
            return output;
        }

        let known = self.baseline.take();
        output.baselines = Baselines::from_first(known.unwrap_or_else(|| self.engine.first_baseline(item)));

        output
    }
}

impl LayoutFlexboxContainer for FlexTree<'_, '_> {
    type FlexboxContainerStyle<'b>
        = &'b Style<Atom>
    where
        Self: 'b;
    type FlexboxItemStyle<'b>
        = &'b Style<Atom>
    where
        Self: 'b;

    fn get_flexbox_container_style(&self, node: NodeId) -> &Style<Atom> {
        self.style(node)
    }

    fn get_flexbox_child_style(&self, node: NodeId) -> &Style<Atom> {
        self.style(node)
    }
}

impl LayoutGridContainer for FlexTree<'_, '_> {
    type GridContainerStyle<'b>
        = &'b Style<Atom>
    where
        Self: 'b;
    type GridItemStyle<'b>
        = &'b Style<Atom>
    where
        Self: 'b;

    fn get_grid_container_style(&self, node: NodeId) -> &Style<Atom> {
        self.style(node)
    }

    fn get_grid_child_style(&self, node: NodeId) -> &Style<Atom> {
        self.style(node)
    }
}

impl<'a> Engine<'a> {
    fn flex_tree(
        &mut self,
        id: BoxId,
        basis: Option<f32>,
        height_basis: Option<f32>,
        inner_height: Option<f32>,
    ) -> FlexTree<'_, 'a> {
        let entry = self.at(id);
        let edge = |values: [f32; 4]| taffy::Rect {
            left: LengthPercentage::length(values[LEFT]),
            right: LengthPercentage::length(values[RIGHT]),
            top: LengthPercentage::length(values[TOP]),
            bottom: LengthPercentage::length(values[BOTTOM]),
        };
        let mut container = to_taffy_style(&entry.style);
        let position = entry.style.get_position();
        let border_box = |extent: css::Extent| {
            let frame = match css::is_border_box(&entry.style) {
                true => 0.0,
                false => entry.frame_height(),
            };

            extent.fixed().map_or(LengthPercentageAuto::auto(), |value| LengthPercentageAuto::length(value + frame))
        };
        container.padding = edge(entry.padding);
        container.border = edge(entry.border);
        container.margin = Style::<Atom>::DEFAULT.margin;
        container.size = Style::<Atom>::DEFAULT.size;
        container.min_size = Size {
            width: LengthPercentageAuto::auto(),
            height: border_box(css::size(&position.min_height, height_basis)),
        };
        container.max_size = Size {
            width: LengthPercentageAuto::auto(),
            height: border_box(css::max_size(&position.max_height, height_basis)),
        };
        container.box_sizing = BoxSizing::BorderBox;
        container.aspect_ratio = None;

        let mut items: Vec<BoxId> =
            entry.children.iter().copied().filter(|child| self.at(*child).level != Level::Out).collect();
        items.sort_by_key(|item| self.at(*item).style.get_position().order);
        for item in &items {
            self.set_frame(*item, basis.unwrap_or(0.0));
        }

        let item_style = |item: &BoxId| {
            let own = &self.at(*item).style;
            let mut converted = to_taffy_style(own);
            converted.inset = Style::<Atom>::DEFAULT.inset;
            let is_relative = css::percent_of(&own.get_position().height).is_some();
            if inner_height.is_none() && is_relative && container.display == taffy::Display::Flex {
                converted.size.height = Style::<Atom>::DEFAULT.size.height;
            }

            converted
        };
        let styles: Rc<[_]> = items.iter().map(item_style).collect();
        let layouts = vec![taffy::Layout::new(); items.len()];

        FlexTree { engine: self, container, items, styles, layouts, basis, baseline: None }
    }

    fn run_flex(tree: &mut FlexTree, is_grid: bool, inputs: LayoutInput) -> LayoutOutput {
        let root = NodeId::new(CONTAINER);
        match is_grid {
            true => compute_grid_layout(tree, root, inputs),
            false => compute_flexbox_layout(tree, root, inputs),
        }
    }

    pub fn flex_limits(&mut self, id: BoxId) -> (f32, f32) {
        let is_grid = self.at(id).kind == Kind::Grid;
        let frame = self.at(id).frame_width();
        let mut tree = self.flex_tree(id, None, None, None);
        let [min, max] = [AvailableSpace::MinContent, AvailableSpace::MaxContent].map(|width| {
            let inputs = LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Horizontal,
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: Size { width: true, height: true },
                parent_size: Size::NONE,
                available_space: Size { width, height: AvailableSpace::MaxContent },
                vertical_margins_are_collapsible: Line::FALSE,
            };

            (Self::run_flex(&mut tree, is_grid, inputs).size.width - frame).max(0.0)
        });
        self.forget_sizes(id);

        (min.min(max), max)
    }

    fn forget_sizes(&mut self, id: BoxId) {
        let mut next = Some(id);
        while let Some(id) = next {
            let entry = self.at_mut(id);
            entry.measured = None;
            next = entry.parent;
        }
    }

    pub fn layout_flex(&mut self, id: BoxId, definite: Option<f32>, space: &Space) -> f32 {
        let entry = self.at(id);
        let is_grid = entry.kind == Kind::Grid;
        let width = entry.w;
        let frame_height = entry.frame_height();
        let left = entry.content_left();
        let top = entry.content_top();
        for child in self.at(id).children.clone() {
            if self.at(child).level == Level::Out {
                self.place(child, id, left, top);
            }
        }

        let mut tree = self.flex_tree(id, Some(space.width), space.height, definite);
        let inputs = LayoutInput {
            run_mode: RunMode::PerformLayout,
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            known_dimensions: Size { width: Some(width), height: definite },
            known_dimensions_are_definite: Size { width: true, height: true },
            parent_size: Size { width: Some(width), height: definite },
            available_space: Size {
                width: AvailableSpace::Definite(width),
                height: definite.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
            },
            vertical_margins_are_collapsible: Line::FALSE,
        };
        let output = Self::run_flex(&mut tree, is_grid, inputs);
        let FlexTree { items, layouts, .. } = tree;
        for (item, layout) in items.into_iter().zip(layouts) {
            let area = Space { width: space.width, height: space.height, ..Space::default() };
            match self.at(item).kind {
                Kind::Image(_) | Kind::Control => {
                    let entry = self.at_mut(item);
                    entry.w = layout.size.width;
                    entry.h = layout.size.height;
                }
                _ => self.layout_sized(item, layout.size.width, Some(layout.size.height), &area, None),
            }
            self.place(item, id, layout.location.x, layout.location.y);
        }

        (output.size.height - frame_height).max(0.0)
    }
}

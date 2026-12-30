use std::collections::HashMap;
use std::cell::OnceCell;
mod block;
mod build;
mod css;
mod flex;
mod inline;
mod position;
mod table;

use std::rc::Rc;

use servo_arc::Arc;
use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;

use crate::canvas::{Color, Rect};
use crate::dom::{Dom, NodeId};
use crate::style::{StyleEngine, Viewport};

pub use build::{image_url, is_barred, option_value, selected_option, selected_options};
pub use build::image_source;
pub use position::holds_absolute;
pub use inline::is_emoji;
pub use css::{border_side, has_fixed_size, insets, is_hidden, resolve};
pub use inline::{Frag, InlineLayout};
pub use inline::font_metrics;

pub type BoxId = u32;
pub type Edges = [f32; 4];

pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Block,
    Inline,
    FloatLeft,
    FloatRight,
    Out,
}

impl Level {
    pub fn is_float(self) -> bool {
        matches!(self, Level::FloatLeft | Level::FloatRight)
    }

    pub fn in_flow(self) -> bool {
        matches!(self, Level::Block | Level::Inline)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Bullet {
    Disc,
    Circle,
    Square,
    Text,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Kind {
    Block,
    Inline,
    Text(Box<str>),
    Break,
    Image(Rc<str>),
    Control,
    Flex,
    Grid,
    Table,
    RowGroup,
    Row,
    Cell { columns: u16, rows: u16 },
    Caption,
    Column(u16),
    Marker(Bullet),
}

#[derive(Clone, Copy)]
pub struct BorderSide {
    pub width: f32,
    pub color: Color,
    pub visible: bool,
}

pub struct LayoutBox {
    pub node: Option<NodeId>,
    pub parent: Option<BoxId>,
    pub origin: Option<BoxId>,
    pub children: Vec<BoxId>,
    pub style: Arc<ComputedValues>,
    pub kind: Kind,
    pub level: Level,
    pub generated: bool,
    pub pseudo: Option<PseudoElement>,
    pub inline_children: bool,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub border: Edges,
    pub padding: Edges,
    pub collapsed: Option<Box<[BorderSide; 4]>>,
    pub inline: Option<Box<InlineLayout>>,
    pub overflow: Rect,
    pub scrollable: (f32, f32),
    pub tail: block::Strut,
    pub captions: (f32, f32),
    pub limits: Option<(f32, f32)>,
    pub measured: Option<(block::MeasureKey, f32, f32)>,
    pub follows_height: bool,
    pub is_body: bool,
    pub lets_out: bool,
}

impl LayoutBox {
    pub fn is_anonymous(&self) -> bool {
        self.generated && self.pseudo.is_none()
    }

    pub fn size(&self) -> Rect {
        Rect::new(0.0, 0.0, self.w, self.h)
    }

    pub fn padding_rect(&self) -> Rect {
        self.size().inset(self.border[TOP], self.border[RIGHT], self.border[BOTTOM], self.border[LEFT])
    }

    pub fn content_rect(&self) -> Rect {
        self.padding_rect().inset(self.padding[TOP], self.padding[RIGHT], self.padding[BOTTOM], self.padding[LEFT])
    }

    fn frame_width(&self) -> f32 {
        self.border[LEFT] + self.border[RIGHT] + self.padding[LEFT] + self.padding[RIGHT]
    }

    fn frame_height(&self) -> f32 {
        self.border[TOP] + self.border[BOTTOM] + self.padding[TOP] + self.padding[BOTTOM]
    }

    fn content_left(&self) -> f32 {
        self.border[LEFT] + self.padding[LEFT]
    }

    fn content_top(&self) -> f32 {
        self.border[TOP] + self.padding[TOP]
    }
}

fn gives_overflow_away(boxes: &[LayoutBox], id: BoxId) -> bool {
    let entry = &boxes[id as usize];
    let Some(parent) = entry.parent else {
        return true;
    };

    entry.is_body && !css::overflow_clips(&boxes[parent as usize].style)
}

pub trait ImageSizes {
    fn natural_size(&self, url: &str) -> Option<(f32, f32)>;
    fn has_only_ratio(&self, url: &str) -> bool;
    fn has_failed(&self, url: &str) -> bool;
}

pub struct Layout {
    pub boxes: Vec<LayoutBox>,
    pub root: BoxId,
    pub fixed: Vec<BoxId>,
    pub width: f32,
    pub height: f32,
    pub viewport: Viewport,
    index: OnceCell<Vec<(NodeId, BoxId)>>,
}

type Heights = HashMap<(BoxId, u32, u32), (f32, Option<f32>)>;

pub struct Engine<'a> {
    pub boxes: Vec<LayoutBox>,
    pub dom: &'a Dom,
    pub styles: &'a StyleEngine,
    pub images: &'a dyn ImageSizes,
    pub viewport: Viewport,
    pub quirks: bool,
    heights: Heights,
}

pub fn run(dom: &Dom, styles: &StyleEngine, images: &dyn ImageSizes, viewport: Viewport) -> Option<Layout> {
    let quirks = dom.quirks == html5ever::tree_builder::QuirksMode::Quirks;
    let mut engine = Engine { boxes: Vec::new(), dom, styles, images, viewport, quirks, heights: HashMap::new() };
    let root = engine.build()?;
    engine.mark_body(root);
    engine.layout_root(root);
    engine.finish(root);

    let overflow = engine.boxes[root as usize].overflow;
    let mut boxes = engine.boxes;
    for entry in &mut boxes {
        entry.children.shrink_to_fit();
    }

    boxes.shrink_to_fit();
    let fixed = (0..boxes.len() as BoxId)
        .filter(|id| {
            let entry = &boxes[*id as usize];

            entry.level == Level::Out && entry.origin.is_some() && position::is_fixed(&entry.style)
        })
        .collect();

    let holder = boxes.iter().position(|entry| entry.is_body).filter(|_| !css::overflow_clips(&boxes[root as usize].style));
    let is_cut = css::overflow_hides_width(&boxes[holder.unwrap_or(root as usize)].style);

    Some(Layout {
        width: match is_cut {
            true => viewport.width,
            false => overflow.right().max(viewport.width),
        },
        height: overflow.bottom().max(viewport.height),
        boxes,
        root,
        fixed,
        viewport,
        index: OnceCell::new(),
    })
}

impl Engine<'_> {
    fn mark_body(&mut self, root: BoxId) {
        let is_body = |id: &BoxId| {
            let entry = self.at(*id);

            !entry.generated && entry.node.and_then(|node| self.dom.element(node)).is_some_and(|element| element.tag() == "body")
        };
        if let Some(body) = self.at(root).children.iter().copied().find(is_body) {
            self.at_mut(body).is_body = true;
        }
    }

    fn clips(&self, id: BoxId) -> bool {
        css::overflow_clips(&self.at(id).style) && !gives_overflow_away(&self.boxes, id)
    }

    fn at(&self, id: BoxId) -> &LayoutBox {
        &self.boxes[id as usize]
    }

    fn at_mut(&mut self, id: BoxId) -> &mut LayoutBox {
        &mut self.boxes[id as usize]
    }

    fn place(&mut self, id: BoxId, origin: BoxId, x: f32, y: f32) {
        let entry = self.at_mut(id);
        entry.origin = Some(origin);
        entry.x = x;
        entry.y = y;
    }
}

fn fresh_style(
    entry: &LayoutBox,
    dom: &Dom,
    styles: &StyleEngine,
    old_parent: &Arc<ComputedValues>,
    new_parent: &Arc<ComputedValues>,
) -> Option<Arc<ComputedValues>> {
    if entry.parent.is_some() && Arc::ptr_eq(&entry.style, old_parent) {
        return Some(new_parent.clone());
    }

    let element = entry.node.and_then(|node| dom.element(node));
    let Some(pseudo) = &entry.pseudo else {
        return element.and_then(crate::style::computed);
    };

    match pseudo {
        PseudoElement::Before | PseudoElement::After => crate::style::pseudo_style(element?, pseudo.clone()),
        _ if Arc::ptr_eq(old_parent, new_parent) => None,
        PseudoElement::Marker | PseudoElement::Backdrop => styles.part_style(dom, entry.node?, pseudo.clone(), new_parent),
        _ => Some(styles.anonymous(new_parent, pseudo.clone())),
    }
}

impl Layout {
    pub fn clips(&self, id: BoxId) -> bool {
        css::overflow_clips(&self.get(id).style) && !gives_overflow_away(&self.boxes, id)
    }

    pub fn scrolls(&self, id: BoxId) -> bool {
        css::overflow_scrolls(&self.get(id).style) && !gives_overflow_away(&self.boxes, id)
    }

    pub fn get(&self, id: BoxId) -> &LayoutBox {
        &self.boxes[id as usize]
    }

    pub fn field_box(&self, node: NodeId) -> Option<BoxId> {
        let index = self.boxes.iter().position(|entry| entry.node == Some(node) && entry.inline.is_some())?;

        Some(index as BoxId)
    }

    pub fn restyle(&mut self, dom: &Dom, styles: &StyleEngine, images: &dyn ImageSizes) {
        let before = self.get(self.root).style.clone();
        let mut pending = vec![(self.root, before.clone(), before)];
        let mut moved = false;
        while let Some((id, old_parent, new_parent)) = pending.pop() {
            let entry = self.get(id);
            let old = entry.style.clone();
            let fresh = fresh_style(entry, dom, styles, &old_parent, &new_parent).unwrap_or_else(|| old.clone());
            moved |= crate::effects::moves(&old) || crate::effects::moves(&fresh);
            pending.extend(entry.children.iter().map(|child| (*child, old.clone(), fresh.clone())));
            self.boxes[id as usize].style = fresh;
        }

        if !moved {
            return;
        }

        let boxes = std::mem::take(&mut self.boxes);
        let mut engine = Engine { boxes, dom, styles, images, viewport: self.viewport, quirks: false, heights: HashMap::new() };
        engine.measure_overflow(self.root);
        self.boxes = engine.boxes;
    }

    pub fn refresh_field(&mut self, dom: &Dom, styles: &StyleEngine, images: &dyn ImageSizes, node: NodeId) -> bool {
        let text = dom.element(node).and_then(|element| build::control_text(dom, node, element));
        let (Some(id), Some(text)) = (self.field_box(node), text) else {
            return false;
        };

        let [child] = self.get(id).children[..] else {
            return false;
        };

        let boxes = std::mem::take(&mut self.boxes);
        let mut engine = Engine { boxes, dom, styles, images, viewport: self.viewport, quirks: false, heights: HashMap::new() };
        engine.at_mut(child).kind = Kind::Text(text.into());
        engine.relayout_inline(id);
        self.boxes = engine.boxes;

        true
    }

    pub fn box_for(&self, node: NodeId) -> Option<BoxId> {
        let index = self.index.get_or_init(|| {
            let owners = self.boxes.iter().enumerate().filter(|(_, entry)| !entry.generated);
            let mut index: Vec<_> = owners.filter_map(|(id, entry)| Some((entry.node?, id as BoxId))).collect();
            index.sort_unstable();
            index.shrink_to_fit();

            index
        });
        let at = index.partition_point(|(known, _)| *known < node);

        index.get(at).filter(|(known, _)| *known == node).map(|(_, id)| *id)
    }

    pub fn page_rect(&self, id: BoxId) -> Rect {
        let entry = self.get(id);
        let mut rect = Rect::new(entry.x, entry.y, entry.w, entry.h);
        let mut origin = entry.origin;
        while let Some(current) = origin {
            let parent = self.get(current);
            rect = rect.shift(parent.x, parent.y);
            origin = parent.origin;
        }

        rect
    }
}

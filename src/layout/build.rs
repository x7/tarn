use std::collections::HashMap;
use std::rc::Rc;

use servo_arc::Arc;
use stylo_dom::ElementState;
use style::Atom;
use style::counter_style::CounterStyle;
use style::properties::ComputedValues;
use style::selector_parser::PseudoElement;
use style::values::computed::Image;
use style::values::generics::counters::{Content, ContentItem};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

use crate::canvas::Rect;
use crate::dom::{Element, NodeId};
use crate::style::{computed, pseudo_style};

use super::css;
use super::{BoxId, Bullet, Engine, Kind, LayoutBox, Level};

#[derive(Default)]
struct Counters {
    scopes: HashMap<Atom, Vec<(u32, i32)>>,
    depth: u32,
}

impl Counters {
    fn reset(&mut self, name: &Atom, value: i32) {
        let depth = self.depth;
        let scopes = self.scopes.entry(name.clone()).or_default();
        scopes.retain(|(scope, _)| *scope < depth);
        scopes.push((depth, value));
    }

    fn current(&mut self, name: &Atom) -> &mut i32 {
        let depth = self.depth;
        let scopes = self.scopes.entry(name.clone()).or_default();
        if scopes.is_empty() {
            scopes.push((depth, 0));
        }

        &mut scopes.last_mut().unwrap().1
    }

    fn values(&self, name: &Atom) -> Vec<i32> {
        self.scopes.get(name).map(|scopes| scopes.iter().map(|scope| scope.1).collect()).unwrap_or_default()
    }

    fn leave(&mut self) {
        let depth = self.depth;
        for scopes in self.scopes.values_mut() {
            scopes.retain(|(scope, _)| *scope <= depth);
        }

        self.depth -= 1;
    }
}

const ON_TOP: ElementState = ElementState::MODAL.union(ElementState::POPOVER_OPEN).union(ElementState::FULLSCREEN);

struct Builder<'e, 'a> {
    engine: &'e mut Engine<'a>,
    counters: Counters,
    anonymous: HashMap<(usize, u8), Arc<ComputedValues>>,
    list_item: Atom,
    top: Vec<BoxId>,
}

impl Engine<'_> {
    pub fn build(&mut self) -> Option<BoxId> {
        let node = self.dom.document_element()?;
        let mut builder = Builder {
            engine: self,
            counters: Counters::default(),
            anonymous: HashMap::new(),
            list_item: Atom::from("list-item"),
            top: Vec::new(),
        };
        let mut roots = Vec::new();
        builder.element(node, &mut roots);
        let root = *roots.first()?;
        self.at_mut(root).level = Level::Block;
        self.note_heights(root);

        Some(root)
    }

    fn note_heights(&mut self, id: BoxId) -> bool {
        let mut follows = false;
        for child in self.at(id).children.clone() {
            follows |= self.note_heights(child);
        }

        self.at_mut(id).follows_height = follows;
        let entry = self.at(id);
        let is_seen_through = self.quirks || entry.node.is_none() || !matches!(entry.kind, Kind::Block | Kind::Flex | Kind::Grid);

        css::follows_height(&entry.style) || (follows && is_seen_through)
    }

    pub fn is_blank(&self, id: BoxId) -> bool {
        let entry = self.at(id);
        match &entry.kind {
            Kind::Text(text) => {
                let keeps = entry.style.get_inherited_text().white_space_collapse
                    != style::computed_values::white_space_collapse::T::Collapse;

                !keeps && text.chars().all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0c'))
            }
            _ => false,
        }
    }
}

fn number_attr(element: Option<&Element>, name: &str, fallback: i32) -> i32 {
    element.and_then(|element| element.attr(name)).and_then(|value| value.trim().parse().ok()).unwrap_or(fallback)
}

impl Builder<'_, '_> {
    fn push(&mut self, node: Option<NodeId>, style: Arc<ComputedValues>, kind: Kind, level: Level) -> BoxId {
        self.engine.boxes.push(LayoutBox {
            node,
            parent: None,
            origin: None,
            children: Vec::new(),
            style,
            kind,
            level,
            generated: false,
            pseudo: None,
            inline_children: false,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            border: [0.0; 4],
            padding: [0.0; 4],
            collapsed: None,
            inline: None,
            overflow: Rect::default(),
            scrollable: (0.0, 0.0),
            tail: Default::default(),
            captions: (0.0, 0.0),
            limits: None,
            measured: None,
            follows_height: false,
            is_body: false,
            lets_out: false,
        });

        self.engine.boxes.len() as BoxId - 1
    }

    fn anonymous(&mut self, parent: &Arc<ComputedValues>, kind: Kind, node: Option<NodeId>) -> BoxId {
        let pseudo = match kind {
            Kind::Table => PseudoElement::ServoAnonymousTable,
            Kind::Row => PseudoElement::ServoAnonymousTableRow,
            Kind::Cell { .. } => PseudoElement::ServoAnonymousTableCell,
            _ => PseudoElement::ServoAnonymousBox,
        };
        let key = (&**parent as *const ComputedValues as usize, pseudo.index() as u8);
        let style = match self.anonymous.get(&key) {
            Some(style) => style.clone(),
            None => {
                let style = self.engine.styles.anonymous(parent, pseudo.clone());
                self.anonymous.insert(key, style.clone());

                style
            }
        };
        let id = self.push(node, style, kind, Level::Block);
        self.stand_for(id, pseudo);

        id
    }

    fn element(&mut self, node: NodeId, out: &mut Vec<BoxId>) {
        let dom = self.engine.dom;
        let Some(element) = dom.element(node) else {
            return;
        };

        let Some(style) = computed(element) else {
            return;
        };

        let display = style.get_box().display;
        if display.is_none() {
            return;
        }

        self.counters.depth += 1;
        self.apply_counters(element, &style);
        if display.is_contents() {
            self.contents(node, element, &style, out);
            self.counters.leave();
            return;
        }

        let level = css::level_of(&style);
        let is_on_top = level == Level::Out && element.state.intersects(ON_TOP);
        if is_on_top {
            let mut top = std::mem::take(&mut self.top);
            self.backdrop(node, &style, &mut top);
            self.top.splice(0..0, top);
        }

        let kind = self.kind_of(node, element, &style, level);
        let holds_children = !matches!(kind, Kind::Image(_) | Kind::Control | Kind::Break | Kind::Column(_));
        let id = self.push(Some(node), style.clone(), kind, level);
        match is_on_top {
            true => self.top.push(id),
            false => out.push(id),
        }

        if holds_children {
            let mut kids = Vec::new();
            if display.is_list_item() {
                self.marker(node, &style, &mut kids);
            }

            self.contents(node, element, &style, &mut kids);
            if Some(node) == dom.document_element() {
                kids.append(&mut self.top);
            }

            self.adopt(id, kids);
        }

        self.counters.leave();
    }

    fn apply_counters(&mut self, element: &Element, style: &ComputedValues) {
        let counters = style.get_counters();
        let list_item = self.list_item.clone();
        if matches!(element.tag(), "ol" | "ul" | "menu" | "dir") {
            self.counters.reset(&list_item, number_attr(Some(element), "start", 1) - 1);
        }

        for pair in counters.counter_reset.iter() {
            self.counters.reset(&pair.name.0, pair.value);
        }

        let mut explicit = false;
        for pair in counters.counter_increment.iter() {
            explicit |= pair.name.0 == list_item;
            *self.counters.current(&pair.name.0) += pair.value;
        }

        if style.get_box().display.is_list_item() && !explicit {
            *self.counters.current(&list_item) += 1;
        }

        if element.tag() == "li" && element.has_attr("value") {
            *self.counters.current(&list_item) = number_attr(Some(element), "value", 1);
        }

        for pair in counters.counter_set.iter() {
            *self.counters.current(&pair.name.0) = pair.value;
        }
    }

    fn kind_of(&mut self, node: NodeId, element: &Element, style: &ComputedValues, level: Level) -> Kind {
        match element.tag() {
            "br" => return Kind::Break,
            "img" => {
                let source = image_source(element);
                if let Some(url) = source.filter(|url| !self.engine.images.has_failed(url)) {
                    return Kind::Image(url);
                }
            }
            "svg" => return Kind::Image(format!("inline-svg:{}", node.raw()).into()),
            "input" if element.is_checkable() => return Kind::Control,
            "input" if matches!(element.input_type(), "image") => {
                return image_source(element).map_or(Kind::Control, Kind::Image);
            }
            "video" => {
                let film: Rc<str> = format!("film:{}", node.raw()).into();
                let is_shown = self.engine.images.natural_size(&film).is_some();
                let poster = image_source(element).filter(|url| !is_shown && !self.engine.images.has_failed(url));

                return Kind::Image(poster.unwrap_or(film));
            }
            "canvas" => return Kind::Image(format!("canvas:{}", node.raw()).into()),
            "audio" | "iframe" | "object" | "embed" | "progress" | "meter" => return Kind::Control,
            _ => {}
        }

        let display = style.get_box().display;
        let element = Some(element);
        match display.inside() {
            DisplayInside::Flex => return Kind::Flex,
            DisplayInside::Grid => return Kind::Grid,
            DisplayInside::Table => return Kind::Table,
            DisplayInside::TableRowGroup | DisplayInside::TableHeaderGroup | DisplayInside::TableFooterGroup => {
                return Kind::RowGroup;
            }
            DisplayInside::TableRow => return Kind::Row,
            DisplayInside::TableCell => {
                return Kind::Cell {
                    columns: number_attr(element, "colspan", 1).clamp(1, 1000) as u16,
                    rows: number_attr(element, "rowspan", 1).clamp(0, 65534) as u16,
                };
            }
            DisplayInside::TableColumn => return Kind::Column(number_attr(element, "span", 1).clamp(1, 1000) as u16),
            DisplayInside::TableColumnGroup => return Kind::Column(0),
            _ => {}
        }

        if display.outside() == DisplayOutside::TableCaption {
            return Kind::Caption;
        }

        match level == Level::Inline && display.inside() == DisplayInside::Flow {
            true => Kind::Inline,
            false => Kind::Block,
        }
    }

    fn contents(&mut self, node: NodeId, element: &Element, style: &Arc<ComputedValues>, out: &mut Vec<BoxId>) {
        self.generated(node, element, PseudoElement::Before, out);
        match control_text(self.engine.dom, node, element) {
            Some(text) => {
                let id = self.push(Some(node), style.clone(), Kind::Text(text.into()), Level::Inline);
                self.engine.at_mut(id).generated = true;
                out.push(id);
            }
            None => self.dom_children(node, element, style, out),
        }

        self.generated(node, element, PseudoElement::After, out);
    }

    fn dom_children(&mut self, node: NodeId, element: &Element, style: &Arc<ComputedValues>, out: &mut Vec<BoxId>) {
        if element.tag() == "img" {
            let alt = element.attr("alt").unwrap_or("");
            out.push(self.push(Some(node), style.clone(), Kind::Text(alt.into()), Level::Inline));
            return;
        }

        let dom = self.engine.dom;
        let is_shut = element.tag() == "details" && !element.has_attr("open");
        for child in dom.flat_children(node).filter(|child| !is_shut || dom.node(*child).tag() == "summary") {
            match dom.node(child).text() {
                Some(text) => out.push(self.push(Some(child), style.clone(), Kind::Text(text.into()), Level::Inline)),
                None => self.element(child, out),
            }
        }
    }

    fn generated(&mut self, node: NodeId, element: &Element, pseudo: PseudoElement, out: &mut Vec<BoxId>) {
        let Some(style) = pseudo_style(element, pseudo) else {
            return;
        };

        let display = style.get_box().display;
        let Content::Items(items) = &style.get_counters().content else {
            return;
        };

        if display.is_none() {
            return;
        }

        for pair in style.get_counters().counter_reset.iter() {
            self.counters.reset(&pair.name.0, pair.value);
        }

        for pair in style.get_counters().counter_increment.iter() {
            *self.counters.current(&pair.name.0) += pair.value;
        }

        let mut kids = Vec::new();
        let mut text = String::new();
        for item in items.items.iter() {
            match item {
                ContentItem::String(value) => text.push_str(value),
                ContentItem::Counter(name, counter_style) => {
                    let value = *self.counters.current(&name.0);
                    text.push_str(&format_counter(value, counter_style));
                }
                ContentItem::Counters(name, separator, counter_style) => {
                    let parts: Vec<_> =
                        self.counters.values(&name.0).iter().map(|value| format_counter(*value, counter_style)).collect();
                    text.push_str(&parts.join(separator));
                }
                ContentItem::OpenQuote => text.push('\u{201c}'),
                ContentItem::CloseQuote => text.push('\u{201d}'),
                ContentItem::Image(image) => {
                    if let Some(url) = image_url(image) {
                        kids.push(self.push(Some(node), style.clone(), Kind::Image(url), Level::Inline));
                    }
                }
                _ => {}
            }
        }

        if !text.is_empty() {
            kids.push(self.push(Some(node), style.clone(), Kind::Text(text.into()), Level::Inline));
        }

        for kid in &kids {
            self.engine.at_mut(*kid).generated = true;
        }

        let level = css::level_of(&style);
        let kind = match (display.inside(), level) {
            (DisplayInside::Flex, _) => Kind::Flex,
            (DisplayInside::Grid, _) => Kind::Grid,
            (DisplayInside::Table, _) => Kind::Table,
            (DisplayInside::Flow, Level::Inline) => Kind::Inline,
            _ => Kind::Block,
        };
        let id = self.push(Some(node), style, kind, level);
        self.stand_for(id, pseudo);
        self.adopt(id, kids);
        out.push(id);
    }

    fn stand_for(&mut self, id: BoxId, pseudo: PseudoElement) {
        let entry = self.engine.at_mut(id);
        entry.generated = true;
        entry.pseudo = Some(pseudo);
    }

    fn backdrop(&mut self, node: NodeId, style: &Arc<ComputedValues>, out: &mut Vec<BoxId>) {
        let dom = self.engine.dom;
        let Some(style) = self.engine.styles.part_style(dom, node, PseudoElement::Backdrop, style) else {
            return;
        };

        let level = css::level_of(&style);
        if style.get_box().display.is_none() || level != Level::Out {
            return;
        }

        let id = self.push(Some(node), style, Kind::Block, level);
        self.stand_for(id, PseudoElement::Backdrop);
        out.push(id);
    }

    fn marker(&mut self, node: NodeId, style: &Arc<ComputedValues>, out: &mut Vec<BoxId>) {
        let dom = self.engine.dom;
        let list = style.get_list();
        let marker_style = self.engine.styles.part_style(dom, node, PseudoElement::Marker, style).unwrap_or_else(|| style.clone());
        let image = image_url(&list.list_style_image);
        let value = *self.counters.current(&self.list_item.clone());
        let custom = match &marker_style.get_counters().content {
            Content::Items(items) => Some(items.items.iter().filter_map(content_string).collect::<String>()),
            Content::None => return,
            Content::Normal => None,
        };
        let name = &list.list_style_type.0;
        let (bullet, text) = match (custom, list_symbol(name)) {
            (Some(text), _) => (Bullet::Text, text),
            (None, Some(bullet)) => (bullet, String::new()),
            (None, None) if counter_name(name).starts_with("disclosure-") => {
                (Bullet::Text, disclosure_symbol(&counter_name(name)).to_string())
            }
            (None, None) => {
                let label = format_counter(value, name);
                if label.is_empty() && image.is_none() {
                    return;
                }

                (Bullet::Text, format!("{label}. "))
            }
        };
        let inside = list.list_style_position == style::computed_values::list_style_position::T::Inside;
        let inline_text = match bullet {
            Bullet::Text => text,
            Bullet::Disc => "\u{2022} ".to_string(),
            Bullet::Circle => "\u{25e6} ".to_string(),
            Bullet::Square => "\u{25aa} ".to_string(),
        };

        if inside {
            let id = self.push(Some(node), marker_style, Kind::Text(inline_text.into()), Level::Inline);
            self.stand_for(id, PseudoElement::Marker);
            out.push(id);
            return;
        }

        let kind = match image.is_some() {
            true => Kind::Marker(Bullet::Text),
            false => Kind::Marker(bullet),
        };
        let id = self.push(Some(node), marker_style.clone(), kind.clone(), Level::Out);
        self.stand_for(id, PseudoElement::Marker);
        let content = match image {
            Some(url) => Some(Kind::Image(url)),
            None => (kind == Kind::Marker(Bullet::Text)).then_some(Kind::Text(inline_text.into())),
        };
        if let Some(content) = content {
            let kid = self.push(Some(node), marker_style, content, Level::Inline);
            self.engine.at_mut(kid).generated = true;
            self.adopt(id, vec![kid]);
        }

        out.push(id);
    }

    fn adopt(&mut self, parent: BoxId, kids: Vec<BoxId>) {
        let kind = self.engine.at(parent).kind.clone();
        let kids = match kind {
            Kind::Inline => kids,
            Kind::Table => self.wrap(parent, kids, is_table_child, Kind::Row),
            Kind::RowGroup => self.wrap(parent, kids, |kind| *kind == Kind::Row, Kind::Row),
            Kind::Row => {
                self.wrap(parent, kids, |kind| matches!(kind, Kind::Cell { .. }), Kind::Cell { columns: 1, rows: 1 })
            }
            Kind::Flex | Kind::Grid => self.flex_items(parent, kids),
            _ => {
                let kids = self.wrap_loose_table_parts(parent, kids);

                self.flow_children(parent, kids)
            }
        };

        for kid in &kids {
            self.engine.at_mut(*kid).parent = Some(parent);
        }

        self.engine.at_mut(parent).children = kids;
    }

    fn wrap(&mut self, parent: BoxId, kids: Vec<BoxId>, fits: fn(&Kind) -> bool, wrapper: Kind) -> Vec<BoxId> {
        let mut result = Vec::new();
        let mut loose = Vec::new();
        for kid in kids {
            if fits(&self.engine.at(kid).kind) {
                self.wrap_loose(parent, &mut loose, &wrapper, &mut result);
                result.push(kid);
                continue;
            }

            if !self.engine.is_blank(kid) {
                loose.push(kid);
            }
        }

        self.wrap_loose(parent, &mut loose, &wrapper, &mut result);

        result
    }

    fn wrap_loose(&mut self, parent: BoxId, loose: &mut Vec<BoxId>, wrapper: &Kind, result: &mut Vec<BoxId>) {
        if loose.is_empty() {
            return;
        }

        let style = self.engine.at(parent).style.clone();
        let node = self.engine.at(parent).node;
        let id = self.anonymous(&style, wrapper.clone(), node);
        self.adopt(id, std::mem::take(loose));
        result.push(id);
    }

    fn wrap_loose_table_parts(&mut self, parent: BoxId, kids: Vec<BoxId>) -> Vec<BoxId> {
        let is_part = |kind: &Kind| matches!(kind, Kind::Row | Kind::RowGroup | Kind::Cell { .. });
        if !kids.iter().any(|kid| is_part(&self.engine.at(*kid).kind)) {
            return kids;
        }

        let mut result = Vec::new();
        let mut loose = Vec::new();
        for kid in kids {
            let joins = is_part(&self.engine.at(kid).kind) || (!loose.is_empty() && self.engine.is_blank(kid));
            if joins {
                loose.push(kid);
                continue;
            }

            self.wrap_loose(parent, &mut loose, &Kind::Table, &mut result);
            result.push(kid);
        }

        self.wrap_loose(parent, &mut loose, &Kind::Table, &mut result);

        result
    }

    fn flex_items(&mut self, parent: BoxId, kids: Vec<BoxId>) -> Vec<BoxId> {
        let mut result = Vec::new();
        let mut loose = Vec::new();
        for kid in kids {
            if matches!(self.engine.at(kid).kind, Kind::Text(_)) {
                loose.push(kid);
                continue;
            }

            self.wrap_text_run(parent, &mut loose, &mut result);
            let entry = self.engine.at_mut(kid);
            if entry.level != Level::Out {
                entry.level = Level::Block;
            }

            if entry.kind == Kind::Inline {
                entry.kind = Kind::Block;
                let inner = std::mem::take(&mut entry.children);
                self.adopt(kid, inner);
            }

            result.push(kid);
        }

        self.wrap_text_run(parent, &mut loose, &mut result);

        result
    }

    fn wrap_text_run(&mut self, parent: BoxId, run: &mut Vec<BoxId>, result: &mut Vec<BoxId>) {
        if run.iter().all(|kid| self.engine.is_blank(*kid)) {
            run.clear();
            return;
        }

        self.wrap_loose(parent, run, &Kind::Block, result);
    }

    fn flow_children(&mut self, parent: BoxId, kids: Vec<BoxId>) -> Vec<BoxId> {
        let level = |engine: &Engine, kid: BoxId| engine.at(kid).level;
        let has_blocks = kids.iter().any(|kid| level(self.engine, *kid) == Level::Block);
        let has_inlines = kids.iter().any(|kid| level(self.engine, *kid) == Level::Inline && !self.engine.is_blank(*kid));
        if !has_blocks && has_inlines {
            self.engine.at_mut(parent).inline_children = true;

            return kids;
        }

        if !has_blocks {
            return kids.into_iter().filter(|kid| level(self.engine, *kid) != Level::Inline).collect();
        }

        let mut result = Vec::new();
        let mut run = Vec::new();
        for kid in kids {
            let joins = match level(self.engine, kid) {
                Level::Block => false,
                Level::Inline => true,
                _ => run.iter().any(|other| !self.engine.is_blank(*other)),
            };
            if joins {
                run.push(kid);
                continue;
            }

            self.wrap_text_run(parent, &mut run, &mut result);
            result.push(kid);
        }

        self.wrap_text_run(parent, &mut run, &mut result);

        result
    }
}

fn is_table_child(kind: &Kind) -> bool {
    matches!(kind, Kind::Row | Kind::RowGroup | Kind::Caption | Kind::Column(_))
}

fn content_string<I>(item: &ContentItem<I>) -> Option<&str> {
    match item {
        ContentItem::String(text) => Some(text),
        _ => None,
    }
}

pub fn image_url(image: &Image) -> Option<Rc<str>> {
    match image {
        Image::Url(url) => url.url().map(|url| url.as_str().into()),
        Image::ImageSet(set) => set.items.get(set.selected_index).and_then(|item| image_url(&item.image)),
        _ => None,
    }
}

pub fn image_source(element: &Element) -> Option<Rc<str>> {
    let name = match element.tag() {
        "video" => "poster",
        _ => "src",
    };

    element.attr(name).filter(|address| !address.trim().is_empty()).map(Rc::from)
}

pub fn control_text(dom: &crate::dom::Dom, node: NodeId, element: &Element) -> Option<String> {
    let with_placeholder = |value: &str| match value.is_empty() {
        true => element.attr("placeholder").filter(|text| !text.is_empty()).unwrap_or("\u{200b}").to_string(),
        false => value.to_string(),
    };

    match element.tag() {
        "input" => match element.input_type() {
            "submit" => Some(element.attr("value").unwrap_or("Submit").to_string()),
            "reset" => Some(element.attr("value").unwrap_or("Reset").to_string()),
            "button" => Some(element.attr("value").unwrap_or("").to_string()),
            "password" if !element.field_value().is_empty() => {
                Some("\u{2022}".repeat(element.field_value().chars().count()))
            }
            "file" => Some("Choose file".to_string()),
            _ => Some(with_placeholder(element.field_value())),
        },
        "textarea" => {
            let value = element.form_value.as_deref().map(str::to_string).unwrap_or_else(|| dom.text_content(node));

            Some(with_placeholder(&value))
        }
        "select" => {
            let chosen = selected_options(dom, node);
            if element.takes_many() && chosen.len() != 1 {
                return Some(format!("{} selected", chosen.len()));
            }

            let selected = *chosen.first()?;

            Some(dom.text_content(selected).split_whitespace().collect::<Vec<_>>().join(" "))
        }
        _ => None,
    }
}

pub fn option_value(dom: &crate::dom::Dom, option: NodeId) -> String {
    let value = dom.element(option).and_then(|element| element.attr("value")).map(str::to_string);

    value.unwrap_or_else(|| dom.text_content(option).split_ascii_whitespace().collect::<Vec<_>>().join(" "))
}

pub fn is_barred(dom: &crate::dom::Dom, option: NodeId) -> bool {
    let is_off = |node: NodeId| dom.element(node).is_some_and(|element| element.has_attr("disabled"));

    is_off(option) || dom.closest(option, |element| element.tag() == "optgroup").is_some_and(is_off)
}

pub fn selected_option(dom: &crate::dom::Dom, select: NodeId) -> Option<NodeId> {
    let options: Vec<_> = dom.descendants(select).filter(|node| dom.node(*node).tag() == "option").collect();
    let choice_of = |node: NodeId| dom.element(node).and_then(|element| element.picked);
    let picked = options.iter().copied().rfind(|option| dom.element(*option).is_some_and(|element| element.is_picked()));
    let was_emptied = choice_of(select) == Some(false) && options.iter().all(|option| choice_of(*option).is_some());
    if picked.is_some() || was_emptied {
        return picked;
    }

    options.into_iter().find(|option| !is_barred(dom, *option))
}

pub fn selected_options(dom: &crate::dom::Dom, select: NodeId) -> Vec<NodeId> {
    let is_picked = |node: &NodeId| dom.element(*node).is_some_and(|element| element.is_picked());

    match dom.element(select).is_some_and(|element| element.takes_many()) {
        true => dom.descendants(select).filter(is_picked).collect(),
        false => selected_option(dom, select).into_iter().collect(),
    }
}

fn counter_name(style: &CounterStyle) -> String {
    match style {
        CounterStyle::None => "none".to_string(),
        CounterStyle::Name(name) => name.0.to_string(),
        CounterStyle::String(text) => format!("\"{}", **text),
        _ => "decimal".to_string(),
    }
}

fn disclosure_symbol(name: &str) -> &'static str {
    match name {
        "disclosure-open" => "\u{25be} ",
        _ => "\u{25b8} ",
    }
}

fn list_symbol(style: &CounterStyle) -> Option<Bullet> {
    match counter_name(style).as_str() {
        "disc" => Some(Bullet::Disc),
        "circle" => Some(Bullet::Circle),
        "square" => Some(Bullet::Square),
        _ => None,
    }
}

fn format_counter(value: i32, style: &CounterStyle) -> String {
    let name = counter_name(style);
    if let Some(text) = name.strip_prefix('"') {
        return text.to_string();
    }

    match name.as_str() {
        "none" => String::new(),
        "disc" => "\u{2022}".to_string(),
        "circle" => "\u{25e6}".to_string(),
        "square" => "\u{25aa}".to_string(),
        "decimal-leading-zero" => format!("{value:02}"),
        "lower-alpha" | "lower-latin" => alphabetic(value, 'a', 26),
        "upper-alpha" | "upper-latin" => alphabetic(value, 'A', 26),
        "lower-greek" => alphabetic(value, '\u{3b1}', 24),
        "lower-roman" => roman(value).to_lowercase(),
        "upper-roman" => roman(value),
        _ => value.to_string(),
    }
}

fn alphabetic(value: i32, first: char, count: u32) -> String {
    if value <= 0 {
        return value.to_string();
    }

    let mut rest = value as u32;
    let mut letters = Vec::new();
    while rest > 0 {
        rest -= 1;
        let mut code = first as u32 + rest % count;
        if first == '\u{3b1}' && rest % count >= 17 {
            code += 1;
        }

        letters.push(char::from_u32(code).unwrap_or('?'));
        rest /= count;
    }

    letters.iter().rev().collect()
}

fn roman(value: i32) -> String {
    const PARTS: [(i32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    if !(1..4000).contains(&value) {
        return value.to_string();
    }

    let mut rest = value;
    let mut result = String::new();
    for (amount, letters) in PARTS {
        while rest >= amount {
            result.push_str(letters);
            rest -= amount;
        }
    }

    result
}

use html5ever::LocalName;
use ::style::stylesheets::{DocumentStyleSheet, Origin};
use stylo_dom::ElementState;
use url::Url;

use crate::canvas::Rect;
use crate::effects;
use crate::dom::{Dom, NodeData, NodeId, ROOT};
use crate::layout::{self, BoxId, Kind, LEFT, Level, TOP};
use crate::messages::{Action, Change, FromPage};
use crate::page::Page;
use crate::style::{self, Damage, StyleEngine};

const HIDDEN_TAGS: [&str; 6] = ["script", "style", "noscript", "template", "head", "title"];

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn byte_offset(text: &str, units: usize) -> usize {
    let mut count = 0;
    for (at, ch) in text.char_indices() {
        if count >= units {
            return at;
        }

        count += ch.len_utf16();
    }

    text.len()
}

enum Edit {
    Added(NodeId),
    Removed { was_shown: bool, after: Option<NodeId> },
    Inside,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Start,
    Center,
    End,
    Nearest,
    Needed,
}

impl Align {
    pub fn named(name: &str) -> Align {
        match name {
            "center" => Align::Center,
            "end" => Align::End,
            "nearest" => Align::Nearest,
            "needed" => Align::Needed,
            _ => Align::Start,
        }
    }

    fn step(self, (from, to): (f32, f32), (low, high): (f32, f32)) -> f32 {
        let (start, end) = (from - low, to - high);
        let is_seen = start >= -0.5 && end <= 0.5;
        let is_large = to - from > high - low;
        match self {
            Align::Center => (start + end) / 2.0,
            Align::End => end,
            Align::Nearest | Align::Needed if is_seen => 0.0,
            Align::Needed if !is_large => (start + end) / 2.0,
            Align::Nearest if start > 0.0 && !is_large => end,
            _ => start,
        }
    }
}

fn nudge(rect: &Rect, port: &Rect, down: Align, across: Align) -> (f32, f32) {
    let dx = across.step((rect.x, rect.right()), (port.x, port.right()));
    let dy = down.step((rect.y, rect.bottom()), (port.y, port.bottom()));

    (dx, dy)
}

fn is_fixed(entry: &layout::LayoutBox) -> bool {
    entry.style.get_box().position == ::style::computed_values::position::T::Fixed && !entry.is_anonymous()
}

impl Page {
    pub(crate) fn is_connected(&self, node: NodeId) -> bool {
        self.dom.is_ancestor(ROOT, node)
    }

    pub(crate) fn is_shown(&self, node: NodeId) -> bool {
        let holder = match &self.dom.node(node).data {
            NodeData::Element(_) => Some(node),
            NodeData::Text(_) => self.dom.node(node).parent,
            NodeData::Comment(_) => return false,
            _ => return true,
        };
        let Some(element) = holder.and_then(|holder| self.dom.element(holder)) else {
            return true;
        };

        let is_special = matches!(element.tag(), "option" | "optgroup" | "source" | "param" | "slot");

        is_special || style::computed(element).is_some_and(|style| !style.get_box().display.is_none())
    }

    fn tree_changed(&mut self, parent: NodeId, edit: Edit) {
        match edit {
            Edit::Added(child) if self.dom.node(child).tag() != "legend" => self.settle_sections(child),
            Edit::Removed { .. } if self.dom.node(parent).tag() != "fieldset" => {}
            _ => self.settle_sections(parent),
        }

        if parent != ROOT && !self.is_connected(parent) {
            return;
        }

        match self.dom.node(parent).tag() {
            "style" => self.adopt_sheet(parent),
            "title" => self.title = self.dom.title().unwrap_or_default(),
            _ => {}
        }

        self.dom.slots_stale |= !self.dom.hosts.is_empty();
        let is_shown = match edit {
            Edit::Added(child) => {
                self.styles.note_child(&self.dom, parent, Some(child), self.dom.node(child).next);
                self.added.push(child);

                false
            }
            Edit::Removed { was_shown, after } => {
                self.styles.note_child(&self.dom, parent, None, after);

                was_shown
            }
            Edit::Inside => {
                self.styles.note_children(&self.dom, parent);

                self.is_shown(parent)
            }
        };
        if is_shown {
            self.damage = Damage::Relayout;
        }

        self.restyle = true;
        self.moved();
    }

    fn drop_detached(&mut self) {
        let gone = |node: Option<NodeId>, page: &Page| node.is_some_and(|node| !page.is_connected(node));
        if gone(self.hover, self) {
            self.hover = None;
        }

        if gone(self.active, self) {
            self.active = None;
        }

        if gone(self.focused(), self) {
            self.focus = None;
        }

        self.drop_lost_sheets();
    }

    pub(crate) fn drop_lost_sheets(&mut self) {
        for index in 0..self.sheets.len() {
            let is_lost = !self.dom.contains(self.sheets[index].node) || !self.is_connected(self.sheets[index].node);
            if self.sheets[index].sheet.is_some() && is_lost {
                self.sheets[index].sheet = None;
                self.sheets_changed = true;
            }
        }
    }

    pub fn insert_node(&mut self, parent: NodeId, child: NodeId, before: Option<NodeId>) {
        if parent == child || self.dom.is_ancestor(child, parent) || self.dom.node(parent).text().is_some() {
            return;
        }

        if matches!(self.dom.node(child).data, NodeData::Fragment) {
            for inner in self.dom.children(child).collect::<Vec<_>>() {
                self.insert_node(parent, inner, before);
            }

            return;
        }

        let old = self.dom.node(child).parent;
        let was_connected = old.is_some() && self.is_connected(child);
        if let Some(old) = old {
            let edit = self.removal_of(child);
            self.dom.detach(child);
            self.tree_changed(old, edit);
        }

        let sibling = before.filter(|sibling| self.dom.contains(*sibling) && self.dom.node(*sibling).parent == Some(parent));
        match sibling {
            Some(sibling) => self.dom.insert_before(sibling, child),
            None => self.dom.append(parent, child),
        }

        let is_live = self.is_connected(parent);
        if is_live && !was_connected {
            self.adopt_subtree(child);
            self.start_scripts(child);
        }

        if was_connected && !is_live {
            self.drop_detached();
        }

        self.sheets_changed |= was_connected && is_live && self.holds_sheet(child);
        self.tree_changed(parent, Edit::Added(child));
    }

    fn removal_of(&self, node: NodeId) -> Edit {
        Edit::Removed { was_shown: self.is_shown(node), after: self.dom.node(node).next }
    }

    fn holds_sheet(&self, scope: NodeId) -> bool {
        self.sheets.iter().any(|slot| self.dom.contains(slot.node) && self.dom.is_ancestor(scope, slot.node))
    }

    pub(crate) fn start_scripts(&mut self, scope: NodeId) {
        let is_script = |node: &NodeId| self.dom.node(*node).tag() == "script";
        let scripts: Vec<_> = self.dom.whole(scope).into_iter().filter(is_script).collect();
        for node in scripts {
            self.add_script(node);
        }
    }

    pub fn remove_node(&mut self, node: NodeId) {
        let Some(parent) = self.dom.node(node).parent else {
            return;
        };

        let edit = self.removal_of(node);
        self.dom.detach(node);
        self.settle_sections(node);
        self.drop_detached();
        self.tree_changed(parent, edit);
    }

    pub fn add_shadow(&mut self, host: NodeId, is_open: bool) -> Option<NodeId> {
        if self.dom.shadow_of(host).is_some() {
            return None;
        }

        let root = self.dom.attach_shadow(host, is_open);
        self.tree_changed(host, Edit::Inside);

        Some(root)
    }

    pub fn slotted(&mut self, slot: NodeId) -> Vec<NodeId> {
        self.settle_slots();

        self.dom.element(slot).map_or(Vec::new(), |element| element.assigned.clone())
    }

    pub fn slot_of(&mut self, node: NodeId) -> Option<NodeId> {
        self.settle_slots();

        self.dom.node(node).slot
    }

    fn retarget(&self, target: NodeId, spot: NodeId) -> NodeId {
        let mut current = target;
        while let Some(root) = self.dom.scope_of(current).filter(|root| !self.dom.is_ancestor(*root, spot)) {
            let Some(shadow) = self.dom.node(root).shadow_root() else {
                break;
            };

            current = shadow.host;
        }

        current
    }

    pub fn event_path(&mut self, target: NodeId, crosses: bool, related: Option<NodeId>) -> Vec<Vec<u32>> {
        self.settle_slots();
        let home = self.dom.scope_of(target);
        let related = related.filter(|node| self.dom.contains(*node));
        let mut path = Vec::new();
        let mut spot = Some(target);
        while let Some(node) = spot {
            let seen = self.retarget(target, node);
            let other = related.map(|other| self.retarget(other, node));
            if other == Some(seen) && related != Some(target) {
                break;
            }

            path.push(vec![node.raw(), seen.raw(), other.map_or(0, NodeId::raw)]);
            let entry = self.dom.node(node);
            let above = entry.slot.or(entry.parent);
            let host = entry.shadow_root().filter(|_| crosses || home != Some(node)).map(|root| root.host);
            spot = above.or(host);
        }

        path
    }

    fn sheet_slot(&self, owner: NodeId) -> Option<usize> {
        self.sheets.iter().position(|slot| slot.node == owner && slot.sheet.is_some())
    }

    pub fn sheet_stamp(&self, owner: NodeId) -> u32 {
        self.sheet_slot(owner).map_or(0, |index| self.sheets[index].stamp)
    }

    pub fn sheet_rules(&self, owner: NodeId) -> String {
        let sheet = self.sheet_slot(owner).and_then(|index| self.sheets[index].sheet.as_ref());

        sheet.map_or("[]".to_string(), |sheet| self.styles.describe_sheet(sheet))
    }

    pub fn parsed_rules(&self, css: &str) -> String {
        self.styles.describe_sheet(&self.styles.parse_sheet(css, &self.base, Origin::Author, ""))
    }

    pub fn insert_rule(&mut self, owner: NodeId, text: &str, index: usize) -> bool {
        self.edit_sheet(owner, |styles, sheet| styles.insert_rule(sheet, text, index))
    }

    pub fn delete_rule(&mut self, owner: NodeId, index: usize) -> bool {
        self.edit_sheet(owner, |styles, sheet| styles.remove_rule(sheet, index))
    }

    fn edit_sheet(&mut self, owner: NodeId, edit: impl FnOnce(&mut StyleEngine, &DocumentStyleSheet) -> bool) -> bool {
        let Some(sheet) = self.sheet_slot(owner).and_then(|index| self.sheets[index].sheet.clone()) else {
            return false;
        };

        let has_changed = edit(&mut self.styles, &sheet);
        self.sheets_changed |= has_changed;
        self.moved();
        self.fetch_imports();

        has_changed
    }

    pub fn customs(&self, scope: NodeId) -> Vec<NodeId> {
        let is_custom = |node: &NodeId| {
            self.dom.element(*node).is_some_and(|element| element.tag().contains('-') || element.has_attr("is"))
        };

        self.dom.whole(scope).into_iter().filter(is_custom).collect()
    }

    pub fn set_text(&mut self, node: NodeId, text: &str) {
        if matches!(self.dom.node(node).data, NodeData::Text(_) | NodeData::Comment(_)) {
            self.dom.set_text(node, text);
            self.tree_changed(self.dom.node(node).parent.unwrap_or(node), Edit::Inside);
            return;
        }

        self.dom.remove_children(node);
        self.drop_detached();
        if !text.is_empty() {
            let content = self.dom.create_text(text);
            self.dom.append(node, content);
        }

        self.tree_changed(node, Edit::Inside);
    }

    pub fn set_html(&mut self, node: NodeId, markup: &str) {
        self.dom.set_inner_html(node, markup);
        let scripts: Vec<_> = self.dom.descendants(node).filter(|node| self.dom.node(*node).tag() == "script").collect();
        self.scripting.started.extend(scripts);
        self.drop_detached();
        if self.is_connected(node) {
            self.adopt_subtree(node);
        }

        self.tree_changed(node, Edit::Inside);
    }

    pub fn write_markup(&mut self, markup: &str) {
        let Some(script) = self.current_script() else {
            return;
        };

        let Some(parent) = self.dom.node(script).parent else {
            return;
        };

        let holder = self.dom.create_element(crate::dom::html_name("div"));
        self.dom.set_inner_html(holder, markup);
        let before = self.dom.node(script).next;
        for child in self.dom.children(holder).collect::<Vec<_>>() {
            self.insert_node(parent, child, before);
        }
    }

    pub fn rewrite(&mut self, markup: &str) {
        let parsed = Dom::parse(markup);
        self.dom.quirks = parsed.quirks;
        self.follow_markup(&parsed, ROOT, ROOT);
    }

    fn follow_markup(&mut self, parsed: &Dom, from: NodeId, to: NodeId) {
        let mut known = self.dom.children(to).collect::<Vec<_>>().into_iter();
        for child in parsed.children(from) {
            let Some(known) = known.next().filter(|known| self.dom.is_alike(*known, parsed, child)) else {
                let (copy, _) = self.dom.move_in(parsed, child);
                self.insert_node(to, copy, None);
                continue;
            };

            match parsed.node(child).text() {
                Some(text) if self.dom.node(known).text().is_some_and(|old| old != text && text.starts_with(old)) => self.set_text(known, text),
                Some(_) => {}
                None => self.follow_markup(parsed, child, known),
            }
        }
    }

    pub fn script_attr(&mut self, node: NodeId, name: &str, value: Option<&str>) {
        self.change_attr(node, name, value);
        let tag = self.dom.node(node).tag().to_string();
        let is_live = self.is_connected(node);
        if matches!(name, "slot" | "name") && !self.dom.hosts.is_empty() {
            self.dom.slots_stale = true;
            self.restyle = true;
        }

        match (tag.as_str(), name) {
            ("img", "src" | "srcset") => self.start_image(node),
            ("link", "href" | "rel" | "media" | "disabled") if is_live => self.adopt_sheet(node),
            ("style", "media") if is_live => self.adopt_sheet(node),
            ("script", "src") if is_live => self.add_script(node),
            ("base", "href") if is_live => self.read_base(),
            _ => {}
        }

        self.scripting.wanted |= name.starts_with("on");
        self.moved();
    }

    fn start_image(&mut self, node: NodeId) {
        self.apply_sources(node);
        let source = self.dom.element(node).and_then(|element| element.attr("src")).map(|source| source.trim().to_string());
        let Some(source) = source.filter(|source| !source.is_empty()) else {
            return;
        };

        self.share_image(node, &source);
        if let Some(has_loaded) = self.images.is_settled(&source) {
            self.settled_images.push((source.clone(), has_loaded));
        }

        self.scripting.images.push((node, source.clone()));
        self.images.note(&source);
        self.send_image_jobs();
    }

    pub fn image_state(&self, node: NodeId) -> Vec<f64> {
        let source = self.dom.element(node).and_then(|element| element.attr("src")).map(str::trim).unwrap_or("");
        let size = layout::ImageSizes::natural_size(&self.images, source);
        let has_failed = layout::ImageSizes::has_failed(&self.images, source);
        let (width, height) = size.unwrap_or_default();

        vec![(size.is_some() || has_failed) as u8 as f64, width.round() as f64, height.round() as f64]
    }

    pub fn field_value(&self, node: NodeId) -> String {
        match self.dom.node(node).tag() {
            "textarea" => self.textarea_value(node),
            "select" => layout::selected_options(&self.dom, node).first().map_or(String::new(), |option| self.option_value(*option)),
            "option" => self.option_value(node),
            "input" => self.input_value(node),
            _ => String::new(),
        }
    }

    fn input_value(&self, node: NodeId) -> String {
        let Some(element) = self.dom.element(node) else {
            return String::new();
        };

        match element.is_checkable() && !element.has_attr("value") {
            true => "on".to_string(),
            false => element.field_value().to_string(),
        }
    }

    pub fn set_field(&mut self, node: NodeId, value: &str) {
        if self.dom.node(node).tag() == "select" {
            let wanted = self.options(node).into_iter().find(|option| self.option_value(*option) == value);
            self.pick_only(node, wanted);
            return;
        }

        if self.field_value(node) == value {
            return;
        }

        if let Some(element) = self.dom.element_mut(node) {
            element.set_field_value(value);
        }

        self.refocus(node);
        if self.is_connected(node) {
            self.styles.note_inline_style(&self.dom, node);
            self.restyle = true;
            self.damage = Damage::Relayout;
        }
    }

    pub fn is_checked(&self, node: NodeId) -> bool {
        self.dom.element(node).is_some_and(|element| element.state.contains(ElementState::CHECKED))
    }

    pub fn set_checked(&mut self, node: NodeId, on: bool) {
        let is_radio = self.dom.element(node).is_some_and(|element| element.input_type() == "radio");
        if is_radio && on {
            self.toggle(node);
            return;
        }

        self.set_state(node, ElementState::CHECKED, on);
    }

    pub fn untoggle(&mut self, node: NodeId, old: &[u32]) {
        self.set_state(node, ElementState::CHECKED, false);
        for node in old.iter().filter_map(|node| NodeId::from_raw(*node)).filter(|node| self.dom.contains(*node)).collect::<Vec<_>>() {
            self.set_state(node, ElementState::CHECKED, true);
        }
    }

    pub fn is_selected(&self, option: NodeId) -> bool {
        let list = self.dom.closest(option, |element| element.tag() == "select");

        list.is_some_and(|list| match self.takes_many(list) {
            true => self.dom.element(option).is_some_and(|element| element.is_picked()),
            false => layout::selected_option(&self.dom, list) == Some(option),
        })
    }

    pub fn pick(&mut self, option: NodeId, on: bool) {
        let Some(element) = self.dom.element_mut(option).filter(|element| element.picked != Some(on)) else {
            return;
        };

        element.picked = Some(on);
        if self.is_connected(option) {
            self.restyle = true;
            self.damage = Damage::Relayout;
        }
    }

    pub fn pick_only(&mut self, select: NodeId, wanted: Option<NodeId>) {
        for option in self.options(select) {
            self.pick(option, Some(option) == wanted);
        }

        self.pick(select, wanted.is_some());
    }

    pub(crate) fn keep_choice(&mut self, option: NodeId) {
        let list = self.dom.closest(option, |element| element.tag() == "select").filter(|list| !self.takes_many(*list));
        if let Some(chosen) = list.and_then(|list| layout::selected_option(&self.dom, list)) {
            self.pick(chosen, true);
        }
    }

    pub fn script_focus(&mut self, node: NodeId, on: bool) {
        if !on {
            if self.focused() == Some(node) {
                self.set_focus(None);
            }

            return;
        }

        if self.is_connected(node) && self.dom.element(node).is_some_and(|element| element.is_focusable()) {
            self.set_focus(Some(node));
        }
    }

    pub fn caret_range(&self, node: NodeId) -> Vec<u32> {
        let value = self.field_value(node);
        let range = self.editing(node).map_or(value.len()..value.len(), |edit| edit.selected());

        [range.start, range.end].map(|at| utf16_len(value.get(..at).unwrap_or(&value)) as u32).to_vec()
    }

    pub fn set_caret_range(&mut self, node: NodeId, start: usize, end: usize) {
        let value = self.field_value(node);
        let (start, end) = (byte_offset(&value, start), byte_offset(&value, end.max(start)));
        self.place_selection(node, start, end);
    }

    pub fn computed_text(&mut self, node: NodeId, name: &str, part: &str) -> String {
        self.update();
        let Some(element) = self.dom.element(node) else {
            return String::new();
        };

        let pseudo = match part {
            "before" => ::style::selector_parser::PseudoElement::Before,
            "after" => ::style::selector_parser::PseudoElement::After,
            _ => return self.used_size(node, name).unwrap_or_else(|| self.styled_text(node, name)),
        };

        style::pseudo_style(element, pseudo).map_or(String::new(), |values| style::computed_text(&values, name))
    }

    fn styled_text(&self, node: NodeId, name: &str) -> String {
        if let Some(values) = self.dom.element(node).and_then(style::computed) {
            return style::computed_text(&values, name);
        }

        let is_hidden = self.dom.flat_ancestors(node).filter_map(|node| self.dom.element(node)).any(|element| {
            style::computed(element).is_some_and(|values| values.get_box().display.is_none())
        });
        match (is_hidden, name) {
            (true, "display") => self.styles.default_display(&self.dom, node),
            _ => String::new(),
        }
    }

    fn used_size(&self, node: NodeId, name: &str) -> Option<String> {
        if !matches!(name, "width" | "height") {
            return None;
        }

        let layout = self.layout.as_ref()?;
        let entry = layout.get(layout.box_for(node)?);
        if matches!(entry.kind, Kind::Inline) {
            return Some("auto".to_string());
        }

        let is_whole = entry.style.get_position().box_sizing == ::style::computed_values::box_sizing::T::BorderBox;
        let rect = match is_whole {
            true => entry.size(),
            false => entry.content_rect(),
        };
        let side = match name == "width" { true => rect.w, false => rect.h };

        Some(format!("{}px", (side * 1000.0).round() / 1000.0))
    }

    pub fn client_box(&self, id: BoxId) -> Option<Rect> {
        let own = self.placed_box(id)?;
        let layout = self.layout.as_ref()?;
        let entry = layout.get(id);
        if entry.kind != Kind::Inline {
            return Some(own);
        }

        let blocks = entry.children.iter().filter(|child| layout.get(**child).level == Level::Block);
        let parts = blocks.filter_map(|child| {
            let rect = self.client_box(*child)?;
            let line = self.placed_box(layout.get(*child).origin?)?;

            Some(Rect::new(line.x, rect.y, line.w, rect.h))
        });
        let is_empty = own.w == 0.0 && own.h == 0.0;

        parts.chain((!is_empty).then_some(own)).reduce(|all, part| all.union(&part)).or(Some(own))
    }

    fn placed_box(&self, id: BoxId) -> Option<Rect> {
        let layout = self.layout.as_ref()?;
        let entry = layout.get(id);
        let moved = |entry: &layout::LayoutBox, rect: Rect| effects::map_rect(&effects::motion(entry), &rect).shift(entry.x, entry.y);
        let mut rect = moved(entry, entry.size());
        let mut stays = is_fixed(entry);
        let mut is_loose = entry.level == layout::Level::Out;
        let mut origin = entry.origin;
        while let Some(current) = origin {
            let parent = layout.get(current);
            let offset = parent.node.and_then(|node| self.offsets.get(&node)).copied().unwrap_or_default();
            is_loose &= stays || !layout::holds_absolute(&parent.style) || parent.is_anonymous();
            if !is_loose {
                rect = rect.shift(-offset.0, -offset.1);
            }

            rect = moved(parent, rect);
            stays |= is_fixed(parent);
            is_loose |= parent.level == layout::Level::Out;
            origin = parent.origin;
        }

        match stays {
            true => Some(rect),
            false => Some(rect.shift(-self.scroll.0, -self.scroll.1)),
        }
    }

    fn fresh_box(&mut self, node: NodeId) -> Option<BoxId> {
        self.update();

        self.layout.as_ref()?.box_for(node)
    }

    pub fn client_rect(&mut self, node: NodeId) -> Vec<f64> {
        let rect = self.fresh_box(node).and_then(|id| self.client_box(id)).unwrap_or_default();

        [rect.x, rect.y, rect.w, rect.h].map(f64::from).to_vec()
    }

    pub fn has_box(&mut self, node: NodeId) -> bool {
        self.fresh_box(node).is_some()
    }

    pub fn content_size(&mut self, node: NodeId) -> Vec<f64> {
        let id = self.fresh_box(node);
        let rect = id.zip(self.layout.as_ref()).map(|(id, layout)| layout.get(id).content_rect()).unwrap_or_default();

        vec![rect.w as f64, rect.h as f64]
    }

    fn is_page_scroller(&self, node: NodeId) -> bool {
        match self.dom.node(node).tag() {
            "html" => !self.is_quirky(),
            "body" => self.is_quirky(),
            _ => false,
        }
    }

    pub fn box_metrics(&mut self, node: NodeId) -> Vec<f64> {
        let id = self.fresh_box(node);
        if self.is_page_scroller(node) {
            let view = self.viewport();
            let (width, height) = self.page_size();

            return [view.width, view.height, width, height, self.scroll.0, self.scroll.1, 0.0, 0.0].map(f64::from).to_vec();
        }

        let Some(entry) = id.zip(self.layout.as_ref()).map(|(id, layout)| layout.get(id)) else {
            return vec![0.0; 8];
        };

        if matches!(entry.kind, Kind::Inline) {
            return vec![0.0; 8];
        }

        let port = entry.padding_rect();
        let offset = self.offsets.get(&node).copied().unwrap_or_default();
        let inner = ((entry.scrollable.0 - port.x).max(port.w), (entry.scrollable.1 - port.y).max(port.h));

        [
            port.w.round(),
            port.h.round(),
            inner.0.round(),
            inner.1.round(),
            offset.0,
            offset.1,
            entry.border[LEFT],
            entry.border[TOP],
        ]
        .map(f64::from)
        .to_vec()
    }

    pub fn box_offsets(&mut self, node: NodeId) -> Vec<f64> {
        let Some(id) = self.fresh_box(node) else {
            return vec![0.0; 5];
        };

        let is_holder = |node: &NodeId| {
            let Some(element) = self.dom.element(*node) else {
                return false;
            };

            let is_placed = style::computed(element).is_some_and(|values| {
                values.get_box().position != ::style::computed_values::position::T::Static
            });

            is_placed || matches!(element.tag(), "body" | "td" | "th" | "table")
        };
        let holder = self.dom.ancestors(node).skip(1).find(is_holder);
        let Some(layout) = &self.layout else {
            return vec![0.0; 5];
        };

        let rect = layout.page_rect(id);
        let base = holder.filter(|holder| self.dom.node(*holder).tag() != "body").and_then(|holder| {
            let holder = layout.box_for(holder)?;
            let outer = layout.page_rect(holder);
            let border = layout.get(holder).border;

            Some((outer.x + border[LEFT], outer.y + border[TOP]))
        });
        let (left, top) = base.unwrap_or_default();
        let holder = holder.map_or(0, NodeId::raw) as f64;

        vec![(rect.x - left).round() as f64, (rect.y - top).round() as f64, rect.w.round() as f64, rect.h.round() as f64, holder]
    }

    pub fn scroll_box(&mut self, node: NodeId, x: f32, y: f32) {
        self.update();
        if self.is_page_scroller(node) {
            self.scroll_to(x, y);
            return;
        }

        let clipping = |layout: &layout::Layout| layout.box_for(node).filter(|id| layout.clips(*id));
        let Some(entry) = self.layout.as_ref().and_then(|layout| Some(layout.get(clipping(layout)?))) else {
            return;
        };

        let port = entry.padding_rect();
        let limit = ((entry.scrollable.0 - port.right()).max(0.0), (entry.scrollable.1 - port.bottom()).max(0.0));
        let target = (x.clamp(0.0, limit.0), y.clamp(0.0, limit.1));
        if self.offsets.insert(node, target).unwrap_or_default() != target {
            self.box_scrolled(node);
        }
    }

    pub(crate) fn bring_into_view(&mut self, node: NodeId, down: Align, across: Align) {
        self.update();
        let mut holders = Vec::new();
        let mut is_pinned = false;
        let Some(layout) = &self.layout else {
            return;
        };

        let mut next = layout.box_for(node);
        while let Some(id) = next.filter(|_| !is_pinned) {
            let entry = layout.get(id);
            is_pinned = is_fixed(entry);
            next = entry.parent;
            let holder = entry.node.filter(|holder| *holder != node && layout.clips(id) && !entry.generated);
            holders.extend(holder);
        }

        for holder in holders {
            self.scroll_holder(holder, node, down, across);
        }

        let seen = self.layout.as_ref().and_then(|layout| layout.box_for(node)).and_then(|id| self.placed_box(id));
        if let Some(rect) = seen.filter(|_| !is_pinned) {
            let view = Rect::new(0.0, 0.0, self.viewport().width, self.viewport().height);
            let (dx, dy) = nudge(&rect, &view, down, across);
            self.scroll_to(self.scroll.0 + dx, self.scroll.1 + dy);
        }
    }

    fn scroll_holder(&mut self, holder: NodeId, node: NodeId, down: Align, across: Align) {
        let Some(layout) = &self.layout else {
            return;
        };

        let place = |node: NodeId| self.placed_box(layout.box_for(node)?);
        let port = layout.box_for(holder).map(|id| layout.get(id).padding_rect());
        let (Some(rect), Some(outer), Some(port)) = (place(node), place(holder), port) else {
            return;
        };

        let (dx, dy) = nudge(&rect, &port.shift(outer.x, outer.y), down, across);
        let offset = self.offsets.get(&holder).copied().unwrap_or_default();
        if (dx, dy) != (0.0, 0.0) {
            self.scroll_box(holder, offset.0 + dx, offset.1 + dy);
        }
    }

    pub(crate) fn box_scrolled(&mut self, node: NodeId) {
        self.needs_paint = true;
        self.moved();
        if !self.scripting.boxes_scrolled.contains(&node) {
            self.scripting.boxes_scrolled.push(node);
        }
    }

    pub fn script_scroll(&mut self, x: f32, y: f32) {
        self.update();
        self.scroll_to(x, y);
    }

    pub fn element_at(&mut self, x: f32, y: f32) -> Option<NodeId> {
        self.update();
        let node = self.scene(0.0)?.hit(x, y)?.node?;

        self.dom.closest(node, |_| true)
    }

    pub fn shown_text(&mut self, node: NodeId) -> String {
        self.update();
        let mut out = String::new();
        self.gather_text(node, &mut out);

        out.trim_matches('\n').to_string()
    }

    fn gather_text(&self, node: NodeId, out: &mut String) {
        if let Some(text) = self.dom.node(node).text() {
            for (index, word) in text.split_ascii_whitespace().enumerate() {
                let needs_gap = index > 0 || text.starts_with(|ch: char| ch.is_ascii_whitespace());
                if needs_gap && !out.is_empty() && !out.ends_with([' ', '\n']) {
                    out.push(' ');
                }

                out.push_str(word);
            }

            if text.ends_with(|ch: char| ch.is_ascii_whitespace()) && !out.is_empty() && !out.ends_with([' ', '\n']) {
                out.push(' ');
            }

            return;
        }

        let tag = self.dom.node(node).tag();
        let values = self.dom.element(node).and_then(style::computed);
        let is_hidden = values.as_ref().is_some_and(|values| values.get_box().display.is_none());
        if is_hidden || HIDDEN_TAGS.contains(&tag) {
            return;
        }

        if tag == "br" {
            out.push('\n');
            return;
        }

        let is_block = values.is_some_and(|values| !values.get_box().display.is_inline_flow() && !values.get_box().display.is_contents());
        let is_line = is_block && !out.is_empty();
        if is_line && !out.ends_with('\n') {
            out.truncate(out.trim_end_matches(' ').len());
            out.push('\n');
        }

        for child in self.dom.children(node) {
            self.gather_text(child, out);
        }

        if is_block && !out.is_empty() && !out.ends_with('\n') {
            out.truncate(out.trim_end_matches(' ').len());
            out.push('\n');
        }
    }

    pub fn view_numbers(&self) -> Vec<f64> {
        let view = self.viewport();

        [view.width, view.height, self.scroll.0, self.scroll.1, view.scale].map(f64::from).to_vec()
    }

    pub fn resolve(&self, address: &str) -> String {
        self.join(address).map_or(String::new(), |url| url.to_string())
    }

    pub fn is_quirky(&self) -> bool {
        self.dom.quirks == html5ever::tree_builder::QuirksMode::Quirks
    }

    pub fn set_plain_attr(&mut self, node: NodeId, name: &str, value: Option<&str>) {
        match value {
            Some(value) => self.dom.set_attr(node, LocalName::from(name), value),
            None => self.dom.remove_attr(node, name),
        }
    }

    pub fn set_address(&mut self, address: &str, replace: bool) -> bool {
        let Ok(url) = Url::parse(address) else {
            return false;
        };

        let is_own = url.origin() == self.url.origin() && url.scheme() == self.url.scheme();
        if !is_own || !matches!(url.scheme(), "http" | "https" | "file") {
            return false;
        }

        self.url = url.clone();
        self.place += !replace as usize;
        self.scripting.actions.push(Action::Address { url, replace });

        true
    }

    pub fn take_stored(&mut self, session: bool) -> Vec<Vec<String>> {
        let entries = match session {
            true => std::mem::take(&mut self.session),
            false => std::mem::take(&mut self.stored),
        };

        entries.into_iter().map(|(name, value)| vec![name, value]).collect()
    }

    pub fn store(&self, session: bool, change: Change) {
        self.outbox.tell(FromPage::Store { page: self.id, session, change });
    }
}

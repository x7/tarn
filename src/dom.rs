use std::borrow::Cow;
use std::cell::{Cell, RefCell, UnsafeCell};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::num::NonZeroU32;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeBuilderOpts, TreeSink};
use html5ever::{Attribute, LocalName, Namespace, Prefix, ParseOpts, QualName, ns, parse_document, parse_fragment};
use selectors::matching::ElementSelectorFlags;
use serde::{Deserialize, Serialize};
use servo_arc::Arc;
use style::Atom;
use style::data::ElementDataWrapper;
use style::properties::PropertyDeclarationBlock;
use style::shared_lock::Locked;
use style::stylist::CascadeData;
use stylo_dom::ElementState;

const MOST_XML_NODES: u32 = 500_000;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub NonZeroU32);

pub const TAG_SHIFT: u32 = 26;
const PLACE: u32 = (1 << TAG_SHIFT) - 1;

pub fn tag_of(raw: u32) -> u32 {
    raw >> TAG_SHIFT
}

impl NodeId {
    fn from_index(index: usize, tag: u32) -> NodeId {
        match index {
            0 => ROOT,
            _ => NodeId(NonZeroU32::new(tag << TAG_SHIFT | (index as u32 + 1)).unwrap()),
        }
    }

    pub fn from_raw(raw: u32) -> Option<NodeId> {
        match raw & PLACE {
            0 => None,
            1 => Some(ROOT),
            _ => NonZeroU32::new(raw).map(NodeId),
        }
    }

    pub fn raw(self) -> u32 {
        self.0.get()
    }

    fn index(self) -> usize {
        (self.0.get() & PLACE) as usize - 1
    }
}

pub const ROOT: NodeId = NodeId(NonZeroU32::MIN);

pub struct Attr {
    pub name: LocalName,
    pub value: Box<str>,
}

pub struct Element {
    pub name: QualName,
    pub attrs: Vec<Attr>,
    pub id: Option<Atom>,
    pub classes: Box<[Atom]>,
    pub state: ElementState,
    pub inline_style: Option<Arc<Locked<PropertyDeclarationBlock>>>,
    pub hints: Option<Arc<Locked<PropertyDeclarationBlock>>>,
    pub style_data: UnsafeCell<Option<ElementDataWrapper>>,
    pub selector_flags: Cell<ElementSelectorFlags>,
    pub dirty_descendants: Cell<bool>,
    pub has_snapshot: Cell<bool>,
    pub handled_snapshot: Cell<bool>,
    pub animated: Cell<bool>,
    pub form_value: Option<Box<str>>,
    pub picked: Option<bool>,
    is_shut: bool,
    pub shadow: Option<NodeId>,
    pub assigned: Vec<NodeId>,
}

impl Element {
    pub fn new(name: QualName) -> Element {
        let is_custom = name.ns == ns!(html) && name.local.contains('-');
        let state = match is_custom {
            true => ElementState::empty(),
            false => ElementState::DEFINED,
        };

        Element {
            name,
            attrs: Vec::new(),
            id: None,
            classes: Box::default(),
            state,
            inline_style: None,
            hints: None,
            style_data: UnsafeCell::new(None),
            selector_flags: Cell::new(ElementSelectorFlags::empty()),
            dirty_descendants: Cell::new(false),
            has_snapshot: Cell::new(false),
            handled_snapshot: Cell::new(false),
            animated: Cell::new(false),
            form_value: None,
            picked: None,
            is_shut: false,
            shadow: None,
            assigned: Vec::new(),
        }
    }

    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|attr| &*attr.name == name).map(|attr| &*attr.value)
    }

    pub fn has_attr(&self, name: &str) -> bool {
        self.attr(name).is_some()
    }

    pub fn tag(&self) -> &str {
        &self.name.local
    }

    pub fn is_html(&self) -> bool {
        self.name.ns == ns!(html)
    }

    pub fn is_link(&self) -> bool {
        matches!(self.tag(), "a" | "area") && self.has_attr("href")
    }

    pub fn is_text_field(&self) -> bool {
        match self.tag() {
            "textarea" => true,
            "input" => !matches!(
                self.input_type(),
                "hidden" | "submit" | "button" | "reset" | "checkbox" | "radio" | "image" | "file" | "range" | "color"
            ),
            _ => false,
        }
    }

    pub fn input_type(&self) -> &str {
        self.attr("type").unwrap_or("text")
    }

    pub fn is_checkable(&self) -> bool {
        self.tag() == "input" && matches!(self.input_type(), "checkbox" | "radio")
    }

    pub fn is_picked(&self) -> bool {
        self.tag() == "option" && self.picked.unwrap_or_else(|| self.has_attr("selected"))
    }

    pub fn takes_many(&self) -> bool {
        self.tag() == "select" && self.has_attr("multiple")
    }

    pub fn reset_checked(&mut self) {
        let checked = self.is_checkable() && self.has_attr("checked");
        self.state.set(ElementState::CHECKED, checked);
    }

    pub fn is_focusable(&self) -> bool {
        let is_control = matches!(self.tag(), "button" | "select" | "textarea" | "summary") || self.tag() == "input" && self.input_type() != "hidden";
        let is_usable = is_control && !self.state.contains(ElementState::DISABLED);

        is_usable || self.is_link() || self.has_attr("tabindex")
    }

    pub fn is_greyed_out(&self) -> bool {
        matches!(self.tag(), "button" | "input" | "select" | "textarea") && self.state.contains(ElementState::DISABLED)
    }

    pub fn is_submit_button(&self) -> bool {
        match self.tag() {
            "input" => matches!(self.input_type(), "submit" | "image"),
            "button" => !matches!(self.attr("type"), Some("button" | "reset")),
            _ => false,
        }
    }

    pub fn is_reset_button(&self) -> bool {
        matches!(self.tag(), "input" | "button") && self.attr("type") == Some("reset")
    }

    fn attr_changed(&mut self, name: &str) {
        match name {
            "id" => self.id = self.attr("id").map(Atom::from),
            "class" => {
                self.classes = self.attr("class").unwrap_or("").split_ascii_whitespace().map(Atom::from).collect();
            }
            _ => {}
        }

        self.refresh_state();
    }

    fn refresh_state(&mut self) {
        let interactive = matches!(self.tag(), "input" | "button" | "select" | "textarea" | "option" | "fieldset");
        let disabled = interactive && (self.is_shut || self.has_attr("disabled"));
        self.state.set(ElementState::DISABLED, disabled);
        self.state.set(ElementState::ENABLED, interactive && !disabled);
        self.state.set(ElementState::UNVISITED, self.is_link());
        self.state.set(ElementState::OPEN, matches!(self.tag(), "details" | "dialog") && self.has_attr("open"));

        let field = self.is_text_field();
        let readonly = !field || self.has_attr("readonly") || disabled;
        self.state.set(ElementState::READONLY, readonly);
        self.state.set(ElementState::READWRITE, !readonly);
        self.state.set(ElementState::REQUIRED, interactive && self.has_attr("required"));
        self.state.set(ElementState::OPTIONAL_, interactive && !self.has_attr("required"));

        if field {
            let empty = self.field_value().is_empty();
            self.state.set(ElementState::PLACEHOLDER_SHOWN, empty && self.has_attr("placeholder"));
        }
    }

    pub fn field_value(&self) -> &str {
        self.form_value.as_deref().or_else(|| self.attr("value")).unwrap_or("")
    }

    pub fn set_field_value(&mut self, value: &str) {
        self.form_value = Some(value.into());
        self.refresh_state();
    }

    pub fn forget_answer(&mut self) {
        let has_fixed_value = matches!(self.input_type(), "hidden" | "submit" | "button" | "reset" | "image" | "checkbox" | "radio");
        if self.tag() != "input" || !has_fixed_value {
            self.form_value = None;
        }

        self.picked = None;
        self.refresh_state();
    }
}

pub struct ShadowRoot {
    pub host: NodeId,
    pub is_open: bool,
    pub rules: Option<Arc<CascadeData>>,
}

pub enum NodeData {
    Document,
    Shadow(Box<ShadowRoot>),
    Element(Box<Element>),
    Text(Box<str>),
    Comment(Box<str>),
    Fragment,
    Free,
}

pub struct Node {
    pub id: NodeId,
    pub parent: Option<NodeId>,
    pub prev: Option<NodeId>,
    pub next: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub slot: Option<NodeId>,
    pub data: NodeData,
}

impl Node {
    pub fn element(&self) -> Option<&Element> {
        match &self.data {
            NodeData::Element(element) => Some(element),
            _ => None,
        }
    }

    pub fn shadow_root(&self) -> Option<&ShadowRoot> {
        match &self.data {
            NodeData::Shadow(root) => Some(root),
            _ => None,
        }
    }

    pub fn text(&self) -> Option<&str> {
        match &self.data {
            NodeData::Text(text) => Some(text),
            _ => None,
        }
    }

    pub fn tag(&self) -> &str {
        self.element().map_or("", Element::tag)
    }
}

#[derive(Default)]
struct Names(HashMap<Atom, Vec<NodeId>>);

impl Names {
    fn moved(&mut self, node: NodeId, old: Option<Atom>, new: Option<Atom>) {
        if old == new {
            return;
        }

        if let Some(new) = new {
            self.0.entry(new).or_default().push(node);
        }

        let Some(Entry::Occupied(mut entry)) = old.map(|old| self.0.entry(old)) else {
            return;
        };

        if let Some(at) = entry.get().iter().rposition(|known| *known == node) {
            entry.get_mut().swap_remove(at);
        }

        if entry.get().is_empty() {
            entry.remove();
        }
    }

    fn get(&self, name: &Atom) -> &[NodeId] {
        self.0.get(name).map_or(&[], Vec::as_slice)
    }
}

pub struct Dom {
    nodes: Vec<Node>,
    ids: Names,
    names: Names,
    free: Vec<NodeId>,
    pub version: u32,
    pub fresh: usize,
    pub quirks: QuirksMode,
    pub hosts: Vec<NodeId>,
    pub slots_stale: bool,
    has_shut_sections: bool,
    pub tag: u32,
}

fn is_reachable_by_name(tag: &str) -> bool {
    matches!(tag, "form" | "img" | "embed" | "object" | "iframe")
}

impl Dom {
    pub fn new() -> Dom {
        Dom::tagged(0)
    }

    pub fn tagged(tag: u32) -> Dom {
        let mut dom = Dom { nodes: Vec::new(), ids: Names::default(), names: Names::default(), free: Vec::new(), version: 0, fresh: 0, quirks: QuirksMode::NoQuirks, hosts: Vec::new(), slots_stale: false, has_shut_sections: false, tag };
        dom.push(NodeData::Document);

        dom
    }

    pub fn parse(html: &str) -> Dom {
        Dom::parse_as(html, 0)
    }

    pub fn parse_as(html: &str, tag: u32) -> Dom {
        let sink = Sink { takes_shadows: true, ..Sink::new(Dom::tagged(tag)) };
        let opts = ParseOpts {
            tree_builder: TreeBuilderOpts { scripting_enabled: true, ..Default::default() },
            ..Default::default()
        };
        let mut dom = parse_document(sink, opts).one(html);
        dom.finish_parsing();

        dom
    }

    pub fn set_inner_html(&mut self, target: NodeId, html: &str) {
        self.remove_children(target);
        let name = self.element(target).map_or_else(|| html_name("template"), |element| element.name.clone());
        let scratch = Sink::new(Dom::new());
        let parsed = parse_fragment(scratch, ParseOpts::default(), name, Vec::new(), false).one(html);
        if let Some(container) = parsed.children(ROOT).next() {
            self.import_children(&parsed, container, target);
        }
    }

    pub fn import_document(&mut self, html: &str) -> NodeId {
        let parsed = Dom::parse(html);
        let document = self.push(NodeData::Document);
        self.import_children(&parsed, ROOT, document);
        self.settle_sections(document);

        document
    }

    pub fn import_xml(&mut self, text: &str) -> Option<NodeId> {
        let options = roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: MOST_XML_NODES, ..Default::default() };
        let parsed = roxmltree::Document::parse_with_options(text, options).ok()?;
        let document = self.push(NodeData::Document);
        self.import_xml_children(parsed.root(), document);

        Some(document)
    }

    fn import_xml_children(&mut self, from: roxmltree::Node, to: NodeId) {
        let mut waiting = vec![(from, to)];
        while let Some((from, to)) = waiting.pop() {
            for child in from.children() {
                let copy = self.import_xml_node(child);
                self.append(to, copy);
                waiting.push((child, copy));
            }
        }
    }

    fn import_xml_node(&mut self, node: roxmltree::Node) -> NodeId {
        if !node.is_element() {
            let text = node.text().unwrap_or("");

            return match node.is_text() {
                true => self.create_text(text),
                false => self.create_comment(text),
            };
        }

        let prefix_of = |space: Option<&str>| space.and_then(|space| node.lookup_prefix(space)).filter(|prefix| !prefix.is_empty() && *prefix != "xml");
        let space = node.tag_name().namespace();
        let is_default = node.default_namespace() == space;
        let prefix = prefix_of(space).filter(|_| !is_default).map(Prefix::from);
        let id = self.create_element(QualName::new(prefix, Namespace::from(space.unwrap_or("")), LocalName::from(node.tag_name().name())));
        for attr in node.attributes() {
            let name = match prefix_of(attr.namespace()) {
                Some(prefix) => format!("{prefix}:{}", attr.name()),
                None => attr.name().to_string(),
            };
            self.set_attr(id, LocalName::from(name), attr.value());
        }

        id
    }

    fn import_children(&mut self, source: &Dom, from: NodeId, to: NodeId) {
        for child in source.children(from) {
            let copy = self.import(source, child);
            self.append(to, copy);
        }
    }

    fn copy_data(&mut self, data: &NodeData) -> NodeId {
        let element = match data {
            NodeData::Element(element) => element,
            NodeData::Text(text) => return self.push(NodeData::Text(text.clone())),
            NodeData::Comment(text) => return self.push(NodeData::Comment(text.clone())),
            _ => return self.push(NodeData::Fragment),
        };

        let id = self.create_element(element.name.clone());
        for attr in &element.attrs {
            self.set_attr(id, attr.name.clone(), &attr.value);
        }

        if let Some(copy) = self.element_mut(id) {
            copy.form_value = element.form_value.clone();
            copy.picked = element.picked;
            copy.reset_checked();
        }

        id
    }

    pub fn is_alike(&self, own: NodeId, other: &Dom, node: NodeId) -> bool {
        let (own, node) = (self.node(own), other.node(node));

        own.tag() == node.tag() && std::mem::discriminant(&own.data) == std::mem::discriminant(&node.data)
    }

    pub fn move_in(&mut self, source: &Dom, node: NodeId) -> (NodeId, Vec<u32>) {
        let copy = self.import(source, node);
        let (old, new) = (source.tree(node), self.tree(copy));

        (copy, old.into_iter().zip(new).flat_map(|(old, new)| [old.raw(), new.raw()]).collect())
    }

    fn tree(&self, node: NodeId) -> Vec<NodeId> {
        std::iter::once(node).chain(self.descendants(node)).collect()
    }

    fn import(&mut self, source: &Dom, node: NodeId) -> NodeId {
        let copy = self.copy_data(&source.node(node).data);
        self.import_children(source, node, copy);

        copy
    }

    pub fn clone_node(&mut self, node: NodeId, deep: bool) -> NodeId {
        let data = std::mem::replace(&mut self.node_mut(node).data, NodeData::Free);
        let copy = self.copy_data(&data);
        self.node_mut(node).data = data;
        if !deep {
            return copy;
        }

        for child in self.children(node).collect::<Vec<_>>() {
            let child_copy = self.clone_node(child, true);
            self.append(copy, child_copy);
        }

        copy
    }

    fn finish_parsing(&mut self) {
        for index in 0..self.nodes.len() {
            let NodeData::Element(element) = &mut self.nodes[index].data else {
                continue;
            };

            element.attrs.shrink_to_fit();
            element.reset_checked();
        }

        self.settle_sections(ROOT);
        self.nodes.shrink_to_fit();
        self.fresh = 0;
    }

    fn push(&mut self, data: NodeData) -> NodeId {
        self.fresh += 1;
        if let Some(id) = self.free.pop() {
            self.node_mut(id).data = data;
            return id;
        }

        let id = NodeId::from_index(self.nodes.len(), self.tag);
        self.nodes.push(Node { id, parent: None, prev: None, next: None, first_child: None, last_child: None, slot: None, data });

        id
    }

    pub fn detached_trees(&self) -> Vec<Vec<u32>> {
        let is_loose = |node: &&Node| {
            node.parent.is_none() && node.id != ROOT && !matches!(node.data, NodeData::Free | NodeData::Shadow(_))
        };
        let tree = |node: &Node| self.whole(node.id).into_iter().map(NodeId::raw).collect();

        self.nodes.iter().filter(is_loose).map(tree).collect()
    }

    pub fn attach_shadow(&mut self, host: NodeId, is_open: bool) -> NodeId {
        let root = self.push(NodeData::Shadow(Box::new(ShadowRoot { host, is_open, rules: None })));
        if let Some(element) = self.element_mut(host) {
            element.shadow = Some(root);
        }

        self.hosts.push(host);
        self.slots_stale = true;

        root
    }

    pub fn set_shadow_rules(&mut self, root: NodeId, rules: Option<Arc<CascadeData>>) -> Option<NodeId> {
        let NodeData::Shadow(shadow) = &mut self.node_mut(root).data else {
            return None;
        };

        shadow.rules = rules;

        Some(shadow.host)
    }

    pub fn shadow_of(&self, id: NodeId) -> Option<NodeId> {
        self.element(id).and_then(|element| element.shadow)
    }

    pub fn whole(&self, id: NodeId) -> Vec<NodeId> {
        let mut found = Vec::new();
        self.gather(id, &mut found);

        found
    }

    fn gather(&self, id: NodeId, out: &mut Vec<NodeId>) {
        out.push(id);
        if self.hosts.is_empty() {
            out.extend(self.descendants(id));
            return;
        }

        let shadow = self.shadow_of(id);
        for child in shadow.into_iter().chain(self.children(id)) {
            self.gather(child, out);
        }
    }

    pub fn flat_children(&self, id: NodeId) -> FlatChildren<'_> {
        let own = FlatChildren { dom: self, next: self.node(id).first_child, assigned: [].iter() };
        let Some(element) = self.element(id).filter(|_| !self.hosts.is_empty()) else {
            return own;
        };

        match element.shadow {
            Some(shadow) => FlatChildren { next: self.node(shadow).first_child, ..own },
            None if !element.assigned.is_empty() => FlatChildren { next: None, assigned: element.assigned.iter(), ..own },
            None => own,
        }
    }

    pub fn flat_parent(&self, id: NodeId) -> Option<NodeId> {
        let node = self.node(id);
        let parent = self.node(node.parent?);
        if self.hosts.is_empty() {
            return Some(parent.id);
        }

        if let Some(root) = parent.shadow_root() {
            return Some(root.host);
        }

        match parent.element() {
            Some(element) if element.shadow.is_some() => node.slot,
            Some(element) if !element.assigned.is_empty() => None,
            _ => Some(parent.id),
        }
    }

    pub fn flat_ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |node| self.flat_parent(*node))
    }

    pub fn tree_ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |node| self.node(*node).parent)
    }

    pub fn scope_of(&self, id: NodeId) -> Option<NodeId> {
        if self.hosts.is_empty() {
            return None;
        }

        self.tree_ancestors(id).last().filter(|root| self.node(*root).shadow_root().is_some())
    }

    pub fn assign_slots(&mut self) -> Vec<(NodeId, Vec<NodeId>)> {
        self.slots_stale = false;
        let hosts: Vec<NodeId> = self.hosts.iter().copied().filter(|host| self.shadow_of(*host).is_some()).collect();
        let changes = hosts.iter().filter_map(|host| self.assign_in(*host).map(|slots| (*host, slots))).collect();
        self.hosts = hosts;

        changes
    }

    fn assign_in(&mut self, host: NodeId) -> Option<Vec<NodeId>> {
        let shadow = self.shadow_of(host)?;
        let slots: Vec<NodeId> = self.descendants(shadow).filter(|node| self.node(*node).tag() == "slot").collect();
        let name_of = |node: NodeId, attr: &str| self.element(node).and_then(|element| element.attr(attr)).unwrap_or("").to_string();
        let mut lists: Vec<(String, Vec<NodeId>)> = slots.iter().map(|slot| (name_of(*slot, "name"), Vec::new())).collect();
        let mut places = Vec::new();
        for child in self.children(host).filter(|child| !matches!(self.node(*child).data, NodeData::Comment(_))) {
            let wanted = name_of(child, "slot");
            let index = lists.iter().position(|(name, _)| *name == wanted);
            places.push((child, index.map(|index| slots[index])));
            if let Some(index) = index {
                lists[index].1.push(child);
            }
        }

        for (child, slot) in places {
            self.node_mut(child).slot = slot;
        }

        let mut changed = Vec::new();
        for (slot, (_, list)) in slots.into_iter().zip(lists) {
            let element = self.element_mut(slot)?;
            if element.assigned != list {
                element.assigned = list;
                changed.push(slot);
            }
        }

        (!changed.is_empty()).then_some(changed)
    }

    pub fn release(&mut self, id: NodeId) {
        let id_name = self.name_under(id, "id");
        let name = self.name_under(id, "name");
        self.ids.moved(id, id_name, None);
        self.names.moved(id, name, None);
        let node = self.node_mut(id);
        *node = Node {
            id,
            parent: None,
            prev: None,
            next: None,
            first_child: None,
            last_child: None,
            slot: None,
            data: NodeData::Free,
        };
        self.free.push(id);
    }

    pub fn create_fragment(&mut self) -> NodeId {
        self.push(NodeData::Fragment)
    }

    pub fn create_comment(&mut self, text: &str) -> NodeId {
        self.push(NodeData::Comment(text.into()))
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.index()]
    }

    fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id.index()]
    }

    pub fn contains(&self, id: NodeId) -> bool {
        (id == ROOT || tag_of(id.raw()) == self.tag) && self.nodes.get(id.index()).is_some_and(|node| !matches!(node.data, NodeData::Free))
    }

    pub fn element(&self, id: NodeId) -> Option<&Element> {
        self.node(id).element()
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
        match &mut self.node_mut(id).data {
            NodeData::Element(element) => Some(element),
            _ => None,
        }
    }

    pub fn create_element(&mut self, name: QualName) -> NodeId {
        let mut element = Element::new(name);
        element.refresh_state();

        self.push(NodeData::Element(Box::new(element)))
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.push(NodeData::Text(text.into()))
    }

    pub fn set_text(&mut self, id: NodeId, text: &str) {
        if let NodeData::Text(slot) | NodeData::Comment(slot) = &mut self.node_mut(id).data {
            *slot = text.into();
        }
    }

    pub fn set_attr(&mut self, id: NodeId, name: LocalName, value: &str) {
        self.version = self.version.wrapping_add(1);
        let old = self.name_under(id, &name);
        let Some(element) = self.element_mut(id) else {
            return;
        };

        let key = name.clone();
        match element.attrs.iter_mut().find(|attr| attr.name == name) {
            Some(attr) => attr.value = value.into(),
            None => element.attrs.push(Attr { name, value: value.into() }),
        }

        element.attr_changed(&key);
        self.has_shut_sections |= self.is_shut_section(id);
        self.note_names(id, &key, old);
    }

    fn is_shut_section(&self, id: NodeId) -> bool {
        self.element(id).is_some_and(|element| element.tag() == "fieldset" && element.has_attr("disabled"))
    }

    fn is_shut_in(&self, id: NodeId) -> bool {
        let steps = self.tree_ancestors(id).zip(self.tree_ancestors(id).skip(1));
        let is_shut_out = |(inner, outer): (NodeId, NodeId)| {
            self.is_shut_section(outer) && self.children(outer).find(|child| self.node(*child).tag() == "legend") != Some(inner)
        };

        steps.into_iter().any(is_shut_out)
    }

    pub fn section_changes(&self, scope: NodeId) -> Vec<NodeId> {
        if !self.has_shut_sections {
            return Vec::new();
        }

        let is_stale = |node: &NodeId| {
            self.element(*node).is_some_and(|element| {
                let is_control = matches!(element.tag(), "input" | "button" | "select" | "textarea" | "fieldset");

                is_control && element.is_shut != self.is_shut_in(*node)
            })
        };

        self.whole(scope).into_iter().filter(is_stale).collect()
    }

    pub fn flip_shut(&mut self, id: NodeId) {
        if let Some(element) = self.element_mut(id) {
            element.is_shut = !element.is_shut;
            element.refresh_state();
        }
    }

    pub fn settle_sections(&mut self, scope: NodeId) {
        for node in self.section_changes(scope) {
            self.flip_shut(node);
        }
    }

    fn name_under(&self, id: NodeId, attr: &str) -> Option<Atom> {
        let element = self.element(id)?;
        match attr {
            "id" => element.id.clone(),
            "name" if is_reachable_by_name(element.tag()) => element.attr("name").map(Atom::from),
            _ => None,
        }
    }

    fn note_names(&mut self, id: NodeId, attr: &str, old: Option<Atom>) {
        let new = self.name_under(id, attr);
        match attr {
            "id" => self.ids.moved(id, old, new),
            _ => self.names.moved(id, old, new),
        }
    }

    pub fn remove_attr(&mut self, id: NodeId, name: &str) {
        self.version = self.version.wrapping_add(1);
        let old = self.name_under(id, name);
        let Some(element) = self.element_mut(id) else {
            return;
        };

        element.attrs.retain(|attr| &*attr.name != name);
        element.attr_changed(name);
        self.note_names(id, name, old);
    }

    pub fn detach(&mut self, id: NodeId) {
        self.version = self.version.wrapping_add(1);
        let (parent, prev, next) = {
            let node = self.node(id);
            (node.parent, node.prev, node.next)
        };
        let Some(parent) = parent else {
            return;
        };

        match prev {
            Some(prev) => self.node_mut(prev).next = next,
            None => self.node_mut(parent).first_child = next,
        }

        match next {
            Some(next) => self.node_mut(next).prev = prev,
            None => self.node_mut(parent).last_child = prev,
        }

        let node = self.node_mut(id);
        node.parent = None;
        node.prev = None;
        node.next = None;
        node.slot = None;
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        self.detach(child);
        let last = self.node(parent).last_child;
        match last {
            Some(last) => self.node_mut(last).next = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }

        let node = self.node_mut(child);
        node.parent = Some(parent);
        node.prev = last;
        self.node_mut(parent).last_child = Some(child);
    }

    pub fn insert_before(&mut self, sibling: NodeId, child: NodeId) {
        if sibling == child {
            return;
        }

        self.detach(child);
        let Some(parent) = self.node(sibling).parent else {
            return;
        };

        let prev = self.node(sibling).prev;
        match prev {
            Some(prev) => self.node_mut(prev).next = Some(child),
            None => self.node_mut(parent).first_child = Some(child),
        }

        let node = self.node_mut(child);
        node.parent = Some(parent);
        node.prev = prev;
        node.next = Some(sibling);
        self.node_mut(sibling).prev = Some(child);
    }

    pub fn remove_children(&mut self, id: NodeId) {
        while let Some(child) = self.node(id).first_child {
            self.detach(child);
        }
    }

    pub fn children(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.node(id).first_child, |child| self.node(*child).next)
    }

    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.node(id).first_child, move |node| self.next_in_tree(*node, id))
    }

    fn next_in_tree(&self, node: NodeId, scope: NodeId) -> Option<NodeId> {
        if let Some(child) = self.node(node).first_child {
            return Some(child);
        }

        let mut current = node;
        while current != scope {
            if let Some(next) = self.node(current).next {
                return Some(next);
            }

            current = self.node(current).parent?;
        }

        None
    }

    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(id), |node| {
            let node = self.node(*node);

            node.parent.or_else(|| node.shadow_root().map(|root| root.host))
        })
    }

    pub fn is_ancestor(&self, ancestor: NodeId, node: NodeId) -> bool {
        self.ancestors(node).any(|current| current == ancestor)
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.children(ROOT).find(|child| self.element(*child).is_some())
    }

    pub fn find(&self, scope: NodeId, tag: &str) -> Option<NodeId> {
        self.descendants(scope).find(|node| self.node(*node).tag() == tag)
    }

    pub fn root_of(&self, node: NodeId) -> NodeId {
        self.tree_ancestors(node).last().unwrap_or(node)
    }

    fn first_of(&self, root: NodeId, known: &[NodeId]) -> Option<NodeId> {
        let mut inside = known.iter().copied().filter(|node| self.root_of(*node) == root);
        let first = inside.next()?;
        if inside.next().is_none() {
            return Some(first);
        }

        self.descendants(root).find(|node| known.contains(node))
    }

    pub fn by_name(&self, wanted: &str) -> Option<NodeId> {
        self.first_of(ROOT, self.names.get(&Atom::from(wanted)))
    }

    pub fn by_id(&self, wanted: &str) -> Option<NodeId> {
        self.by_id_near(ROOT, wanted)
    }

    pub fn by_id_near(&self, node: NodeId, wanted: &str) -> Option<NodeId> {
        self.first_of(self.root_of(node), self.with_id(&Atom::from(wanted)))
    }

    pub fn with_id(&self, id: &Atom) -> &[NodeId] {
        self.ids.get(id)
    }

    pub fn closest(&self, node: NodeId, test: impl Fn(&Element) -> bool) -> Option<NodeId> {
        self.flat_ancestors(node).find(|current| self.element(*current).is_some_and(&test))
    }

    pub fn text_content(&self, id: NodeId) -> String {
        if let NodeData::Text(text) | NodeData::Comment(text) = &self.node(id).data {
            return text.to_string();
        }

        self.descendants(id).filter_map(|node| self.node(node).text()).collect()
    }

    pub fn title(&self) -> Option<String> {
        let title = self.text_content(self.find(ROOT, "title")?);
        let clean = title.split_whitespace().collect::<Vec<_>>().join(" ");

        Some(clean).filter(|text| !text.is_empty())
    }

    pub fn serialize_children(&self, id: NodeId, out: &mut String) {
        for child in self.children(id) {
            self.serialize(child, out);
        }
    }

    pub fn serialize(&self, id: NodeId, out: &mut String) {
        let element = match &self.node(id).data {
            NodeData::Text(text) => {
                let parent = self.node(id).parent.map_or("", |parent| self.node(parent).tag());
                match matches!(parent, "script" | "style" | "noscript" | "iframe" | "xmp") {
                    true => out.push_str(text),
                    false => escape_into(text, false, out),
                }

                return;
            }
            NodeData::Comment(text) => {
                out.push_str("<!--");
                out.push_str(text);
                out.push_str("-->");
                return;
            }
            NodeData::Element(element) => element,
            _ => {
                self.serialize_children(id, out);
                return;
            }
        };

        out.push('<');
        out.push_str(element.tag());
        for attr in &element.attrs {
            out.push(' ');
            out.push_str(&attr.name);
            out.push_str("=\"");
            escape_into(&attr.value, true, out);
            out.push('"');
        }

        out.push('>');
        if matches!(element.tag(), "area" | "base" | "br" | "img" | "input" | "hr" | "meta" | "link" | "wbr" | "col" | "source" | "track" | "embed") {
            return;
        }

        self.serialize_children(id, out);
        out.push_str("</");
        out.push_str(element.tag());
        out.push('>');
    }
}

pub fn escape_into(text: &str, quotes: bool, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if quotes => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}

pub fn name_in(space: &str, tag: &str) -> QualName {
    QualName::new(None, html5ever::Namespace::from(space), LocalName::from(tag))
}

pub fn html_name(tag: &str) -> QualName {
    QualName::new(None, ns!(html), LocalName::from(tag))
}

pub struct FlatChildren<'a> {
    dom: &'a Dom,
    next: Option<NodeId>,
    assigned: std::slice::Iter<'a, NodeId>,
}

impl Iterator for FlatChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        let Some(node) = self.next else {
            return self.assigned.next().copied();
        };

        self.next = self.dom.node(node).next;

        Some(node)
    }
}

struct Sink {
    dom: RefCell<Dom>,
    takes_shadows: bool,
    shadows: RefCell<Vec<(NodeId, NodeId)>>,
}

impl Sink {
    fn new(dom: Dom) -> Sink {
        Sink { dom: RefCell::new(dom), takes_shadows: false, shadows: RefCell::default() }
    }

    fn append_text(&self, last: Option<NodeId>, text: &StrTendril) -> Option<NodeId> {
        let mut dom = self.dom.borrow_mut();
        if let Some(NodeData::Text(existing)) = last.map(|node| &mut dom.node_mut(node).data) {
            let mut joined = std::mem::take(existing).into_string();
            joined.push_str(text);
            *existing = joined.into_boxed_str();

            return None;
        }

        Some(dom.create_text(text))
    }
}

impl TreeSink for Sink {
    type Handle = NodeId;
    type Output = Dom;
    type ElemName<'a> = std::cell::Ref<'a, QualName>;

    fn finish(self) -> Dom {
        self.dom.into_inner()
    }

    fn parse_error(&self, _message: Cow<'static, str>) {}

    fn get_document(&self) -> NodeId {
        ROOT
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> Self::ElemName<'a> {
        std::cell::Ref::map(self.dom.borrow(), |dom| &dom.element(*target).unwrap().name)
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, _flags: ElementFlags) -> NodeId {
        let mut dom = self.dom.borrow_mut();
        let id = dom.create_element(name);
        for attr in attrs {
            dom.set_attr(id, attr.name.local, &attr.value);
        }

        id
    }

    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.dom.borrow_mut().create_comment(&text)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> NodeId {
        self.dom.borrow_mut().create_comment("")
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let node = match child {
            NodeOrText::AppendNode(node) => Some(node),
            NodeOrText::AppendText(text) => {
                let last = self.dom.borrow().node(*parent).last_child;
                self.append_text(last, &text)
            }
        };

        if let Some(node) = node {
            self.dom.borrow_mut().append(*parent, node);
        }
    }

    fn append_based_on_parent_node(&self, element: &NodeId, prev_element: &NodeId, child: NodeOrText<NodeId>) {
        if self.dom.borrow().node(*element).parent.is_some() {
            self.append_before_sibling(element, child);
            return;
        }

        self.append(prev_element, child);
    }

    fn append_doctype_to_document(&self, _name: StrTendril, _public_id: StrTendril, _system_id: StrTendril) {}

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        let shadows = self.shadows.borrow();

        shadows.iter().find(|(template, _)| template == target).map_or(*target, |(_, root)| *root)
    }

    fn allow_declarative_shadow_roots(&self, _parent: &NodeId) -> bool {
        self.takes_shadows
    }

    fn attach_declarative_shadow(&self, host: &NodeId, template: &NodeId, attrs: &[Attribute]) -> bool {
        let mut dom = self.dom.borrow_mut();
        if dom.element(*host).is_none_or(|element| element.shadow.is_some()) {
            return false;
        }

        let is_open = attrs.iter().any(|attr| &*attr.name.local == "shadowrootmode" && attr.value.eq_ignore_ascii_case("open"));
        let root = dom.attach_shadow(*host, is_open);
        self.shadows.borrow_mut().push((*template, root));

        true
    }

    fn same_node(&self, first: &NodeId, second: &NodeId) -> bool {
        first == second
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.dom.borrow_mut().quirks = mode;
    }

    fn append_before_sibling(&self, sibling: &NodeId, new_node: NodeOrText<NodeId>) {
        let node = match new_node {
            NodeOrText::AppendNode(node) => Some(node),
            NodeOrText::AppendText(text) => {
                let prev = self.dom.borrow().node(*sibling).prev;
                self.append_text(prev, &text)
            }
        };

        if let Some(node) = node {
            self.dom.borrow_mut().insert_before(*sibling, node);
        }
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut dom = self.dom.borrow_mut();
        for attr in attrs {
            let exists = dom.element(*target).is_some_and(|element| element.has_attr(&attr.name.local));
            if !exists {
                dom.set_attr(*target, attr.name.local, &attr.value);
            }
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        self.dom.borrow_mut().detach(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        let mut dom = self.dom.borrow_mut();
        while let Some(child) = dom.node(*node).first_child {
            dom.append(*new_parent, child);
        }
    }
}


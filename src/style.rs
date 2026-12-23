use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ptr;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Instant;

use euclid::{Scale, Size2D};
use html5ever::tree_builder::QuirksMode as HtmlQuirks;
use html5ever::{local_name, ns};
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::{BLOOM_HASH_MASK, BloomFilter};
use selectors::parser::Component;
use selectors::context::{MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, SelectorCaches};
use selectors::matching::{ElementSelectorFlags, MatchingContext, QuirksMode, VisitedHandlingMode, matches_selector_list};
use selectors::sink::Push;
use selectors::{Element as SelectorsElement, OpaqueElement, SelectorList};
use serde::{Deserialize, Serialize};
use servo_arc::{Arc, ArcBorrow};
use style::applicable_declarations::ApplicableDeclarationBlock;
use style::attr::AttrValue as StyleAttrValue;
use style::bloom::each_relevant_element_hash;
use style::color::AbsoluteColor;
use style::context::{
    RegisteredSpeculativePainter, RegisteredSpeculativePainters, SharedStyleContext, StyleContext,
};
use style::data::{ElementDataMut, ElementDataRef, ElementDataWrapper};
use style::device::Device;
use style::device::servo::{FontMetricsProvider, MediaData};
use style::dom::{
    LayoutIterator, NodeInfo, OpaqueNode, TDocument, TElement, TNode, TShadowRoot,
};
use style::font_metrics::FontMetrics;
use style::global_style_data::GLOBAL_STYLE_DATA;
use style::invalidation::element::restyle_hints::RestyleHint;
use style::media_queries::{MediaList, MediaType};
use style::properties::style_structs::Font;
use style::properties::{
    ComputedValues, PropertyDeclarationBlock, PropertyDeclarationId, PropertyId, parse_style_attribute,
};
use style::queries::values::{
    PrefersColorScheme, PrefersContrast, PrefersReducedMotion, PrefersReducedTransparency,
};
use style::rule_tree::{CascadeLevel, CascadeOrigin, StyleSourceBorrow};
use style::selector_parser::{NonTSPseudoClass, PseudoElement, RestyleDamage, SelectorImpl, SelectorParser, SnapshotMap};
use style::servo::animation::{Animation, AnimationSetKey, AnimationState, DocumentAnimationSet, Transition};
use style::servo::attr::AttrIdentifier;
use style::servo::media_features::PointerCapabilities;
use style::servo::selector_parser::{Lang, ServoElementSnapshot, SnapshotFlags, extended_filtering};
use style::shared_lock::{Locked, SharedRwLock, StylesheetGuards, SharedRwLockReadGuard};
use style::stylesheets::keyframes_rule::Keyframe;
use style::stylesheets::layer_rule::LayerOrder;
use style::font_face::{FontFaceRule, FontFaceSourceFormat, FontFaceSourceFormatKeyword, Source};
use style::stylesheets::import_rule::{ImportLayer, ImportRule, ImportSheet, ImportSupportsCondition};
use style::stylesheets::{AllowImportRules, CssRuleType, CustomMediaEvaluator, DocumentStyleSheet, Origin, Stylesheet, StylesheetLoader, UrlExtraData, CssRule, CssRules};
use style::url::CssUrl;
use cssparser::SourceLocation;
use style::values::computed::font::FontStyle;
use style::author_styles::AuthorStyles;
use style::invalidation::stylesheets::RuleChangeKind;
use style::stylist::{CascadeData, Stylist};
use style::traversal::{DomTraversal, recalc_style_at};
use style::traversal_flags::TraversalFlags;
use style::values::computed::font::{GenericFontFamily, QueryFontMetricsFlags};
use style::values::computed::{CSSPixelLength, Display, Length};
use style::values::{AtomIdent, AtomString};
use style::{Atom, LocalName, Namespace};
use stylo_dom::ElementState;
use url::Url;

use crate::dom::{Dom, Element, FlatChildren, Node, NodeData, NodeId, ROOT};
use crate::fonts::{self, FontRule, FontSource};

const MOST_PARSED: usize = 512;
const UA_CSS: &str = include_str!("ua.css");
const QUIRKS_CSS: &str = "form { margin-bottom: 1em; } table { line-height: initial; font: initial; text-align: start;
    white-space: initial; }";

pub static LOCK: LazyLock<SharedRwLock> = LazyLock::new(SharedRwLock::new);

thread_local! {
    static CURRENT_DOM: Cell<*const Dom> = const { Cell::new(ptr::null()) };
}

pub fn enable_features() {
    macro_rules! enable {
        ($($name:tt),* $(,)?) => {
            $(stylo_static_prefs::set_pref!($name, true);)*
        };
    }

    enable!(
        "layout.css.at-scope.enabled",
        "layout.css.backdrop-filter.enabled",
        "layout.css.background-clip.text.enabled",
        "layout.css.columns.enabled",
        "layout.css.contain.enabled",
        "layout.css.counters.enabled",
        "layout.css.has-selector.enabled",
        "layout.css.masking.enabled",
        "layout.css.nth-child-of.enabled",
        "layout.css.text-overflow.enabled",
        "layout.css.line-clamp.enabled",
        "layout.css.display-webkit-box.enabled",
        "layout.css.word-break.break-word.enabled",
        "layout.css.scroll-behavior.enabled",
        "layout.css.svg-properties.enabled",
        "layout.css.overscroll-behavior.enabled",
    );
}

#[derive(Clone, Copy)]
pub struct NodeRef<'a>(&'a Node);

impl<'a> NodeRef<'a> {
    fn dom(self) -> &'a Dom {
        unsafe { &*CURRENT_DOM.get() }
    }

    fn at(self, id: Option<NodeId>) -> Option<NodeRef<'a>> {
        id.map(|id| NodeRef(self.dom().node(id)))
    }

    fn motion_key(self, pseudo: Option<PseudoElement>) -> AnimationSetKey {
        AnimationSetKey::new(TNode::opaque(&self), pseudo)
    }

    fn el(self) -> &'a Element {
        self.0.element().expect("style asked for a non element")
    }

    fn sibling(self, step: impl Fn(&Node) -> Option<NodeId>) -> Option<NodeRef<'a>> {
        let mut current = self.at(step(self.0));
        while let Some(node) = current {
            if node.0.element().is_some() {
                return Some(node);
            }

            current = node.at(step(node.0));
        }

        None
    }

    fn data(self) -> &'a Option<ElementDataWrapper> {
        unsafe { &*self.el().style_data.get() }
    }

    fn inherited_lang(self) -> Option<&'a str> {
        let dom = self.dom();
        dom.ancestors(self.0.id).find_map(|id| dom.element(id)?.attr("lang"))
    }
}

impl PartialEq for NodeRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        ptr::eq(self.0, other.0)
    }
}

impl Eq for NodeRef<'_> {}

impl Hash for NodeRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.id.hash(state);
    }
}

impl fmt::Debug for NodeRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.0.tag(), self.0.id.raw())
    }
}

impl NodeInfo for NodeRef<'_> {
    fn is_element(&self) -> bool {
        self.0.element().is_some()
    }

    fn is_text_node(&self) -> bool {
        self.0.text().is_some()
    }
}

impl<'a> TDocument for NodeRef<'a> {
    type ConcreteNode = NodeRef<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        *self
    }

    fn is_html_document(&self) -> bool {
        true
    }

    fn quirks_mode(&self) -> QuirksMode {
        convert_quirks(self.dom().quirks)
    }

    fn shared_lock(&self) -> &SharedRwLock {
        &LOCK
    }
}

impl<'a> TShadowRoot for NodeRef<'a> {
    type ConcreteNode = NodeRef<'a>;

    fn as_node(&self) -> Self::ConcreteNode {
        *self
    }

    fn host(&self) -> NodeRef<'a> {
        let root = self.0.shadow_root().expect("asked for the host of an ordinary node");

        NodeRef(self.dom().node(root.host))
    }

    fn style_data<'b>(&self) -> Option<&'b CascadeData>
    where
        Self: 'b,
    {
        self.0.shadow_root()?.rules.as_deref()
    }
}

impl<'a> TNode for NodeRef<'a> {
    type ConcreteElement = NodeRef<'a>;
    type ConcreteDocument = NodeRef<'a>;
    type ConcreteShadowRoot = NodeRef<'a>;

    fn parent_node(&self) -> Option<Self> {
        self.at(self.0.parent)
    }

    fn first_child(&self) -> Option<Self> {
        self.at(self.0.first_child)
    }

    fn last_child(&self) -> Option<Self> {
        self.at(self.0.last_child)
    }

    fn prev_sibling(&self) -> Option<Self> {
        self.at(self.0.prev)
    }

    fn next_sibling(&self) -> Option<Self> {
        self.at(self.0.next)
    }

    fn owner_doc(&self) -> Self::ConcreteDocument {
        NodeRef(self.dom().node(ROOT))
    }

    fn is_in_document(&self) -> bool {
        true
    }

    fn traversal_parent(&self) -> Option<Self> {
        self.at(self.dom().flat_parent(self.0.id)).filter(NodeInfo::is_element)
    }

    fn opaque(&self) -> OpaqueNode {
        OpaqueNode(self.0.id.raw() as usize)
    }

    fn debug_id(self) -> usize {
        self.0.id.raw() as usize
    }

    fn as_element(&self) -> Option<Self> {
        Some(*self).filter(NodeInfo::is_element)
    }

    fn as_document(&self) -> Option<Self> {
        Some(*self).filter(|node| matches!(node.0.data, NodeData::Document))
    }

    fn as_shadow_root(&self) -> Option<Self> {
        Some(*self).filter(|node| node.0.shadow_root().is_some())
    }
}

impl SelectorsElement for NodeRef<'_> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(self.0)
    }

    fn parent_element(&self) -> Option<Self> {
        self.at(self.0.parent).filter(NodeInfo::is_element)
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        self.at(self.0.parent).is_some_and(|parent| parent.0.shadow_root().is_some())
    }

    fn containing_shadow_host(&self) -> Option<Self> {
        self.containing_shadow().map(|root| root.host())
    }

    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.sibling(|node| node.prev)
    }

    fn next_sibling_element(&self) -> Option<Self> {
        self.sibling(|node| node.next)
    }

    fn first_element_child(&self) -> Option<Self> {
        let child = self.at(self.0.first_child)?;

        child.as_element().or_else(|| child.next_sibling_element())
    }

    fn is_html_element_in_html_document(&self) -> bool {
        self.el().is_html()
    }

    fn has_local_name(&self, name: &html5ever::LocalName) -> bool {
        self.el().name.local == *name
    }

    fn has_namespace(&self, namespace: &html5ever::Namespace) -> bool {
        self.el().name.ns == *namespace
    }

    fn is_same_type(&self, other: &Self) -> bool {
        self.el().name.local == other.el().name.local && self.el().name.ns == other.el().name.ns
    }

    fn attr_matches(
        &self,
        _namespace: &NamespaceConstraint<&Namespace>,
        name: &LocalName,
        operation: &AttrSelectorOperation<&AtomString>,
    ) -> bool {
        self.el().attr(name).is_some_and(|value| operation.eval_str(value))
    }

    fn match_non_ts_pseudo_class(&self, pseudo: &NonTSPseudoClass, context: &mut MatchingContext<SelectorImpl>) -> bool {
        match pseudo {
            NonTSPseudoClass::Lang(lang) => self.match_element_lang(None, lang),
            NonTSPseudoClass::Link | NonTSPseudoClass::AnyLink => self.is_link(),
            NonTSPseudoClass::Visited => {
                self.is_link() && context.visited_handling() == VisitedHandlingMode::RelevantLinkVisited
            }
            NonTSPseudoClass::CustomState(_) | NonTSPseudoClass::MozTableBorderNonzero => false,
            _ => self.el().state.intersects(pseudo.state_flag()),
        }
    }

    fn match_pseudo_element(&self, _pseudo: &PseudoElement, _context: &mut MatchingContext<SelectorImpl>) -> bool {
        false
    }

    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        let own = flags.for_self();
        if !own.is_empty() {
            let slot = &self.el().selector_flags;
            slot.set(slot.get() | own);
        }

        let inherited = flags.for_parent();
        if inherited.is_empty() {
            return;
        }

        if let Some(parent) = SelectorsElement::parent_element(self) {
            let slot = &parent.el().selector_flags;
            slot.set(slot.get() | inherited);
        }
    }

    fn is_link(&self) -> bool {
        self.el().is_link()
    }

    fn assigned_slot(&self) -> Option<Self> {
        self.at(self.0.slot)
    }

    fn is_html_slot_element(&self) -> bool {
        self.el().is_html() && self.el().name.local == local_name!("slot")
    }

    fn has_id(&self, id: &AtomIdent, case: CaseSensitivity) -> bool {
        self.el().id.as_ref().is_some_and(|own| case.eq(own.as_bytes(), id.as_bytes()))
    }

    fn has_class(&self, name: &AtomIdent, case: CaseSensitivity) -> bool {
        self.el().classes.iter().any(|class| case.eq(class.as_bytes(), name.as_bytes()))
    }

    fn has_custom_state(&self, _name: &AtomIdent) -> bool {
        false
    }

    fn imported_part(&self, name: &AtomIdent) -> Option<AtomIdent> {
        let (inner, _) = self.exported_parts().find(|(_, outer)| *outer == &*name.0)?;

        Some(AtomIdent::from(inner))
    }

    fn is_part(&self, name: &AtomIdent) -> bool {
        self.part_names().any(|part| part == &*name.0)
    }

    fn is_empty(&self) -> bool {
        self.dom()
            .children(self.0.id)
            .all(|child| matches!(self.dom().node(child).data, NodeData::Comment(_)))
    }

    fn is_root(&self) -> bool {
        self.0.parent == Some(ROOT)
    }

    fn add_element_unique_hashes(&self, filter: &mut BloomFilter) -> bool {
        each_relevant_element_hash(*self, |hash| filter.insert_hash(hash & BLOOM_HASH_MASK));

        true
    }
}

impl<'a> NodeRef<'a> {
    fn part_names(self) -> impl Iterator<Item = &'a str> {
        self.el().attr("part").unwrap_or("").split_ascii_whitespace()
    }

    fn exported_parts(self) -> impl Iterator<Item = (&'a str, &'a str)> {
        let list = self.el().attr("exportparts").unwrap_or("").split(',').map(str::trim).filter(|part| !part.is_empty());

        list.map(|part| part.split_once(':').map_or((part, part), |(inner, outer)| (inner.trim(), outer.trim())))
    }
}

pub struct ChildIter<'a>(&'a Dom, FlatChildren<'a>);

impl<'a> Iterator for ChildIter<'a> {
    type Item = NodeRef<'a>;

    fn next(&mut self) -> Option<NodeRef<'a>> {
        self.1.next().map(|node| NodeRef(self.0.node(node)))
    }
}

impl<'a> TElement for NodeRef<'a> {
    type ConcreteNode = NodeRef<'a>;
    type TraversalChildrenIterator = ChildIter<'a>;

    fn as_node(&self) -> Self {
        *self
    }

    fn traversal_children(&self) -> LayoutIterator<ChildIter<'a>> {
        let dom = self.dom();

        LayoutIterator(ChildIter(dom, dom.flat_children(self.0.id)))
    }

    fn inheritance_parent(&self) -> Option<Self> {
        TNode::traversal_parent(self)
    }

    fn is_html_element(&self) -> bool {
        self.el().is_html()
    }

    fn is_mathml_element(&self) -> bool {
        self.el().name.ns == ns!(mathml)
    }

    fn is_svg_element(&self) -> bool {
        self.el().name.ns == ns!(svg)
    }

    fn style_attribute(&self) -> Option<ArcBorrow<'_, Locked<PropertyDeclarationBlock>>> {
        self.el().inline_style.as_ref().map(|block| block.borrow_arc())
    }

    fn animation_rule(&self, context: &SharedStyleContext) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        context.animations.get_animation_declarations(&self.motion_key(None), context.current_time_for_animations, &LOCK)
    }

    fn transition_rule(&self, context: &SharedStyleContext) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        context.animations.get_transition_declarations(&self.motion_key(None), context.current_time_for_animations, &LOCK)
    }

    fn state(&self) -> ElementState {
        self.el().state
    }

    fn has_part_attr(&self) -> bool {
        self.el().has_attr("part")
    }

    fn exports_any_part(&self) -> bool {
        self.el().has_attr("exportparts")
    }

    fn each_part<F: FnMut(&AtomIdent)>(&self, mut callback: F) {
        self.part_names().for_each(|part| callback(&AtomIdent::from(part)));
    }

    fn each_exported_part<F: FnMut(&AtomIdent)>(&self, name: &AtomIdent, mut callback: F) {
        for (_, outer) in self.exported_parts().filter(|(inner, _)| *inner == &*name.0) {
            callback(&AtomIdent::from(outer));
        }
    }

    fn id(&self) -> Option<&Atom> {
        self.el().id.as_ref()
    }

    fn each_class<F: FnMut(&AtomIdent)>(&self, mut callback: F) {
        for class in &self.el().classes {
            callback(AtomIdent::cast(class));
        }
    }

    fn each_custom_state<F: FnMut(&AtomIdent)>(&self, _callback: F) {}

    fn each_attr_name<F: FnMut(&LocalName)>(&self, mut callback: F) {
        for attr in &self.el().attrs {
            callback(LocalName::cast(&attr.name));
        }
    }

    fn has_dirty_descendants(&self) -> bool {
        self.el().dirty_descendants.get()
    }

    fn has_snapshot(&self) -> bool {
        self.el().has_snapshot.get()
    }

    fn handled_snapshot(&self) -> bool {
        self.el().handled_snapshot.get()
    }

    unsafe fn set_handled_snapshot(&self) {
        self.el().handled_snapshot.set(true);
    }

    unsafe fn set_dirty_descendants(&self) {
        self.el().dirty_descendants.set(true);
    }

    unsafe fn unset_dirty_descendants(&self) {
        self.el().dirty_descendants.set(false);
    }

    fn store_children_to_process(&self, _count: isize) {}

    fn did_process_child(&self) -> isize {
        0
    }

    unsafe fn ensure_data(&self) -> ElementDataMut<'_> {
        let slot = unsafe { &mut *self.el().style_data.get() };

        slot.get_or_insert_with(ElementDataWrapper::default).borrow_mut()
    }

    unsafe fn clear_data(&self) {
        unsafe { *self.el().style_data.get() = None };
    }

    fn has_data(&self) -> bool {
        self.data().is_some()
    }

    fn borrow_data(&self) -> Option<ElementDataRef<'_>> {
        self.data().as_ref().map(ElementDataWrapper::borrow)
    }

    fn mutate_data(&self) -> Option<ElementDataMut<'_>> {
        self.data().as_ref().map(ElementDataWrapper::borrow_mut)
    }

    fn skip_item_display_fixup(&self) -> bool {
        false
    }

    fn may_have_animations(&self) -> bool {
        self.el().animated.get()
    }

    fn set_may_have_animations(&self) {
        self.el().animated.set(true);
    }

    fn has_animations(&self, context: &SharedStyleContext) -> bool {
        self.may_have_animations() && context.animations.has_active_animations_or_transitions(&self.motion_key(None))
    }

    fn has_css_animations(&self, context: &SharedStyleContext, pseudo: Option<PseudoElement>) -> bool {
        self.may_have_animations() && context.animations.has_active_animations(&self.motion_key(pseudo))
    }

    fn has_css_transitions(&self, context: &SharedStyleContext, pseudo: Option<PseudoElement>) -> bool {
        self.may_have_animations() && context.animations.has_active_transitions(&self.motion_key(pseudo))
    }

    fn shadow_root(&self) -> Option<Self> {
        self.at(self.el().shadow)
    }

    fn containing_shadow(&self) -> Option<Self> {
        self.at(self.dom().scope_of(self.0.id))
    }

    fn lang_attr(&self) -> Option<AtomString> {
        self.el().attr("lang").map(AtomString::from)
    }

    fn match_element_lang(&self, override_lang: Option<Option<AtomString>>, value: &Lang) -> bool {
        match override_lang {
            Some(Some(lang)) => extended_filtering(&lang, value),
            Some(None) => false,
            None => self.inherited_lang().is_some_and(|lang| extended_filtering(lang, value)),
        }
    }

    fn is_html_document_body_element(&self) -> bool {
        self.el().name.local == local_name!("body")
    }

    fn has_unique_presentational_hints(&self) -> bool {
        self.el().hints.is_some()
    }

    fn synthesize_presentational_hints_for_legacy_attributes<'b, V>(&self, hints: &mut V)
    where
        V: Push<ApplicableDeclarationBlock<'b>>,
        Self: 'b,
    {
        let Some(block) = &self.el().hints else {
            return;
        };

        hints.push(ApplicableDeclarationBlock::from_declarations(
            StyleSourceBorrow::from_declarations(unsafe { std::mem::transmute::<ArcBorrow<_>, ArcBorrow<_>>(block.borrow_arc()) }),
            CascadeLevel::new(CascadeOrigin::PresHints),
            LayerOrder::root(),
        ));
    }

    fn local_name(&self) -> &html5ever::LocalName {
        &self.el().name.local
    }

    fn namespace(&self) -> &html5ever::Namespace {
        &self.el().name.ns
    }

    fn query_container_size(&self, _display: &Display) -> euclid::default::Size2D<Option<app_units::Au>> {
        euclid::default::Size2D::new(None, None)
    }

    fn has_selector_flags(&self, flags: ElementSelectorFlags) -> bool {
        self.el().selector_flags.get().contains(flags)
    }

    fn relative_selector_search_direction(&self) -> ElementSelectorFlags {
        self.el()
            .selector_flags
            .get()
            .intersection(ElementSelectorFlags::RELATIVE_SELECTOR_SEARCH_DIRECTION_ANCESTOR_SIBLING)
    }

    fn get_attr(&self, attr: &LocalName, _namespace: &Namespace) -> Option<String> {
        self.el().attr(attr).map(str::to_string)
    }
}

struct Traversal<'a> {
    context: SharedStyleContext<'a>,
}

impl<'a> DomTraversal<NodeRef<'a>> for Traversal<'a> {
    fn process_preorder<F: FnMut(NodeRef<'a>)>(
        &self,
        context: &mut StyleContext<NodeRef<'a>>,
        node: NodeRef<'a>,
        note_child: F,
    ) {
        let Some(element) = node.as_element() else {
            return;
        };

        let mut data = unsafe { element.ensure_data() };
        recalc_style_at(self, context, element, &mut data, note_child);
        unsafe { element.unset_dirty_descendants() };
    }

    fn process_postorder(&self, _context: &mut StyleContext<NodeRef<'a>>, _node: NodeRef<'a>) {}

    fn needs_postorder_traversal() -> bool {
        false
    }

    fn shared_context(&self) -> &SharedStyleContext<'_> {
        &self.context
    }
}

struct NoPainters;

impl RegisteredSpeculativePainters for NoPainters {
    fn get(&self, _name: &Atom) -> Option<&dyn RegisteredSpeculativePainter> {
        None
    }
}

#[derive(Debug)]
struct Metrics;

impl FontMetricsProvider for Metrics {
    fn query_font_metrics(
        &self,
        _vertical: bool,
        font: &Font,
        base_size: CSSPixelLength,
        _flags: QueryFontMetricsFlags,
    ) -> FontMetrics {
        fonts::with(|fonts| {
            let face = fonts.primary_face(font);
            let metrics = fonts.metrics(face, base_size.px());

            FontMetrics {
                x_height: Some(Length::new(metrics.x_height)),
                zero_advance_measure: Some(Length::new(metrics.zero_width)),
                cap_height: Some(Length::new(metrics.cap_height)),
                ascent: Length::new(metrics.ascent),
                ..FontMetrics::default()
            }
        })
    }

    fn base_size_for_generic(&self, generic: GenericFontFamily) -> Length {
        match generic {
            GenericFontFamily::Monospace => Length::new(13.0),
            _ => Length::new(16.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub scale: f32,
    pub dark: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Damage {
    None,
    Repaint,
    Relayout,
}

pub struct StyleEngine {
    stylist: Stylist,
    snapshots: SnapshotMap,
    pub base: UrlExtraData,
    author_sheets: Vec<DocumentStyleSheet>,
    animations: DocumentAnimationSet,
    started: Instant,
    imports: RefCell<Vec<PendingImport>>,
    shadow_sheets: HashMap<NodeId, Vec<DocumentStyleSheet>>,
    shadows_stale: bool,
    parsed: RefCell<HashMap<Box<str>, Rc<SelectorList<SelectorImpl>>>>,
}

pub struct PendingImport {
    rule: Arc<Locked<ImportRule>>,
    media: String,
    pub url: Option<Url>,
}

struct ImportKeeper<'a>(&'a RefCell<Vec<PendingImport>>);

impl StylesheetLoader for ImportKeeper<'_> {
    fn request_stylesheet(
        &self,
        url: CssUrl,
        source_location: SourceLocation,
        lock: &SharedRwLock,
        media: Arc<Locked<MediaList>>,
        supports: Option<ImportSupportsCondition>,
        layer: ImportLayer,
    ) -> Arc<Locked<ImportRule>> {
        let is_refused = supports.as_ref().is_some_and(|supports| !supports.enabled);
        let stylesheet = match is_refused {
            true => ImportSheet::Refused,
            false => ImportSheet::new_pending(),
        };
        let address = url.url().map(|url| url.as_ref().clone());
        let media = style_traits::ToCss::to_css_string(media.read_with(&lock.read()));
        let rule = Arc::new(lock.wrap(ImportRule { url, stylesheet, supports, layer, source_location }));
        if !is_refused {
            self.0.borrow_mut().push(PendingImport { rule: rule.clone(), media, url: address });
        }

        rule
    }
}

pub struct MotionEvent {
    pub node: NodeId,
    pub pseudo: &'static str,
    pub kind: &'static str,
    pub name: String,
    pub elapsed: f64,
}

fn convert_quirks(quirks: HtmlQuirks) -> QuirksMode {
    match quirks {
        HtmlQuirks::Quirks => QuirksMode::Quirks,
        HtmlQuirks::LimitedQuirks => QuirksMode::LimitedQuirks,
        HtmlQuirks::NoQuirks => QuirksMode::NoQuirks,
    }
}

fn media_data(viewport: Viewport, quirks: QuirksMode) -> MediaData {
    let scheme = match viewport.dark {
        true => PrefersColorScheme::Dark,
        false => PrefersColorScheme::Light,
    };

    MediaData {
        media_type: MediaType::screen(),
        viewport_size: Size2D::new(viewport.width, viewport.height),
        device_size: Size2D::new(viewport.width * viewport.scale, viewport.height * viewport.scale),
        device_pixel_ratio: Scale::new(viewport.scale),
        quirks_mode: quirks,
        prefers_color_scheme: scheme,
        prefers_contrast: PrefersContrast::NoPreference,
        prefers_reduced_motion: PrefersReducedMotion::Reduce,
        prefers_reduced_transparency: PrefersReducedTransparency::NoPreference,
        primary_pointer_capabilities: PointerCapabilities::default(),
        all_pointer_capabilities: PointerCapabilities::default(),
    }
}

enum Hint {
    Id(Atom),
    Class(Atom),
    Tag(LocalName),
    Any,
}

impl Hint {
    fn of(list: &SelectorList<SelectorImpl>) -> Hint {
        let [selector] = list.slice() else {
            return Hint::Any;
        };

        let mut hint = Hint::Any;
        for part in selector.iter() {
            hint = match (part, hint) {
                (Component::ID(id), _) => return Hint::Id(id.0.clone()),
                (Component::Class(class), _) => Hint::Class(class.0.clone()),
                (Component::LocalName(name), Hint::Any) if name.name == name.lower_name => Hint::Tag(name.name.clone()),
                (_, hint) => hint,
            };
        }

        hint
    }

    fn allows(&self, element: &Element) -> bool {
        match self {
            Hint::Id(id) => element.id.as_ref() == Some(id),
            Hint::Class(class) => element.classes.contains(class),
            Hint::Tag(name) => element.name.local == name.0,
            Hint::Any => true,
        }
    }
}

impl StyleEngine {
    pub fn new(base: &Url, quirks: HtmlQuirks, viewport: Viewport) -> StyleEngine {
        let quirks = convert_quirks(quirks);
        let defaults = ComputedValues::initial_values_with_font_override(Font::initial_values());
        let device = Device::new(
            defaults,
            Box::new(Metrics),
            "Submit".into(),
            (0x7461726e, 0x6c616b65),
            media_data(viewport, quirks),
        );
        let mut engine = StyleEngine {
            stylist: Stylist::new(device, quirks),
            snapshots: SnapshotMap::new(),
            base: UrlExtraData(Arc::new(base.clone())),
            author_sheets: Vec::new(),
            animations: DocumentAnimationSet::default(),
            started: Instant::now(),
            imports: RefCell::default(),
            shadow_sheets: HashMap::new(),
            shadows_stale: false,
            parsed: RefCell::default(),
        };
        let rules = match quirks {
            QuirksMode::Quirks => [UA_CSS, QUIRKS_CSS].concat(),
            _ => UA_CSS.to_string(),
        };
        let sheet = engine.parse_sheet(&rules, base, Origin::UserAgent, "");
        engine.stylist.append_stylesheet(sheet, &LOCK.read());

        engine
    }

    pub fn parse_sheet(&self, css: &str, base: &Url, origin: Origin, media: &str) -> DocumentStyleSheet {
        let url_data = UrlExtraData(Arc::new(base.clone()));
        let media_list = parse_media(media, &url_data, self.stylist.quirks_mode());
        let sheet = Stylesheet::from_str(
            css,
            url_data,
            origin,
            Arc::new(LOCK.wrap(media_list)),
            LOCK.clone(),
            Some(&ImportKeeper(&self.imports)),
            None,
            self.stylist.quirks_mode(),
            AllowImportRules::Yes,
        );

        DocumentStyleSheet(Arc::new(sheet))
    }

    pub fn describe_sheet(&self, sheet: &DocumentStyleSheet) -> String {
        let guard = LOCK.read();
        let rules = sheet.0.contents.read_with(&guard).rules(&guard);

        serde_json::Value::from(rules.iter().map(|rule| describe_rule(rule, &guard)).collect::<Vec<_>>()).to_string()
    }

    pub fn insert_rule(&mut self, sheet: &DocumentStyleSheet, text: &str, index: usize) -> bool {
        let list = {
            let guard = LOCK.read();

            sheet.0.contents.read_with(&guard).rules.clone()
        };
        let parsed = {
            let guard = LOCK.read();
            let contents = sheet.0.contents.read_with(&guard);

            list.read_with(&guard).parse_rule_for_insert(
                &LOCK,
                text,
                contents,
                index,
                Default::default(),
                None,
                Some(&ImportKeeper(&self.imports)),
                AllowImportRules::Yes,
            )
        };
        let Ok(rule) = parsed else {
            return false;
        };

        list.write_with(&mut LOCK.write()).0.insert(index, rule.clone());
        self.rule_changed(sheet, &rule, RuleChangeKind::Insertion);

        true
    }

    fn rule_changed(&mut self, sheet: &DocumentStyleSheet, rule: &CssRule, kind: RuleChangeKind) {
        self.shadow_sheets.retain(|_, sheets| !sheets.contains(sheet));
        if self.author_sheets.contains(sheet) {
            self.stylist.rule_changed(sheet, rule, &LOCK.read(), kind, &[]);
        }
    }

    pub fn remove_rule(&mut self, sheet: &DocumentStyleSheet, index: usize) -> bool {
        let list = {
            let guard = LOCK.read();

            sheet.0.contents.read_with(&guard).rules.clone()
        };

        let Some(rule) = list.read_with(&LOCK.read()).0.get(index).cloned() else {
            return false;
        };

        self.rule_changed(sheet, &rule, RuleChangeKind::Removal);

        list.write_with(&mut LOCK.write()).remove_rule(index).is_ok()
    }

    pub fn color(&self, text: &str) -> Option<crate::canvas::Color> {
        use style::properties::PropertyDeclaration;

        let block = self.parse_block(&format!("color:{text}"), CssRuleType::Style)?;
        let guard = LOCK.read();
        let PropertyDeclaration::Color(value) = block.read_with(&guard).declarations().first()? else {
            return None;
        };

        let color = value.0.to_computed_color(None).ok()?;

        Some(color_bytes(&color.resolve_to_absolute(&AbsoluteColor::BLACK)))
    }

    pub fn take_imports(&self) -> Vec<PendingImport> {
        self.imports.take()
    }

    pub fn fill_import(&self, import: &PendingImport, css: &str, base: &Url) {
        let sheet = self.parse_sheet(css, base, Origin::Author, &import.media);
        import.rule.write_with(&mut LOCK.write()).stylesheet = ImportSheet::new(sheet.0);
    }

    pub fn font_rules(&self) -> Vec<FontRule> {
        let guard = LOCK.read();
        let lists = self.stylist.iter_extra_data_origins().map(|(data, _)| &data.font_faces);

        lists.flat_map(|list| list.iter()).filter_map(|(rule, _)| font_rule(rule.read_with(&guard))).collect()
    }

    pub fn media_matches(&self, media: &str) -> bool {
        let quirks = self.stylist.quirks_mode();
        let list = parse_media(media, &self.base, quirks);

        list.evaluate(self.stylist.device(), quirks, &mut CustomMediaEvaluator::none())
    }

    fn selectors(&self, selector: &str) -> Option<Rc<SelectorList<SelectorImpl>>> {
        if let Some(known) = self.parsed.borrow().get(selector) {
            return Some(known.clone());
        }

        let list = Rc::new(SelectorParser::parse_author_origin_no_namespace(selector, &self.base).ok()?);
        let mut parsed = self.parsed.borrow_mut();
        if parsed.len() >= MOST_PARSED {
            parsed.clear();
        }

        parsed.insert(selector.into(), list.clone());

        Some(list)
    }

    pub fn is_selector(&self, selector: &str) -> bool {
        self.selectors(selector).is_some()
    }

    pub fn closest(&self, dom: &Dom, node: NodeId, selector: &str) -> Option<NodeId> {
        let _scope = DomScope::enter(dom);
        let list = self.selectors(selector)?;

        dom.tree_ancestors(node).find(|above| self.fits(dom, *above, &list, node))
    }

    pub fn default_display(&self, dom: &Dom, node: NodeId) -> String {
        let is_inline = matches!(dom.node(node).tag(), "a" | "b" | "code" | "em" | "i" | "img" | "input" | "label" | "span" | "strong");

        match is_inline { true => "inline", false => "block" }.to_string()
    }

    pub fn is_declaration(&self, name: &str, value: &str) -> bool {
        name.starts_with("--") || self.parse_block(&format!("{name}:{value}"), CssRuleType::Style).is_some()
    }

    pub fn supports(&self, condition: &str) -> bool {
        let wrapped = match condition.contains('(') {
            true => condition.to_string(),
            false => format!("({condition})"),
        };
        let sheet = self.parse_sheet(&format!("@supports {wrapped} {{}}"), &Url::parse("about:blank").unwrap(), Origin::Author, "");
        let guard = LOCK.read();
        let rules = sheet.0.contents.read_with(&guard).rules(&guard);

        rules.iter().any(|rule| matches!(rule, CssRule::Supports(rule) if rule.enabled))
    }

    pub fn matches(&self, dom: &Dom, node: NodeId, selector: &str) -> bool {
        let _scope = DomScope::enter(dom);

        self.selectors(selector).is_some_and(|list| self.fits(dom, node, &list, node))
    }

    fn fits(&self, dom: &Dom, node: NodeId, list: &SelectorList<SelectorImpl>, scope: NodeId) -> bool {
        let Some(element) = NodeRef(dom.node(node)).as_element() else {
            return false;
        };

        let mut caches = SelectorCaches::default();
        let (quirks, flags) = (self.stylist.quirks_mode(), NeedsSelectorFlags::No);
        let mut context = MatchingContext::new(MatchingMode::Normal, None, &mut caches, quirks, flags, MatchingForInvalidation::No);
        context.scope_element = NodeRef(dom.node(scope)).as_element().map(|element| SelectorsElement::opaque(&element));
        context.current_host = element.containing_shadow_host().map(|host| SelectorsElement::opaque(&host));

        matches_selector_list(list, element, &mut context)
    }

    pub fn query(&self, dom: &Dom, scope: NodeId, selector: &str, first: bool) -> Vec<NodeId> {
        let _scope = DomScope::enter(dom);
        let Some(list) = self.selectors(selector) else {
            return Vec::new();
        };

        let hint = match self.stylist.quirks_mode() {
            QuirksMode::NoQuirks => Hint::of(&list),
            _ => Hint::Any,
        };
        let is_match = |node: &NodeId| dom.element(*node).is_some_and(|element| hint.allows(element)) && self.fits(dom, *node, &list, scope);
        if let Hint::Id(id) = &hint {
            let inside = |node: &NodeId| *node != scope && dom.tree_ancestors(*node).any(|above| above == scope);
            let found: Vec<_> = dom.with_id(id).iter().copied().filter(|node| inside(node) && is_match(node)).collect();
            if found.len() < 2 {
                return found;
            }
        }

        let found = dom.descendants(scope).filter(is_match);

        match first {
            true => found.take(1).collect(),
            false => found.collect(),
        }
    }

    pub fn set_author_sheets(&mut self, sheets: Vec<DocumentStyleSheet>) {
        let guard = LOCK.read();
        let kept = self.author_sheets.iter().zip(&sheets).take_while(|(old, new)| old == new).count();
        for old in self.author_sheets.drain(kept..) {
            self.stylist.remove_stylesheet(old, &guard);
        }

        for sheet in &sheets[kept..] {
            self.stylist.append_stylesheet(sheet.clone(), &guard);
        }

        self.author_sheets = sheets;
    }

    pub fn set_shadow_sheets(&mut self, dom: &mut Dom, mut fresh: HashMap<NodeId, Vec<DocumentStyleSheet>>) {
        let all_stale = std::mem::take(&mut self.shadows_stale);
        let mut changed: Vec<NodeId> = fresh.keys().filter(|root| all_stale || self.shadow_sheets.get(root) != fresh.get(root)).copied().collect();
        changed.extend(self.shadow_sheets.keys().filter(|root| dom.contains(**root) && !fresh.contains_key(root)));
        for root in changed {
            let rules = self.shadow_rules(fresh.get(&root).map_or(&[], Vec::as_slice));
            if let Some(host) = dom.set_shadow_rules(root, rules) {
                self.note_subtree(dom, host);
            }
        }

        self.shadow_sheets = std::mem::take(&mut fresh);
    }

    fn shadow_rules(&mut self, sheets: &[DocumentStyleSheet]) -> Option<Arc<CascadeData>> {
        if sheets.is_empty() {
            return None;
        }

        let guard = LOCK.read();
        let mut styles = AuthorStyles::new();
        for sheet in sheets {
            styles.stylesheets.append_stylesheet(sheet.clone(), &guard);
        }

        styles.flush(&mut self.stylist, &guard);

        Some(styles.data.clone())
    }

    pub fn set_viewport(&mut self, dom: &Dom, viewport: Viewport) {
        let mut data = self.stylist.device().media_data().clone();
        let fresh = media_data(viewport, self.stylist.quirks_mode());
        if data == fresh {
            return;
        }

        std::mem::swap(&mut data, &mut *self.stylist.device_mut().media_data_mut());
        self.stylist.device_mut().set_media_data(fresh);

        let guard = LOCK.read();
        let guards = StylesheetGuards::same(&guard);
        let origins = self.stylist.media_features_change_changed_style(&guards, self.stylist.device());
        self.stylist.force_stylesheet_origins_dirty(origins);
        self.shadows_stale = !self.shadow_sheets.is_empty();
        self.restyle_everything(dom);
    }

    pub fn restyle_everything(&self, dom: &Dom) {
        if let Some(root) = dom.document_element() {
            self.note_subtree(dom, root);
        }
    }

    pub fn note_subtree(&self, dom: &Dom, node: NodeId) {
        self.add_hint(dom, node, RestyleHint::restyle_subtree());
    }

    pub fn note_inline_style(&self, dom: &Dom, node: NodeId) {
        self.add_hint(dom, node, RestyleHint::RESTYLE_SELF);
    }

    fn add_hint(&self, dom: &Dom, node: NodeId, hint: RestyleHint) {
        let _scope = DomScope::enter(dom);
        let Some(element) = NodeRef(dom.node(node)).as_element() else {
            return;
        };

        if let Some(mut data) = element.mutate_data() {
            data.hint.insert(hint);
        }

        mark_ancestors(dom, node);
    }

    pub fn note_children(&self, dom: &Dom, parent: NodeId) {
        let target = dom.flat_ancestors(parent).find(|node| dom.element(*node).is_some());
        if let Some(target) = target.or_else(|| dom.document_element()) {
            self.note_subtree(dom, target);
        }
    }

    pub fn note_child(&self, dom: &Dom, parent: NodeId, added: Option<NodeId>, after: Option<NodeId>) {
        let whole = ElementSelectorFlags::HAS_SLOW_SELECTOR
            | ElementSelectorFlags::HAS_EMPTY_SELECTOR
            | ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR
            | ElementSelectorFlags::ANCHORS_RELATIVE_SELECTOR_NON_SUBJECT;
        let holder = dom.element(parent).filter(|element| element.shadow.is_none() && element.tag() != "slot");
        let Some(flags) = holder.map(|holder| holder.selector_flags.get()).filter(|flags| !flags.intersects(whole)) else {
            self.note_children(dom, parent);
            return;
        };

        if let Some(added) = added {
            mark_ancestors(dom, added);
            self.note_subtree(dom, added);
        }

        let is_element = |node: &NodeId| dom.element(*node).is_some();
        if flags.contains(ElementSelectorFlags::HAS_SLOW_SELECTOR_LATER_SIBLINGS) {
            let later = std::iter::successors(after, |node| dom.node(*node).next);
            later.filter(is_element).for_each(|node| self.note_subtree(dom, node));
        }

        if flags.contains(ElementSelectorFlags::HAS_EDGE_CHILD_SELECTOR) {
            let children: Vec<_> = dom.children(parent).filter(is_element).collect();
            let edges = children.iter().take(2).chain(children.iter().rev().take(2));
            edges.for_each(|node| self.note_subtree(dom, *node));
        }
    }

    pub fn snapshot(&mut self, dom: &Dom, node: NodeId, changed_attr: Option<&str>) {
        let was_styled = |element: &&Element| unsafe { &*element.style_data.get() }.is_some();
        let Some(element) = dom.element(node).filter(was_styled) else {
            return;
        };

        let key = OpaqueNode(node.raw() as usize);
        let snapshot = self.snapshots.entry(key).or_insert_with(|| ServoElementSnapshot {
            state: Some(element.state),
            attrs: None,
            changed_attrs: Vec::new(),
            flags: SnapshotFlags::empty(),
        });

        if let Some(name) = changed_attr {
            if snapshot.attrs.is_none() {
                snapshot.attrs = Some(snapshot_attrs(element));
            }

            let flag = match name {
                "id" => SnapshotFlags::ID_CHANGED,
                "class" => SnapshotFlags::CLASS_CHANGED,
                _ => SnapshotFlags::OTHER_ATTRIBUTES_CHANGED,
            };
            snapshot.flags.insert(flag);
            snapshot.changed_attrs.push(LocalName::from(name));
        }

        element.has_snapshot.set(true);
        element.handled_snapshot.set(false);
        mark_ancestors(dom, node);
    }

    pub fn prepare(&self, dom: &mut Dom, node: NodeId) {
        let Some(element) = dom.element(node) else {
            return;
        };

        let inline = element.attr("style").and_then(|css| self.parse_block(css, CssRuleType::Style));
        let hint_css = legacy_hints(dom, node, element);
        let hints = Some(hint_css).filter(|css| !css.is_empty()).and_then(|css| self.parse_block(&css, CssRuleType::Style));

        if let Some(element) = dom.element_mut(node) {
            element.inline_style = inline;
            element.hints = hints;
        }
    }

    pub fn prepare_subtree(&self, dom: &mut Dom, scope: NodeId) {
        for node in dom.whole(scope) {
            self.prepare(dom, node);
        }
    }

    fn parse_block(&self, css: &str, rule: CssRuleType) -> Option<Arc<Locked<PropertyDeclarationBlock>>> {
        let block = parse_style_attribute(css, &self.base, None, self.stylist.quirks_mode(), rule);
        if block.is_empty() {
            return None;
        }

        Some(Arc::new(LOCK.wrap(block)))
    }

    pub fn forget(&mut self, dom: &Dom) {
        for element in dom.whole(ROOT).into_iter().filter_map(|node| dom.element(node)) {
            unsafe { *element.style_data.get() = None };
        }

        self.snapshots.clear();
        unsafe { self.stylist.rule_tree().root().maybe_gc() };
    }

    pub fn restyle(&mut self, dom: &Dom) -> (Damage, bool) {
        let Some(root) = dom.document_element() else {
            return (Damage::None, false);
        };

        let _scope = DomScope::enter(dom);
        let _global = &GLOBAL_STYLE_DATA;
        let guard = LOCK.read();
        let guards = StylesheetGuards::same(&guard);
        let root_ref = NodeRef(dom.node(root));

        if self.stylist.stylesheets_have_changed() {
            let changes = self.stylist.flush(&guards);
            changes.process_style(root_ref, Some(&self.snapshots));
        }

        let context = SharedStyleContext {
            stylist: &self.stylist,
            visited_styles_enabled: false,
            options: GLOBAL_STYLE_DATA.options.clone(),
            guards,
            current_time_for_animations: self.clock(),
            traversal_flags: TraversalFlags::empty(),
            snapshot_map: &self.snapshots,
            animations: self.animations.clone(),
            registered_speculative_painters: &NoPainters,
        };

        let token = Traversal::pre_traverse(root_ref, &context);
        if token.should_traverse() {
            style::driver::traverse_dom(&Traversal { context }, token, None);
        }

        let damage = collect_damage(dom);
        self.snapshots.clear();
        unsafe { self.stylist.rule_tree().root().maybe_gc() };

        damage
    }

    fn clock(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn is_moving(&self) -> bool {
        self.animations.sets.read().values().any(|set| set.needs_animation_ticks())
    }

    pub fn moving_nodes(&self) -> Vec<NodeId> {
        let sets = self.animations.sets.read();

        sets.iter().filter(|(_, set)| set.needs_animation_ticks()).filter_map(|(key, _)| node_of(key)).collect()
    }

    pub fn advance(&mut self, dom: &Dom) -> Vec<MotionEvent> {
        let now = self.clock();
        let mut events = Vec::new();
        let mut touched = Vec::new();
        let is_styled = |node: NodeId| {
            let element = dom.contains(node).then(|| dom.element(node)).flatten();

            element.and_then(computed).is_some_and(|style| !style.get_box().display.is_none())
        };
        self.animations.sets.write().retain(|key, set| {
            let Some(node) = node_of(key).filter(|node| is_styled(*node)) else {
                return false;
            };

            if set.needs_animation_ticks() {
                touched.push((node, key.pseudo_element.is_some()));
            }

            let pseudo = match &key.pseudo_element {
                Some(PseudoElement::Before) => "::before",
                Some(PseudoElement::After) => "::after",
                _ => "",
            };
            let mut report = |kind, name: String, elapsed| events.push(MotionEvent { node, pseudo, kind, name, elapsed });
            for animation in &mut set.animations {
                step_animation(animation, now, &mut report);
            }

            for transition in &mut set.transitions {
                step_transition(transition, now, &mut report);
            }

            set.clear_canceled_animations();
            set.transitions.retain(|transition| transition.state != AnimationState::Finished);

            !set.is_empty()
        });

        for (node, is_pseudo) in touched {
            let hint = match is_pseudo {
                true => RestyleHint::RESTYLE_SELF,
                false => RestyleHint::RESTYLE_CSS_ANIMATIONS | RestyleHint::RESTYLE_CSS_TRANSITIONS,
            };
            self.add_hint(dom, node, hint);
        }

        events
    }

    pub fn part_style(&self, dom: &Dom, node: NodeId, part: PseudoElement, parent: &Arc<ComputedValues>) -> Option<Arc<ComputedValues>> {
        let _scope = DomScope::enter(dom);
        let guard = LOCK.read();
        let guards = StylesheetGuards::same(&guard);

        self.stylist.lazily_compute_pseudo_element_style(
            &guards,
            NodeRef(dom.node(node)),
            &part,
            style::stylist::RuleInclusion::All,
            parent,
            false,
            None,
        )
    }

    pub fn anonymous(&self, parent: &ComputedValues, display: PseudoElement) -> Arc<ComputedValues> {
        let guard = LOCK.read();
        let guards = StylesheetGuards::same(&guard);

        self.stylist.style_for_anonymous::<NodeRef>(&guards, &display, parent)
    }
}

fn describe_rule(rule: &CssRule, guard: &SharedRwLockReadGuard) -> serde_json::Value {
    use style::shared_lock::ToCssWithGuard;
    use style_traits::ToCss;

    let text = rule.to_css_string(guard).to_string();
    let inner = |rules: &Arc<Locked<CssRules>>| {
        serde_json::Value::from(rules.read_with(guard).0.iter().map(|rule| describe_rule(rule, guard)).collect::<Vec<_>>())
    };
    let kind = rule.rule_type() as u32;
    let mut entry = serde_json::json!({ "type": match kind > 15 { true => 0, false => kind }, "kind": kind, "cssText": text });
    match rule {
        CssRule::Style(rule) => {
            let rule = rule.read_with(guard);
            entry["selectorText"] = cssparser::ToCss::to_css_string(&rule.selectors).into();
            entry["style"] = declarations_text(rule.block.read_with(guard)).into();
            if let Some(rules) = &rule.rules {
                entry["rules"] = inner(rules);
            }
        }
        CssRule::Media(rule) => {
            entry["conditionText"] = rule.media_queries.read_with(guard).to_css_string().into();
            entry["rules"] = inner(&rule.rules);
        }
        CssRule::Supports(rule) => {
            entry["conditionText"] = rule.condition.to_css_string().into();
            entry["rules"] = inner(&rule.rules);
        }
        CssRule::LayerBlock(rule) => entry["rules"] = inner(&rule.rules),
        CssRule::Container(rule) => entry["rules"] = inner(&rule.rules),
        CssRule::Import(rule) => {
            let href = rule.read_with(guard).url.url().map(|url| url.as_str().to_string());
            entry["href"] = href.into();
        }
        CssRule::Keyframes(rule) => {
            let rule = rule.read_with(guard);
            entry["name"] = rule.name.as_atom().to_string().into();
            entry["rules"] = rule.keyframes.iter().map(|frame| describe_frame(frame, guard)).collect::<Vec<_>>().into();
        }
        CssRule::FontFace(_) => {
            let body = entry["cssText"].as_str().and_then(|text| text.split_once('{')).map(|(_, body)| body.trim_end_matches('}').trim().to_string());
            entry["style"] = body.into();
        }
        _ => {}
    }

    entry
}

fn describe_frame(frame: &Arc<Locked<Keyframe>>, guard: &SharedRwLockReadGuard) -> serde_json::Value {
    use style_traits::ToCss;

    let frame = frame.read_with(guard);
    let style = declarations_text(frame.block.read_with(guard));
    let key = frame.selector.to_css_string();

    serde_json::json!({ "type": 8, "kind": 8, "keyText": key, "style": style, "cssText": format!("{key} {{ {style} }}") })
}

fn declarations_text(block: &PropertyDeclarationBlock) -> String {
    let mut out = String::new();
    let _ = block.to_css(&mut out);

    out
}

fn font_rule(rule: &FontFaceRule) -> Option<FontRule> {
    let parts = &rule.descriptors;
    let sources = parts.src.as_ref()?.0.iter().filter_map(|source| match source {
        Source::Local(name) => Some(FontSource::Local(name.name.to_string())),
        Source::Url(source) => {
            let is_known = match &source.format_hint {
                None => true,
                Some(FontFaceSourceFormat::Keyword(kind)) => {
                    use FontFaceSourceFormatKeyword::{Opentype, Truetype, Woff, Woff2};

                    matches!(kind, Opentype | Truetype | Woff | Woff2)
                }
                Some(FontFaceSourceFormat::String(kind)) => kind.starts_with("woff") || kind.starts_with("truetype") || kind.starts_with("opentype"),
            };
            let url = source.url.url().filter(|_| is_known)?;

            Some(FontSource::Url(url.as_ref().clone()))
        }
    });
    let weights = parts.font_weight.as_ref().and_then(|range| range.compute());
    let slant = parts.font_style.as_ref().and_then(|range| range.compute());

    Some(FontRule {
        family: parts.font_family.as_ref()?.name.to_string(),
        weights: weights.map_or((400.0, 400.0), |range| (range.0.value(), range.1.value())),
        italic: slant.is_some_and(|range| range.1 != FontStyle::NORMAL),
        ranges: parts.unicode_range.iter().flatten().map(|range| (range.start, range.end)).collect(),
        sources: sources.collect(),
    })
}

fn node_of(key: &AnimationSetKey) -> Option<NodeId> {
    NodeId::from_raw(key.node.0 as u32)
}

fn step_animation(animation: &mut Animation, now: f64, report: &mut impl FnMut(&'static str, String, f64)) {
    let name = animation.name.to_string();
    if animation.state == AnimationState::Pending && animation.started_at <= now {
        animation.state = AnimationState::Running;
        report("animationstart", name.clone(), 0.0);
    }

    animation.is_new = false;
    if animation.iterate_if_necessary(now) {
        report("animationiteration", name.clone(), animation.duration);
    }

    if animation.state == AnimationState::Running && animation.has_ended(now) {
        animation.state = AnimationState::Finished;
        report("animationend", name, animation.duration);
    }
}

fn step_transition(transition: &mut Transition, now: f64, report: &mut impl FnMut(&'static str, String, f64)) {
    transition.is_new = false;
    let name = transition.property_animation.property_id().name().to_string();
    if transition.state == AnimationState::Pending && transition.start_time <= now {
        transition.state = AnimationState::Running;
        report("transitionstart", name.clone(), 0.0);
    }

    if transition.state == AnimationState::Running && transition.has_ended(now) {
        transition.state = AnimationState::Finished;
        report("transitionend", name, transition.property_animation.duration);
    }
}

fn snapshot_attrs(element: &Element) -> Vec<(AttrIdentifier, StyleAttrValue)> {
    let to_value = |name: &str, value: &str| match name {
        "class" => StyleAttrValue::from(element.classes.to_vec()),
        "id" => StyleAttrValue::Atom(Atom::from(value)),
        _ => StyleAttrValue::String(value.to_string()),
    };

    element
        .attrs
        .iter()
        .map(|attr| {
            let name = LocalName::cast(&attr.name).clone();
            let identifier = AttrIdentifier {
                local_name: name.clone(),
                name,
                namespace: Namespace::default(),
                prefix: None,
            };

            (identifier, to_value(&attr.name, &attr.value))
        })
        .collect()
}

fn mark_ancestors(dom: &Dom, node: NodeId) {
    for ancestor in dom.flat_ancestors(node).skip(1) {
        if let Some(element) = dom.element(ancestor) {
            element.dirty_descendants.set(true);
        }
    }
}

fn collect_damage(dom: &Dom) -> (Damage, bool) {
    let mut worst = Damage::None;
    let mut has_new_vectors = false;
    for id in dom.whole(ROOT) {
        let Some(element) = dom.element(id) else {
            continue;
        };

        element.has_snapshot.set(false);
        element.handled_snapshot.set(false);
        element.dirty_descendants.set(false);
        let Some(wrapper) = (unsafe { &*element.style_data.get() }) else {
            continue;
        };

        let mut data = wrapper.borrow_mut();
        let damage = classify(data.damage);
        has_new_vectors |= damage != Damage::None && element.name.ns == ns!(svg);
        worst = worst.max(damage);
        data.clear_restyle_state();
    }

    (worst, has_new_vectors)
}

fn classify(damage: RestyleDamage) -> Damage {
    if damage.is_empty() {
        return Damage::None;
    }

    match damage.intersects(RestyleDamage::RELAYOUT) {
        true => Damage::Relayout,
        false => Damage::Repaint,
    }
}

fn parse_media(media: &str, url_data: &UrlExtraData, quirks: QuirksMode) -> MediaList {
    use style::parser::ParserContext;
    use style_traits::ParsingMode;

    if media.trim().is_empty() {
        return MediaList::empty();
    }

    let mut parser = cssparser::Parser::new(media);
    let mut context = ParserContext::new(
        Origin::Author,
        url_data,
        Some(CssRuleType::Media),
        ParsingMode::DEFAULT,
        quirks,
        Default::default(),
        None,
        None,
        Default::default(),
    );

    MediaList::parse(&mut context, &mut parser)
}

struct DomScope(*const Dom);

impl DomScope {
    fn enter(dom: &Dom) -> DomScope {
        DomScope(CURRENT_DOM.replace(dom))
    }
}

impl Drop for DomScope {
    fn drop(&mut self) {
        CURRENT_DOM.set(self.0);
    }
}

pub fn computed(element: &Element) -> Option<Arc<ComputedValues>> {
    let data = unsafe { &*element.style_data.get() }.as_ref()?;

    data.borrow().styles.get_primary().cloned()
}

pub fn pseudo_style(element: &Element, pseudo: PseudoElement) -> Option<Arc<ComputedValues>> {
    let data = unsafe { &*element.style_data.get() }.as_ref()?;

    data.borrow().styles.pseudos.get(&pseudo).cloned()
}

pub fn knows_property(name: &str) -> bool {
    PropertyId::parse_enabled_for_all_content(name).is_ok()
}

pub fn computed_text(style: &ComputedValues, name: &str) -> String {
    let Ok(property) = PropertyId::parse_enabled_for_all_content(name) else {
        return String::new();
    };

    let shorthand = match property.as_shorthand() {
        Ok(shorthand) => shorthand,
        Err(PropertyDeclarationId::Longhand(id)) => {
            return style.computed_value_to_string(PropertyDeclarationId::Longhand(id));
        }
        Err(custom) => return style.computed_value_to_string(custom).trim().to_string(),
    };
    let mut sides: Vec<String> = shorthand
        .longhands()
        .map(|id| style.computed_value_to_string(PropertyDeclarationId::Longhand(id)))
        .collect();
    let is_box = matches!(name, "margin" | "padding" | "inset" | "border-width" | "border-color" | "border-style" | "border-radius");
    for (last, twin) in [(3, 1), (2, 0), (1, 0)] {
        if is_box && sides.len() == last + 1 && sides[last] == sides[twin] {
            sides.pop();
        }
    }

    sides.dedup_by(|a, b| !is_box && a == b);

    sides.join(" ")
}

pub fn color_bytes(color: &AbsoluteColor) -> [u8; 4] {
    let srgb = color.to_color_space(style::color::ColorSpace::Srgb);
    let [red, green, blue, alpha] = *srgb.raw_components();
    let byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;

    [byte(red), byte(green), byte(blue), byte(alpha)]
}

fn legacy_length(value: &str) -> Option<String> {
    let value = value.trim();
    let digits = value.find(|ch: char| !ch.is_ascii_digit() && ch != '.').unwrap_or(value.len());
    let number: f32 = value[..digits].parse().ok()?;
    let unit = match value[digits..].trim_start().starts_with('%') {
        true => "%",
        false => "px",
    };

    Some(format!("{number}{unit}"))
}

fn legacy_color(value: &str) -> String {
    let value = value.trim();
    let is_hex = matches!(value.len(), 3 | 6) && value.chars().all(|ch| ch.is_ascii_hexdigit());
    match is_hex {
        true => format!("#{value}"),
        false => value.to_string(),
    }
}

fn svg_size(element: &Element) -> String {
    if element.tag() != "svg" {
        return String::new();
    }

    let sizes = ["width", "height"].map(|name| {
        let value = element.attr(name).unwrap_or("").trim();
        let unit = match value.parse::<f32>().is_ok() { true => "px", false => "" };

        match value.is_empty() { true => String::new(), false => format!("{name}:{value}{unit};") }
    });

    sizes.concat()
}

fn legacy_hints(dom: &Dom, node: NodeId, element: &Element) -> String {
    let mut css = String::new();
    let mut add = |property: &str, value: Option<String>| {
        if let Some(value) = value {
            css.push_str(property);
            css.push(':');
            css.push_str(&value);
            css.push(';');
        }
    };
    let length = |name: &str| element.attr(name).and_then(legacy_length);
    let color = |name: &str| element.attr(name).map(legacy_color);
    let tag = element.tag();
    if element.name.ns == ns!(svg) {
        return crate::vectors::presentation_css(element) + &svg_size(element);
    }

    match tag {
        "table" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th" | "body" => {
            add("background-color", color("bgcolor"));
            add("background-image", element.attr("background").map(|url| format!("url(\"{url}\")")));
        }
        "font" => {
            add("color", color("color"));
            add("font-family", element.attr("face").map(str::to_string));
            add("font-size", element.attr("size").and_then(legacy_font_size));
        }
        _ => {}
    }

    match tag {
        "table" | "td" | "th" | "col" | "colgroup" | "img" | "iframe" | "video" | "hr" | "canvas" | "embed" | "object" => {
            add("width", length("width"));
        }
        _ => {}
    }

    match tag {
        "table" | "td" | "th" | "tr" | "img" | "iframe" | "video" | "canvas" | "embed" | "object" => {
            add("height", length("height"));
        }
        _ => {}
    }

    match tag {
        "table" => table_hints(element, &mut add),
        "td" | "th" => cell_hints(dom, node, element, &mut add),
        "tr" | "tbody" | "thead" | "tfoot" => {
            add("vertical-align", element.attr("valign").map(str::to_string));
            add("text-align", element.attr("align").map(legacy_align));
        }
        "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "caption" => {
            add("text-align", element.attr("align").map(legacy_align));
        }
        "img" | "video" => image_hints(element, &mut add),
        "body" => {
            add("color", color("text"));
            add("margin-left", length("marginwidth"));
            add("margin-top", length("marginheight"));
        }
        "br" => add("clear", element.attr("clear").map(|side| side.to_ascii_lowercase().replace("all", "both"))),
        "ol" | "ul" | "li" => add("list-style-type", element.attr("type").and_then(legacy_list_type)),
        "textarea" => {
            let rows = element.attr("rows").and_then(|rows| rows.parse::<f32>().ok()).unwrap_or(2.0);
            let cols = element.attr("cols").and_then(|cols| cols.parse::<f32>().ok()).unwrap_or(20.0);
            add("width", Some(format!("calc({cols}ch + 15px)")));
            add("height", Some(format!("{}em", rows * 1.125)));
        }
        "input" if element.is_text_field() => {
            let size = element.attr("size").and_then(|size| size.parse::<f32>().ok()).unwrap_or(20.0);
            add("width", Some(format!("calc({}em + 6px)", size * 0.59 + 1.3)));
        }
        _ => {}
    }

    if element.has_attr("nowrap") {
        add("white-space", Some("nowrap".to_string()));
    }

    if let Some(dir) = element.attr("dir").filter(|dir| matches!(*dir, "ltr" | "rtl")) {
        add("direction", Some(dir.to_string()));
    }

    css
}

fn table_hints(element: &Element, add: &mut impl FnMut(&str, Option<String>)) {
    add("border-spacing", element.attr("cellspacing").and_then(legacy_length));
    match element.attr("align") {
        Some("center") => {
            add("margin-left", Some("auto".to_string()));
            add("margin-right", Some("auto".to_string()));
        }
        Some(side @ ("left" | "right")) => add("float", Some(side.to_string())),
        _ => {}
    }

    let border = element.attr("border").map(|border| border.parse::<f32>().unwrap_or(1.0));
    if let Some(border) = border.filter(|border| *border > 0.0) {
        add("border", Some(format!("{border}px outset gray")));
    }
}

fn cell_hints(dom: &Dom, node: NodeId, element: &Element, add: &mut impl FnMut(&str, Option<String>)) {
    let table = dom.closest(node, |ancestor| ancestor.tag() == "table").and_then(|table| dom.element(table));
    let table_attr = |name: &str| table.and_then(|table| table.attr(name));

    add("padding", table_attr("cellpadding").and_then(legacy_length));
    let has_border = table_attr("border").is_some_and(|border| border != "0");
    add("border", has_border.then_some("1px inset gray".to_string()));
    add("vertical-align", element.attr("valign").map(str::to_string));
    add("text-align", element.attr("align").map(legacy_align));
}

fn image_hints(element: &Element, add: &mut impl FnMut(&str, Option<String>)) {
    match element.attr("align") {
        Some(side @ ("left" | "right")) => add("float", Some(side.to_string())),
        Some(position) => add("vertical-align", Some(position.replace("absmiddle", "middle"))),
        None => {}
    }

    let dimension = |name: &str| element.attr(name).and_then(|value| value.trim().parse::<f32>().ok());
    if let (Some(width), Some(height)) = (dimension("width"), dimension("height")) {
        add("aspect-ratio", Some(format!("auto {width} / {height}")));
    }

    for side in ["left", "right"] {
        add(&format!("margin-{side}"), element.attr("hspace").and_then(legacy_length));
    }

    for side in ["top", "bottom"] {
        add(&format!("margin-{side}"), element.attr("vspace").and_then(legacy_length));
    }

    add("border-width", element.attr("border").and_then(legacy_length));
    add("border-style", element.attr("border").map(|_| "solid".to_string()));
}

fn legacy_align(value: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "center" | "middle" => "-moz-center".to_string(),
        "left" => "-moz-left".to_string(),
        "right" => "-moz-right".to_string(),
        other => other.to_string(),
    }
}

fn legacy_font_size(value: &str) -> Option<String> {
    let value = value.trim();
    let number: i32 = value.trim_start_matches(['+', '-']).parse().ok()?;
    let size = match value.as_bytes().first() {
        Some(b'+') => 3 + number,
        Some(b'-') => 3 - number,
        _ => number,
    };
    let names = ["x-small", "small", "medium", "large", "x-large", "xx-large", "xxx-large"];

    Some(names[(size.clamp(1, 7) - 1) as usize].to_string())
}

fn legacy_list_type(value: &str) -> Option<String> {
    let name = match value {
        "1" => "decimal",
        "a" => "lower-alpha",
        "A" => "upper-alpha",
        "i" => "lower-roman",
        "I" => "upper-roman",
        "disc" | "circle" | "square" | "none" => value,
        _ => return None,
    };

    Some(name.to_string())
}

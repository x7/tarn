use rquickjs::Object;
use stylo_dom::ElementState;

use crate::dom::{NodeId, ROOT};
use crate::messages::{FrameOrder, FromPage, Input};
use crate::natives::define;
use crate::page::Page;
use crate::script::on_page;

#[derive(Default)]
pub struct Fullscreen {
    shown: Option<NodeId>,
    wanted: Option<NodeId>,
}

impl Page {
    pub fn ask_fullscreen(&mut self, node: NodeId) -> bool {
        let is_allowed = self.framing.as_ref().is_none_or(|framing| framing.may_fill);
        if !is_allowed || !self.dom.is_ancestor(ROOT, node) {
            return false;
        }

        self.fullscreen.wanted = Some(node);
        self.outbox.tell(FromPage::Fullscreen { page: self.id, on: true });

        true
    }

    pub fn leave_fullscreen(&mut self) {
        if self.fullscreen.shown.is_some() || self.fullscreen.wanted.is_some() {
            self.outbox.tell(FromPage::Fullscreen { page: self.id, on: false });
        }
    }

    pub fn toggle_fullscreen(&mut self, node: NodeId) {
        match self.fullscreen.shown == Some(node) {
            true => self.leave_fullscreen(),
            false => drop(self.ask_fullscreen(node)),
        }
    }

    pub fn fullscreen_changed(&mut self, on: bool) {
        let old = self.fullscreen.shown.take();
        let new = self.fullscreen.wanted.take().filter(|node| on && self.dom.is_ancestor(ROOT, *node));
        let old = old.filter(|node| self.dom.contains(*node));
        let changes: Vec<(NodeId, bool)> = old.map(|node| (node, false)).into_iter().chain(new.map(|node| (node, true))).collect();
        for (node, is_on) in changes.iter().copied() {
            self.set_state(node, ElementState::FULLSCREEN, is_on);
            self.damage = crate::style::Damage::Relayout;
        }

        self.fullscreen.shown = new;
        self.films.is_due = true;
        self.update();
        self.report_films();
        for (node, is_on) in changes {
            if self.dom.node(node).tag() == "iframe" {
                self.frame_order(node, FrameOrder::Input(Input::Fullscreen(is_on)));
            }
        }

        if old != new || !on {
            self.tell_fullscreen(old.or(new));
        }

        if on && new.is_none() {
            self.outbox.tell(FromPage::Fullscreen { page: self.id, on: false });
        }
    }

    pub(crate) fn may_frame_fill(&self, node: NodeId) -> bool {
        let is_open = self.framing.as_ref().is_none_or(|framing| framing.may_fill);

        is_open && self.dom.element(node).is_some_and(|element| {
            let policy = element.attr("allow").unwrap_or("").to_ascii_lowercase();
            let is_named = policy.split(';').any(|rule| rule.trim_start().starts_with("fullscreen"));

            is_named || element.has_attr("allowfullscreen") || element.has_attr("webkitallowfullscreen")
        })
    }

    pub fn frame_fullscreen(&mut self, node: NodeId, on: bool) {
        if !on {
            self.leave_fullscreen();
            return;
        }

        if !self.may_frame_fill(node) || !self.ask_fullscreen(node) {
            self.frame_order(node, FrameOrder::Input(Input::Fullscreen(false)));
        }
    }

    pub fn keep_fullscreen_right(&mut self) {
        if self.fullscreen.shown.is_some_and(|node| !self.dom.is_ancestor(ROOT, node)) {
            self.leave_fullscreen();
        }
    }
}

pub fn define_fullscreen(native: &Object) {
    define(native, "askFullscreen", |id: u32| on_page(|page| NodeId::from_raw(id).is_some_and(|node| page.ask_fullscreen(node))));
    define(native, "leaveFullscreen", || on_page(|page| page.leave_fullscreen()));
    define(native, "mayFill", || on_page(|page| page.framing.as_ref().is_none_or(|framing| framing.may_fill)));
    define(native, "fullscreen", || on_page(|page| page.fullscreen.shown.map_or(0, NodeId::raw)));
}

use super::Browser;
use super::popup::Kind;
use crate::canvas::Rect;

pub const STRIP: f32 = 40.0;
pub const BAR: f32 = 42.0;
pub const TOP: f32 = STRIP + BAR;
const BUTTON: f32 = 32.0;
const PLUS: f32 = 34.0;
const TAB_MAX: f32 = 210.0;
const TAB_MIN: f32 = 44.0;
const SCROLLBAR: f32 = 12.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Target {
    None,
    Tab(usize),
    CloseTab(usize),
    NewTab,
    Back,
    Forward,
    Reload,
    Address,
    Memory,
    Menu,
    Minimize,
    Maximize,
    CloseWindow,
    Strip,
    Edge(i8, i8),
    FindField,
    FindBack,
    FindNext,
    FindClose,
    Scrollbar,
    Popup(usize, usize),
    Outside,
    Page,
}

impl Browser {
    pub fn content(&self) -> Rect {
        let top = match self.filled.is_some() {
            true => 0.0,
            false => TOP,
        };

        Rect::new(0.0, top, self.size.0, (self.size.1 - top).max(1.0))
    }

    pub fn window_buttons(&self) -> Vec<(Target, Rect)> {
        let names = self.buttons.split(':').nth(1).unwrap_or("close");
        let targets = names.split(',').filter_map(|name| match name {
            "minimize" => Some(Target::Minimize),
            "maximize" => Some(Target::Maximize),
            "close" => Some(Target::CloseWindow),
            _ => None,
        });
        let targets: Vec<Target> = targets.collect();
        let start = self.size.0 - 6.0 - BUTTON * targets.len() as f32;
        let place = |index: usize| Rect::new(start + index as f32 * BUTTON, 5.0, BUTTON - 2.0, 30.0);

        targets.into_iter().enumerate().map(|(index, target)| (target, place(index))).collect()
    }

    fn tab_width(&self) -> f32 {
        let buttons = self.window_buttons().len() as f32 * BUTTON;
        let room = self.size.0 - buttons - PLUS - 8.0 - 48.0;

        (room / self.tabs.len() as f32).clamp(TAB_MIN, TAB_MAX)
    }

    pub fn tab_rect(&self, index: usize) -> Rect {
        let width = self.tab_width();

        Rect::new(8.0 + index as f32 * width, 5.0, width - 3.0, STRIP - 10.0)
    }

    pub fn close_rect(&self, index: usize) -> Option<Rect> {
        let tab = self.tab_rect(index);
        let shows = tab.w > 90.0 || index == self.current;

        shows.then_some(Rect::new(tab.right() - 26.0, tab.y + 5.0, 20.0, 20.0))
    }

    pub fn plus_rect(&self) -> Rect {
        let last = self.tab_rect(self.tabs.len().saturating_sub(1));

        Rect::new(last.right() + 4.0, 5.0, 30.0, 30.0)
    }

    pub fn bar_buttons(&self) -> [(Target, Rect); 5] {
        let left = |index: f32| Rect::new(8.0 + index * 34.0, STRIP + 6.0, 30.0, 30.0);

        [
            (Target::Back, left(0.0)),
            (Target::Forward, left(1.0)),
            (Target::Reload, left(2.0)),
            (Target::Memory, Rect::new(self.size.0 - 116.0, STRIP + 6.0, 72.0, 30.0)),
            (Target::Menu, Rect::new(self.size.0 - 38.0, STRIP + 6.0, 30.0, 30.0)),
        ]
    }

    pub fn address_rect(&self) -> Rect {
        Rect::new(116.0, STRIP + 6.0, (self.size.0 - 116.0 - 124.0).max(80.0), 30.0)
    }

    pub fn finder_rect(&self) -> Rect {
        let width = 340.0f32.min(self.size.0 - 24.0);

        Rect::new(self.size.0 - width - 18.0, TOP + 8.0, width, 40.0)
    }

    pub fn finder_parts(&self) -> [(Target, Rect); 4] {
        let bar = self.finder_rect();
        let button = |from_right: f32| Rect::new(bar.right() - from_right, bar.y + 6.0, 28.0, 28.0);

        [
            (Target::FindField, Rect::new(bar.x + 6.0, bar.y + 5.0, bar.w - 104.0, 30.0)),
            (Target::FindBack, button(94.0)),
            (Target::FindNext, button(64.0)),
            (Target::FindClose, button(34.0)),
        ]
    }

    pub fn scrollbar(&self) -> Option<(Rect, Rect)> {
        let page = self.tabs[self.current].page.as_ref()?;
        let content = self.content();
        let (total, seen) = (page.status.size.1, page.status.view.1);
        if total <= seen + 1.0 {
            return None;
        }

        let length = (content.h * seen / total).max(32.0);
        let travel = content.h - length - 4.0;
        let top = content.y + 2.0 + travel * (page.status.scroll.1 / (total - seen)).clamp(0.0, 1.0);
        let track = Rect::new(content.right() - SCROLLBAR, content.y, SCROLLBAR, content.h);

        Some((track, Rect::new(track.x + 3.0, top, SCROLLBAR - 5.0, length)))
    }

    fn edge_at(&self, x: f32, y: f32) -> Option<Target> {
        if self.window.is_maximized() || self.window.fullscreen().is_some() {
            return None;
        }

        let side = |at: f32, size: f32| match at {
            at if at < 4.0 => -1,
            at if at > size - 4.0 => 1,
            _ => 0,
        };
        let (across, down) = (side(x, self.size.0), side(y, self.size.1));

        (across != 0 || down != 0).then_some(Target::Edge(across, down))
    }

    pub fn target_at(&self, x: f32, y: f32) -> Target {
        if let Some(popup) = self.popup.as_ref().filter(|popup| popup.kind != Kind::Note) {
            return match popup.at(x, y) {
                Some((row, choice)) => Target::Popup(row, choice),
                None if popup.area.contains(x, y) => Target::None,
                None => Target::Outside,
            };
        }

        if let Some(edge) = self.edge_at(x, y) {
            return edge;
        }

        let over = |entry: &&(Target, Rect)| entry.1.contains(x, y);
        if self.filled.is_some() {
            return Target::Page;
        }

        if y < STRIP {
            return self.strip_target(x, y);
        }

        if y < TOP {
            let button = self.bar_buttons().iter().find(over).map(|entry| entry.0);
            let address = self.address_rect().contains(x, y).then_some(Target::Address);

            return button.or(address).unwrap_or(Target::None);
        }

        if self.finder.is_some() && self.finder_rect().contains(x, y) {
            return self.finder_parts().iter().find(over).map_or(Target::None, |entry| entry.0);
        }

        match self.scrollbar() {
            Some((track, _)) if track.contains(x, y) => Target::Scrollbar,
            _ => Target::Page,
        }
    }

    fn strip_target(&self, x: f32, y: f32) -> Target {
        if let Some((target, _)) = self.window_buttons().iter().find(|entry| entry.1.contains(x, y)) {
            return *target;
        }

        if self.plus_rect().contains(x, y) {
            return Target::NewTab;
        }

        let Some(index) = (0..self.tabs.len()).find(|index| self.tab_rect(*index).contains(x, y)) else {
            return Target::Strip;
        };

        match self.close_rect(index).is_some_and(|rect| rect.contains(x, y)) {
            true => Target::CloseTab(index),
            false => Target::Tab(index),
        }
    }
}

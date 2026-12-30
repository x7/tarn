use std::time::{Duration, Instant};

use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{Key, NamedKey, PhysicalKey};
use winit::window::{CursorIcon, Fullscreen, ResizeDirection};

use super::pen::shape;
use super::popup::{Command, Kind, Popup, Row};
use super::shape::{TOP, Target};
use super::tab::Move;
use super::{Browser, typed_url};
use crate::canvas::Rect;
use crate::edit::{Motion, TextEdit, erasure_for, motion_for};
use crate::messages::{Input, KeyPress, Pointer};
use crate::net::Request;

const NOTCH: f32 = 96.0;
const LINE: f32 = 48.0;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);
const ZOOMS: [f32; 11] = [0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 3.0];

fn typed_text(event: &KeyEvent) -> Option<&str> {
    event.text.as_deref().filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
}

fn key_name(event: &KeyEvent) -> String {
    match &event.logical_key {
        Key::Named(NamedKey::Space) => " ".to_string(),
        Key::Named(name) => format!("{name:?}"),
        Key::Character(text) => text.to_string(),
        _ => "Unidentified".to_string(),
    }
}

fn edit_with(edit: &mut TextEdit, event: &KeyEvent, words: bool, extend: bool) -> bool {
    let name = key_name(event);
    if let Some(motion) = motion_for(&name, words) {
        edit.step(motion, extend);
        return true;
    }

    if let Some(motion) = erasure_for(&name, words) {
        edit.erase(motion);
        return true;
    }

    let Some(text) = typed_text(event).filter(|_| !words) else {
        return false;
    };

    edit.insert(text);

    true
}

impl Browser {
    pub fn input(&mut self, event: WindowEvent) {
        if matches!(event, WindowEvent::MouseInput { .. } | WindowEvent::KeyboardInput { .. }) {
            self.last_input = Instant::now();
        }

        match event {
            WindowEvent::CloseRequested => self.quit = true,
            WindowEvent::Resized(size) => self.resized(size),
            WindowEvent::ScaleFactorChanged { .. } => self.resized(self.window.inner_size()),
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::Focused(focused) => {
                self.window_focused = focused;
                self.popup = None;
                self.redraw = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = (position.x as f32 / self.scale, position.y as f32 / self.scale);
                self.moved();
            }
            WindowEvent::CursorLeft { .. } if self.pressed.is_none() => {
                self.pointer = (-1.0, -1.0);
                self.set_hover(Target::None);
                self.tabs[self.current].send(Input::Leave);
                self.show_status();
            }
            WindowEvent::MouseWheel { delta, .. } => self.wheeled(delta),
            WindowEvent::MouseInput { state, button, .. } => self.clicked(state, button),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => self.key(&event),
            WindowEvent::KeyboardInput { event, .. } if !self.typing && !self.finding => {
                let press = self.press_of(&event);
                self.tabs[self.current].send(Input::KeyUp(press));
            }
            WindowEvent::Ime(Ime::Commit(text)) => self.insert(&text),
            _ => {}
        }
    }

    pub fn page_point(&self) -> (f32, f32) {
        let zoom = self.tabs[self.current].zoom();

        (self.pointer.0 / zoom, (self.pointer.1 - TOP) / zoom)
    }

    fn set_hover(&mut self, target: Target) {
        if self.hover == target {
            return;
        }

        self.hover = target;
        self.redraw = true;
    }

    pub fn point_again(&mut self) {
        if self.pointer.0 >= 0.0 && self.pressed.is_none() {
            self.moved();
        }
    }

    fn moved(&mut self) {
        let (x, y) = self.pointer;
        if self.scroll_grab.is_some() {
            self.drag_scrollbar();
            return;
        }

        if self.pressed == Some(Target::Page) {
            let (x, y) = self.page_point();
            self.tabs[self.current].send(Input::Hover(x, y));
            return;
        }

        if self.pressed == Some(Target::Address) {
            let offset = self.address_offset();
            self.address.place(offset, true);
            self.redraw = true;
            return;
        }

        let target = self.target_at(x, y);
        if let Some(Target::Tab(from)) = self.pressed {
            self.drag_tab(from, target);
            return;
        }

        if let Some(popup) = &mut self.popup {
            let hover = popup.at(x, y);
            let keeps = hover.is_none() && popup.kind != Kind::Memory;
            if popup.hover != hover && !keeps {
                popup.hover = hover;
                self.redraw = true;
            }
        }

        self.set_hover(target);
        let (x, y) = self.page_point();
        self.tabs[self.current].send(match target {
            Target::Page => Input::Hover(x, y),
            _ => Input::Leave,
        });
        self.show_status();
    }

    fn cursor_for(&self, target: Target, pointer: Pointer) -> CursorIcon {
        match target {
            Target::Page => match pointer {
                Pointer::Hand => CursorIcon::Pointer,
                Pointer::Text => CursorIcon::Text,
                Pointer::Arrow => CursorIcon::Default,
            },
            Target::Address | Target::FindField => CursorIcon::Text,
            Target::Back if !self.tabs[self.current].can_go(false) => CursorIcon::Default,
            Target::Forward if !self.tabs[self.current].can_go(true) => CursorIcon::Default,
            Target::None | Target::Strip | Target::Outside | Target::Scrollbar => CursorIcon::Default,
            Target::Edge(across, down) => match (across, down) {
                (0, _) => CursorIcon::NsResize,
                (_, 0) => CursorIcon::EwResize,
                (1, 1) | (-1, -1) => CursorIcon::NwseResize,
                _ => CursorIcon::NeswResize,
            },
            _ => CursorIcon::Pointer,
        }
    }

    pub fn show_status(&mut self) {
        let page = self.tabs[self.current].page.as_ref();
        let pointer = page.map_or(Pointer::Arrow, |page| page.front().status.pointer);
        self.window.set_cursor(self.cursor_for(self.hover, pointer));
        let page = page.filter(|_| self.hover == Target::Page);
        let link = page.and_then(|page| page.front().status.link.clone()).filter(|url| url.scheme() != "javascript");
        let title = || page.and_then(|page| page.front().status.hint.clone());
        let address = |text: String| text.strip_prefix("https://").map(str::to_string).unwrap_or(text);
        let status = link.map(|url| address(url.to_string())).or_else(title);
        if self.status != status {
            self.status = status;
            self.redraw = true;
        }
    }

    fn drag_tab(&mut self, from: usize, target: Target) {
        let (Target::Tab(to) | Target::CloseTab(to)) = target else {
            return;
        };

        if to != from && to < self.tabs.len() {
            self.tabs.swap(from, to);
            self.current = to;
            self.pressed = Some(Target::Tab(to));
            self.hover = Target::Tab(to);
            self.redraw = true;
        }
    }

    fn grab_scrollbar(&mut self) {
        let Some((_, thumb)) = self.scrollbar() else {
            return;
        };

        let inside = self.pointer.1 >= thumb.y && self.pointer.1 <= thumb.bottom();
        self.scroll_grab = Some(match inside {
            true => self.pointer.1 - thumb.y,
            false => thumb.h / 2.0,
        });
        self.drag_scrollbar();
    }

    fn drag_scrollbar(&mut self) {
        let (Some(grab), Some((track, thumb))) = (self.scroll_grab, self.scrollbar()) else {
            return;
        };

        let share = (self.pointer.1 - grab - track.y - 2.0) / (track.h - thumb.h - 4.0).max(1.0);
        if let Some(page) = &self.tabs[self.current].page {
            let far = page.status.size.1 - page.status.view.1;
            page.input(Input::ScrollTo(page.status.scroll.0, share.clamp(0.0, 1.0) * far));
        }

        self.redraw = true;
    }

    fn drop_note(&mut self) {
        self.popup.take_if(|popup| popup.kind == Kind::Note);
    }

    fn wheeled(&mut self, delta: MouseScrollDelta) {
        self.drop_note();
        let (dx, dy, smooth) = match delta {
            MouseScrollDelta::LineDelta(x, y) => (-x * NOTCH, -y * NOTCH, true),
            MouseScrollDelta::PixelDelta(at) => (-at.x as f32 / self.scale, -at.y as f32 / self.scale, false),
        };
        if let Some(popup) = &mut self.popup {
            popup.wheel(dy * 0.6);
            self.redraw = true;
            return;
        }

        if self.modifiers.control_key() {
            self.zoom(-dy.signum() as i32);
            return;
        }

        if self.pointer.1 < TOP {
            return;
        }

        let (dx, dy) = match self.modifiers.shift_key() {
            true => (dx + dy, 0.0),
            false => (dx, dy),
        };
        if smooth {
            let keeps = |left: f32, more: f32| match left * more < 0.0 {
                true => more,
                false => left + more,
            };
            self.wheel = (keeps(self.wheel.0, dx), keeps(self.wheel.1, dy));
            return;
        }

        let (x, y) = self.page_point();
        let zoom = self.tabs[self.current].zoom();
        self.tabs[self.current].send(Input::Wheel { x, y, dx: dx / zoom, dy: dy / zoom });
    }

    fn count_click(&mut self) -> u32 {
        let (when, at, count) = self.clicks;
        let near = (at.0 - self.pointer.0).abs() + (at.1 - self.pointer.1).abs() < 5.0;
        let count = match near && when.elapsed() < DOUBLE_CLICK && count < 3 {
            true => count + 1,
            false => 1,
        };
        self.clicks = (Instant::now(), self.pointer, count);

        count
    }

    fn clicked(&mut self, state: ElementState, button: MouseButton) {
        if state == ElementState::Pressed {
            self.drop_note();
        }

        let target = self.target_at(self.pointer.0, self.pointer.1);
        self.caret_since = Instant::now();
        self.redraw = true;
        match (state, button) {
            (ElementState::Pressed, MouseButton::Left) => self.press(target),
            (ElementState::Released, MouseButton::Left) => self.release(target),
            (ElementState::Pressed, MouseButton::Right) => self.context_menu(target),
            (ElementState::Pressed, MouseButton::Middle) if target == Target::Page => self.press(target),
            (ElementState::Released, MouseButton::Middle) => self.middle(target),
            (ElementState::Pressed, MouseButton::Back) => self.travel(false),
            (ElementState::Pressed, MouseButton::Forward) => self.travel(true),
            _ => {}
        }
    }

    fn press(&mut self, target: Target) {
        if target == Target::Outside {
            let was_suggesting = self.popup.take().is_some_and(|popup| popup.kind == Kind::Suggest);
            if was_suggesting {
                self.press(self.target_at(self.pointer.0, self.pointer.1));
            }

            return;
        }

        self.pressed = Some(target);
        if !matches!(target, Target::Address | Target::Popup(..) | Target::None) {
            self.leave_address();
        }

        self.finding = target == Target::FindField || (self.finding && matches!(target, Target::FindBack | Target::FindNext));
        match target {
            Target::Tab(index) => self.switch(index),
            Target::Address => self.press_address(),
            Target::Scrollbar => self.grab_scrollbar(),
            Target::Strip => self.press_strip(),
            Target::Edge(across, down) => {
                self.pressed = None;
                let _ = self.window.drag_resize_window(direction(across, down));
            }
            Target::Page => {
                let clicks = self.count_click();
                let extend = self.modifiers.shift_key();
                let (x, y) = self.page_point();
                self.tabs[self.current].send(Input::Press { x, y, clicks, extend, button: 0 });
            }
            _ => {}
        }
    }

    fn press_strip(&mut self) {
        self.pressed = None;
        if self.count_click() == 2 {
            self.window.set_maximized(!self.window.is_maximized());
            return;
        }

        let _ = self.window.drag_window();
    }

    fn release(&mut self, target: Target) {
        let pressed = self.pressed.take();
        self.scroll_grab = None;
        if pressed == Some(Target::Page) {
            let new_tab = self.modifiers.control_key();
            self.release_page(new_tab);
            self.point_again();
            return;
        }

        if pressed != Some(target) {
            self.point_again();
            return;
        }

        match target {
            Target::CloseTab(index) => self.close_tab(index),
            Target::NewTab => self.new_tab(),
            Target::Back => self.travel(false),
            Target::Forward => self.travel(true),
            Target::Reload => self.reload_or_stop(),
            Target::Memory => self.open_memory(),
            Target::Menu => self.open_menu(),
            Target::Minimize => self.window.set_minimized(true),
            Target::Maximize => self.window.set_maximized(!self.window.is_maximized()),
            Target::CloseWindow => self.quit = true,
            Target::FindBack => self.find_next(true),
            Target::FindNext => self.find_next(false),
            Target::FindClose => self.close_finder(),
            Target::Popup(row, choice) => self.pick((row, choice)),
            _ => {}
        }
    }

    fn release_page(&mut self, new_tab: bool) {
        let (x, y) = self.page_point();
        self.tabs[self.current].send(Input::Release { x, y, new_tab });
    }

    fn middle(&mut self, target: Target) {
        self.pressed = None;
        match target {
            Target::Tab(index) | Target::CloseTab(index) => self.close_tab(index),
            Target::Page => self.release_page(true),
            _ => {}
        }
    }

    fn reload_or_stop(&mut self) {
        if !self.tabs[self.current].is_loading() {
            self.reload();
            return;
        }

        self.tabs[self.current].stop();
        self.show_address();
    }

    fn pick(&mut self, at: (usize, usize)) {
        let Some(popup) = self.popup.take() else {
            return;
        };

        if let Some(command) = popup.command(at) {
            let reopen = matches!(command, Command::Limit(_));
            self.run(command);
            if reopen {
                self.open_memory();
            }
        }

        self.point_again();
    }

    pub fn run(&mut self, command: Command) {
        self.redraw = true;
        match command {
            Command::NewTab => self.new_tab(),
            Command::CloseTab => self.close_tab(self.current),
            Command::Reopen => self.reopen(),
            Command::Reload => self.reload(),
            Command::Back => self.travel(false),
            Command::Find => self.open_finder(),
            Command::Zoom(step) => self.zoom(step),
            Command::History => self.open_tab(Request::get(typed_url("tarn:history")), true),
            Command::Open(url) => {
                self.leave_address();
                self.go(self.current, Request::get(url), Move::Push);
            }
            Command::OpenTab(url) => self.open_tab(Request::get(url), false),
            Command::Copy => self.copy(),
            Command::Cut => self.cut(),
            Command::Paste => self.paste(),
            Command::SelectAll => self.select_all(),
            Command::CopyText(text) => self.set_clipboard(text),
            Command::Choose(page, node, index) => {
                let page = self.tabs[self.current].page.as_ref().and_then(|whole| whole.page_by_id(page));
                if let Some(page) = page {
                    page.input(Input::Choose(node, index));
                }
            }
            Command::Switch(index) => self.switch(index),
            Command::Limit(limit) => self.set_limit(limit),
        }
    }

    fn open_menu(&mut self) {
        let zoom = (self.tabs[self.current].zoom() * 100.0).round();
        let rows = vec![
            Row::new("New tab", "Ctrl+T", Command::NewTab),
            Row::new("Reopen closed tab", "Ctrl+Shift+T", Command::Reopen),
            Row::new("Find on page", "Ctrl+F", Command::Find).after_gap(),
            Row::new("History", "Ctrl+H", Command::History),
            Row::new("Zoom in", &format!("{zoom}%   Ctrl++"), Command::Zoom(1)).after_gap(),
            Row::new("Zoom out", "Ctrl+-", Command::Zoom(-1)),
            Row::new("Normal size", "Ctrl+0", Command::Zoom(0)),
        ];
        let anchor = self.bar_buttons()[4].1;
        let anchor = Rect::new(anchor.right() - 260.0, anchor.y, 260.0, anchor.h + 2.0);
        self.popup = Some(Popup::new(Kind::Menu, anchor, 260.0, rows, self.size));
    }

    fn context_menu(&mut self, target: Target) {
        self.popup = None;
        let rows = match target {
            Target::Page | Target::Outside => self.page_menu(),
            Target::Address => {
                if !self.typing {
                    self.focus_address();
                }

                edit_rows()
            }
            Target::Tab(index) => {
                self.switch(index);

                vec![
                    Row::new("Reload", "Ctrl+R", Command::Reload),
                    Row::new("Close tab", "Ctrl+W", Command::CloseTab),
                    Row::new("Reopen closed tab", "Ctrl+Shift+T", Command::Reopen).after_gap(),
                ]
            }
            _ => return,
        };
        let anchor = Rect::new(self.pointer.0, self.pointer.1, 1.0, 1.0);
        self.popup = Some(Popup::new(Kind::Menu, anchor, 240.0, rows, self.size));
    }

    fn page_menu(&mut self) -> Vec<Row> {
        let tab = &self.tabs[self.current];
        let Some(page) = &tab.page else {
            return vec![Row::new("Reload", "Ctrl+R", Command::Reload)];
        };

        if page.front().status.editing {
            return edit_rows();
        }

        let mut rows = Vec::new();
        if let Some(link) = page.front().status.link.as_ref().filter(|link| link.scheme() != "javascript") {
            rows.push(Row::new("Open link in new tab", "", Command::OpenTab(link.clone())));
            rows.push(Row::new("Copy link address", "", Command::CopyText(link.to_string())));
        }

        if let Some(image) = &page.front().status.image {
            rows.push(Row::new("Open image in new tab", "", Command::OpenTab(image.clone())));
            rows.push(Row::new("Copy image address", "", Command::CopyText(image.to_string())));
        }

        if page.front().status.selected {
            rows.push(Row::new("Copy", "Ctrl+C", Command::Copy));
        }

        let has_more = !rows.is_empty();
        let reload = Row::new("Reload", "Ctrl+R", Command::Reload);
        let back = tab.can_go(false).then_some(Row::new("Back", "Alt+Left", Command::Back));
        let first = rows.len();
        rows.extend(back);
        rows.push(reload);
        rows.push(Row::new("Select all", "Ctrl+A", Command::SelectAll));
        rows[first].gap = has_more;

        rows
    }

    pub fn zoom(&mut self, step: i32) {
        let tab = &mut self.tabs[self.current];
        let at = ZOOMS.iter().position(|zoom| *zoom >= tab.zoom() - 0.01).unwrap_or(4) as i32;
        let next = match step {
            0 => 4,
            _ => (at + step).clamp(0, ZOOMS.len() as i32 - 1),
        };
        let zoom = ZOOMS[next as usize];
        tab.zoom = Some(zoom);
        self.fit_page();
        self.tell(format!("Zoom {:.0}%", zoom * 100.0));
    }

    pub fn focus_address(&mut self) {
        self.close_finder();
        self.tabs[self.current].send(Input::Blur);
        self.typing = true;
        self.address.select_all();
        self.caret_since = Instant::now();
        self.redraw = true;
    }

    fn leave_address(&mut self) {
        if !self.typing {
            return;
        }

        self.typing = false;
        self.popup = None;
        self.show_address();
    }

    fn address_offset(&self) -> usize {
        let line = shape(&self.address.text, 13.0 * self.scale, 400);
        let x = self.pointer.0 - self.address_rect().x - 12.0 + self.address_view;

        line.offset_at(x * self.scale, self.address.text.len())
    }

    fn press_address(&mut self) {
        let clicks = self.count_click();
        if !self.typing {
            self.focus_address();
            self.pressed = None;
            return;
        }

        let offset = self.address_offset();
        match clicks {
            2 => self.address.select_word(offset),
            3 => self.address.select_all(),
            _ => self.address.place(offset, self.modifiers.shift_key()),
        }
    }

    fn follow_caret(&mut self) {
        let line = shape(&self.address.text, 13.0 * self.scale, 400);
        let caret = line.x_of(self.address.caret) / self.scale;
        let room = self.address_rect().w - 26.0;
        self.address_view = self.address_view.min(caret).max(caret - room).max(0.0);
    }

    fn suggest(&mut self) {
        let found = self.store.suggest(&self.address.text, 7);
        self.popup = None;
        if found.is_empty() {
            return;
        }

        let rows = found.iter().map(|visit| {
            let address = visit.url.as_str().trim_start_matches("https://").trim_end_matches('/');
            let label = match visit.title.is_empty() {
                true => address,
                false => &visit.title,
            };

            Row::new(label, address, Command::Open(visit.url.clone()))
        });
        let area = self.address_rect();
        let anchor = Rect::new(area.x, area.y, area.w, area.h + 4.0);
        self.popup = Some(Popup::new(Kind::Suggest, anchor, area.w, rows.collect(), self.size));
    }

    fn accept_address(&mut self) {
        let chosen = self.popup.take().and_then(|popup| popup.command(popup.hover?));
        let typed = self.address.text.trim().to_string();
        let command = match (chosen, typed.is_empty()) {
            (Some(command), _) => command,
            (None, true) => return,
            (None, false) => Command::Open(typed_url(&typed)),
        };
        match (command, self.modifiers.alt_key()) {
            (Command::Open(url), true) => {
                self.leave_address();
                self.open_tab(Request::get(url), true);
            }
            (command, _) => self.run(command),
        }
    }

    pub fn open_finder(&mut self) {
        self.leave_address();
        let seed = self.tabs[self.current].page.as_ref().map(|page| page.status.seed.clone()).unwrap_or_default();
        let mut edit = self.finder.take().unwrap_or_default();
        if !seed.is_empty() {
            edit = TextEdit::new(&seed);
        }

        edit.select_all();
        self.finder = Some(edit);
        self.finding = true;
        self.search();
    }

    fn search(&mut self) {
        let query = self.finder.as_ref().map_or(String::new(), |edit| edit.text.clone());
        self.tabs[self.current].send(Input::Find(query));
        self.redraw = true;
    }

    fn find_next(&mut self, backwards: bool) {
        self.tabs[self.current].send(Input::FindNext(backwards));
        self.redraw = true;
    }

    pub fn close_finder(&mut self) {
        self.finding = false;
        if self.finder.take().is_some() {
            self.tabs[self.current].send(Input::Find(String::new()));
            self.redraw = true;
        }
    }

    fn key(&mut self, event: &KeyEvent) {
        self.drop_note();
        self.caret_since = Instant::now();
        self.redraw = true;
        if self.popup.is_some() && self.popup_key(event) {
            return;
        }

        if self.filled.is_some() && matches!(event.logical_key, Key::Named(NamedKey::Escape | NamedKey::F11)) {
            self.stop_filling();
            return;
        }

        if self.shortcut(event) {
            return;
        }

        if self.typing {
            self.address_key(event);
            return;
        }

        if self.finding {
            self.finder_key(event);
            return;
        }

        self.page_key(event);
    }

    fn popup_key(&mut self, event: &KeyEvent) -> bool {
        let Some(popup) = &mut self.popup else {
            return false;
        };

        match event.logical_key {
            Key::Named(NamedKey::Escape) => self.popup = None,
            Key::Named(NamedKey::ArrowDown) => popup.step(false),
            Key::Named(NamedKey::ArrowUp) => popup.step(true),
            Key::Named(NamedKey::Enter) if popup.kind != Kind::Suggest => {
                if let Some(at) = popup.hover {
                    self.pick(at);
                }
            }
            _ => {
                let keeps = popup.kind == Kind::Suggest;
                if !keeps {
                    self.popup = None;
                }

                return !keeps;
            }
        }

        true
    }

    fn shortcut(&mut self, event: &KeyEvent) -> bool {
        let (control, shift, alt) = (self.modifiers.control_key(), self.modifiers.shift_key(), self.modifiers.alt_key());
        if let Key::Named(key) = &event.logical_key {
            return self.named_shortcut(key, control, shift, alt);
        }

        let Key::Character(text) = &event.logical_key else {
            return false;
        };

        if !control || alt {
            return false;
        }

        let letter = text.to_lowercase();
        let command = match letter.as_str() {
            "t" if shift => Command::Reopen,
            "t" => Command::NewTab,
            "w" => Command::CloseTab,
            "r" => Command::Reload,
            "f" => Command::Find,
            "h" => Command::History,
            "c" => Command::Copy,
            "x" => Command::Cut,
            "v" => Command::Paste,
            "a" => Command::SelectAll,
            "+" | "=" => Command::Zoom(1),
            "-" | "_" => Command::Zoom(-1),
            "0" => Command::Zoom(0),
            "9" => Command::Switch(self.tabs.len() - 1),
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" => Command::Switch(letter.parse::<usize>().unwrap_or(1) - 1),
            "q" => {
                self.quit = true;
                return true;
            }
            "g" => {
                self.find_next(shift);
                return true;
            }
            "l" | "k" => {
                self.show_address();
                self.focus_address();
                return true;
            }
            _ => return false,
        };
        self.run(command);

        true
    }

    fn named_shortcut(&mut self, key: &NamedKey, control: bool, shift: bool, alt: bool) -> bool {
        let count = self.tabs.len();
        match key {
            NamedKey::F5 => self.reload(),
            NamedKey::F3 => self.find_next(shift),
            NamedKey::F6 => self.focus_address(),
            NamedKey::F11 => {
                let next = self.window.fullscreen().is_none().then_some(Fullscreen::Borderless(None));
                self.window.set_fullscreen(next);
            }
            NamedKey::ArrowLeft if alt => self.travel(false),
            NamedKey::ArrowRight if alt => self.travel(true),
            NamedKey::Tab if control && shift => self.switch((self.current + count - 1) % count),
            NamedKey::Tab if control => self.switch((self.current + 1) % count),
            NamedKey::PageUp if control => self.switch((self.current + count - 1) % count),
            NamedKey::PageDown if control => self.switch((self.current + 1) % count),
            _ => return false,
        }

        true
    }

    fn address_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Enter) => return self.accept_address(),
            Key::Named(NamedKey::Escape) => return self.leave_address(),
            _ => {}
        }

        let before = self.address.text.clone();
        edit_with(&mut self.address, event, self.modifiers.control_key(), self.modifiers.shift_key());
        self.follow_caret();
        if self.address.text != before {
            self.suggest();
        }
    }

    fn finder_key(&mut self, event: &KeyEvent) {
        match event.logical_key {
            Key::Named(NamedKey::Enter) => return self.find_next(self.modifiers.shift_key()),
            Key::Named(NamedKey::Escape) => return self.close_finder(),
            _ => {}
        }

        let (words, extend) = (self.modifiers.control_key(), self.modifiers.shift_key());
        let Some(edit) = &mut self.finder else {
            return;
        };

        let before = edit.text.clone();
        edit_with(edit, event, words, extend);
        if edit.text != before {
            self.search();
        }
    }

    fn press_of(&self, event: &KeyEvent) -> KeyPress {
        let code = match event.physical_key {
            PhysicalKey::Code(code) => format!("{code:?}"),
            PhysicalKey::Unidentified(_) => String::new(),
        };

        KeyPress {
            key: key_name(event),
            code,
            text: typed_text(event).map(str::to_string),
            control: self.modifiers.control_key(),
            shift: self.modifiers.shift_key(),
            alt: self.modifiers.alt_key(),
        }
    }

    fn page_key(&mut self, event: &KeyEvent) {
        if event.logical_key == Key::Named(NamedKey::Escape) {
            self.close_finder();
        }

        let press = self.press_of(event);
        self.tabs[self.current].send(Input::Key(press));
    }

    pub fn scroll_key(&mut self, key: &str, shift: bool) {
        let step = self.content().h * 0.9;
        let page = self.tabs[self.current].page.as_ref();
        let (across, far) = page.map_or((0.0, 0.0), |page| (page.status.scroll.0, page.status.size.1));
        match key {
            "ArrowDown" => self.wheel.1 += LINE,
            "ArrowUp" => self.wheel.1 -= LINE,
            "ArrowRight" => self.wheel.0 += LINE,
            "ArrowLeft" => self.wheel.0 -= LINE,
            " " if shift => self.wheel.1 -= step,
            "PageUp" => self.wheel.1 -= step,
            " " | "PageDown" => self.wheel.1 += step,
            "Home" => self.tabs[self.current].send(Input::ScrollTo(across, 0.0)),
            "End" => self.tabs[self.current].send(Input::ScrollTo(across, far)),
            _ => {}
        }
    }

    fn field(&mut self) -> Option<&mut TextEdit> {
        match (self.typing, self.finding) {
            (true, _) => Some(&mut self.address),
            (_, true) => self.finder.as_mut(),
            _ => None,
        }
    }

    fn field_changed(&mut self) {
        match self.typing {
            true => {
                self.follow_caret();
                self.suggest();
            }
            false => self.search(),
        }
    }

    fn insert(&mut self, text: &str) {
        self.drop_note();
        if let Some(edit) = self.field() {
            edit.insert(&text.replace(['\n', '\r'], " "));
            self.field_changed();
            return;
        }

        self.tabs[self.current].send(Input::Insert(text.to_string()));
    }

    fn copy(&mut self) {
        let Some(edit) = self.field() else {
            self.tabs[self.current].send(Input::Copy);
            return;
        };

        let text = edit.selected_text().to_string();
        self.set_clipboard(text);
    }

    fn cut(&mut self) {
        if self.field().is_none() {
            self.tabs[self.current].send(Input::Cut);
            return;
        }

        self.copy();
        let Some(edit) = self.field() else {
            return;
        };

        if !edit.selected().is_empty() {
            edit.erase(Motion::Left);
            self.field_changed();
        }
    }

    fn clipboard(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }

        self.clipboard.as_mut()
    }

    pub fn set_clipboard(&mut self, text: String) {
        if text.is_empty() {
            return;
        }

        if let Some(clipboard) = self.clipboard() {
            let _ = clipboard.set_text(text);
        }
    }

    fn paste(&mut self) {
        let text = self.clipboard().and_then(|clipboard| clipboard.get_text().ok());
        if let Some(text) = text {
            self.insert(&text);
        }
    }

    fn select_all(&mut self) {
        match self.field() {
            Some(edit) => edit.select_all(),
            None => self.tabs[self.current].send(Input::SelectAll),
        }
    }
}

fn edit_rows() -> Vec<Row> {
    vec![
        Row::new("Cut", "Ctrl+X", Command::Cut),
        Row::new("Copy", "Ctrl+C", Command::Copy),
        Row::new("Paste", "Ctrl+V", Command::Paste),
        Row::new("Select all", "Ctrl+A", Command::SelectAll).after_gap(),
    ]
}

fn direction(across: i8, down: i8) -> ResizeDirection {
    match (across, down) {
        (-1, -1) => ResizeDirection::NorthWest,
        (0, -1) => ResizeDirection::North,
        (1, -1) => ResizeDirection::NorthEast,
        (-1, 0) => ResizeDirection::West,
        (1, 0) => ResizeDirection::East,
        (-1, 1) => ResizeDirection::SouthWest,
        (0, _) => ResizeDirection::South,
        _ => ResizeDirection::SouthEast,
    }
}

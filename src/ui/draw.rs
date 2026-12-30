use url::Url;

use super::pen::{Icon, Ink, Pen, shape};
use super::popup::{Kind, PAD, Popup};
use super::shape::{STRIP, TOP, Target};
use super::theme::{DARK, LIGHT, Theme};
use super::{Browser, megabytes};
use crate::canvas::{Canvas, Color, Rect};
use crate::edit::TextEdit;
use crate::net::percent_decode;
use crate::surface::Surface;

const SMALL: f32 = 12.0;
const NORMAL: f32 = 13.0;
const REGULAR: u16 = 400;
const MEDIUM: u16 = 600;

fn ink(size: f32, color: Color) -> Ink {
    Ink { size, weight: REGULAR, color }
}

fn strong(size: f32, color: Color) -> Ink {
    Ink { size, weight: MEDIUM, color }
}

pub fn note_width(text: &str) -> f32 {
    shape(text, SMALL, REGULAR).width + PAD * 2.0 + 22.0
}

fn is_deceptive(ch: char) -> bool {
    ch.is_control() || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

fn readable_address(address: &str) -> String {
    let mut plain = address.to_string();
    if let Ok(mut url) = Url::parse(address) {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        plain = url.to_string();
    }

    let decoded = String::from_utf8(percent_decode(&plain)).ok();

    decoded.filter(|text| !text.contains(is_deceptive)).unwrap_or(plain)
}

struct FieldLook<'a> {
    theme: &'a Theme,
    hint: &'a str,
    focused: bool,
    caret: bool,
}

fn field(pen: &mut Pen, area: &Rect, edit: &TextEdit, view: f32, look: &FieldLook) {
    let ink = ink(NORMAL, look.theme.text);
    pen.clipped(area, |pen| {
        if edit.text.is_empty() {
            pen.text(look.hint, area, Ink { color: look.theme.soft, ..ink });
        }

        let line = shape(&edit.text, ink.size * pen.scale, ink.weight);
        let place = |offset: usize, pen: &Pen| area.x - view + line.x_of(offset) / pen.scale;
        let selected = edit.selected();
        if !selected.is_empty() && look.focused {
            let (from, to) = (place(selected.start, pen), place(selected.end, pen));
            pen.fill(&Rect::new(from, area.y + 6.0, to - from, area.h - 12.0), 2.0, look.theme.accent_soft);
        }

        pen.text(&edit.text, &Rect::new(area.x - view, area.y, f32::MAX / 4.0, area.h), ink);
        if look.focused && look.caret && selected.is_empty() {
            let x = place(edit.caret, pen);
            pen.fill(&Rect::new(x, area.y + 7.0, 1.0, area.h - 14.0), 0.0, look.theme.text);
        }
    });
}

fn copy_frame(pixels: &mut [u32], width: usize, top: usize, surface: &Surface) {
    let shared = width.min(surface.width);
    let rows = pixels[top * width..].chunks_exact_mut(width).zip(surface.pixels().chunks_exact(surface.width));
    for (row, source) in rows {
        row[..shared].copy_from_slice(&source[..shared]);
    }
}

impl Browser {
    pub fn theme(&self) -> &'static Theme {
        match self.dark {
            true => &DARK,
            false => &LIGHT,
        }
    }

    pub fn paint(&mut self, pixels: &mut [u32], width: usize, height: usize, everything: bool) -> bool {
        let content = self.content();
        let top = content.scaled(self.scale).snapped().y as usize;
        let theme = self.theme();
        let page = self.tabs[self.current].page.as_mut();
        let mut is_whole = true;
        let painted = page.is_some_and(|page| {
            let is_fresh = page.is_fresh();
            let copied = page.picture().map(|frame| {
                let tally = frame.surface.tally();
                copy_frame(pixels, width, top, &frame.surface);
                is_whole = is_fresh || frame.surface.is_steady_since(tally);
            });
            let done = copied.is_some();
            page.shown();

            done
        });
        let mut canvas = Canvas::new(pixels, width, height);
        let mut pen = Pen { canvas: &mut canvas, scale: self.scale };
        if !painted {
            pen.fill(&content, 0.0, theme.bar);
        }

        self.paint_over_page(&mut pen, theme);
        if everything && self.filled.is_none() {
            self.paint_strip(&mut pen, theme);
            self.paint_bar(&mut pen, theme);
        }

        if let Some(popup) = &self.popup {
            self.paint_popup(&mut pen, theme, popup);
        }

        self.redraw = false;

        is_whole
    }

    fn feedback(&self, target: Target, theme: &Theme) -> Option<Color> {
        if self.hover != target {
            return None;
        }

        match self.pressed == Some(target) {
            true => Some(theme.press),
            false => Some(theme.hover),
        }
    }

    fn button(&self, pen: &mut Pen, theme: &Theme, target: Target, area: &Rect, icon: Icon, enabled: bool) {
        if let Some(color) = self.feedback(target, theme).filter(|_| enabled) {
            pen.fill(area, 6.0, color);
        }

        let color = match enabled {
            true => theme.text,
            false => [theme.soft[0], theme.soft[1], theme.soft[2], 90],
        };
        pen.icon(icon, (area.x + area.w / 2.0, area.y + area.h / 2.0), color);
    }

    fn paint_strip(&self, pen: &mut Pen, theme: &Theme) {
        pen.fill(&Rect::new(0.0, 0.0, self.size.0, STRIP), 0.0, theme.strip);
        for index in 0..self.tabs.len() {
            self.paint_tab(pen, theme, index);
        }

        self.button(pen, theme, Target::NewTab, &self.plus_rect(), Icon::Plus, true);
        for (target, area) in self.window_buttons() {
            let icon = match target {
                Target::Minimize => Icon::Minimize,
                Target::Maximize => Icon::Maximize,
                _ => Icon::Close,
            };
            self.button(pen, theme, target, &area, icon, true);
        }
    }

    fn paint_tab(&self, pen: &mut Pen, theme: &Theme, index: usize) {
        let tab = &self.tabs[index];
        let area = self.tab_rect(index);
        let is_current = index == self.current;
        let over = matches!(self.hover, Target::Tab(at) | Target::CloseTab(at) if at == index);
        if is_current {
            pen.fill(&area, 7.0, theme.bar);
        }

        if over && !is_current {
            let color = match self.pressed == Some(Target::Tab(index)) {
                true => theme.press,
                false => theme.hover,
            };
            pen.fill(&area, 7.0, color);
        }

        let color = match is_current {
            true => theme.text,
            false => theme.soft,
        };
        let spot = Rect::new(area.x + 9.0, area.y + 7.0, 16.0, 16.0);
        match &tab.icon {
            Some(icon) => pen.picture(icon, &spot),
            None => pen.icon(Icon::Page, (spot.x + 8.0, spot.y + 8.0), theme.soft),
        }

        let close = self.close_rect(index).filter(|_| is_current || over);
        let end = close.map_or(area.right() - 8.0, |close| close.x - 4.0);
        let title = Rect::new(spot.right() + 7.0, area.y, end - spot.right() - 7.0, area.h);
        if title.w > 14.0 {
            pen.text(&tab.title(), &title, ink(NORMAL, color));
        }

        if let Some(close) = close {
            self.button(pen, theme, Target::CloseTab(index), &close, Icon::Close, true);
        }

        if tab.is_loading() {
            let width = (area.w - 16.0) * tab.progress();
            pen.fill(&Rect::new(area.x + 8.0, area.bottom() - 2.0, width, 2.0), 1.0, theme.accent);
        }
    }

    fn paint_bar(&self, pen: &mut Pen, theme: &Theme) {
        pen.fill(&Rect::new(0.0, STRIP, self.size.0, TOP - STRIP), 0.0, theme.bar);
        pen.fill(&Rect::new(0.0, TOP - 1.0, self.size.0, 1.0), 0.0, theme.line);
        let tab = &self.tabs[self.current];
        for (target, area) in self.bar_buttons() {
            let (icon, enabled) = match target {
                Target::Back => (Icon::Back, tab.can_go(false)),
                Target::Forward => (Icon::Forward, tab.can_go(true)),
                Target::Reload if tab.is_loading() => (Icon::Stop, true),
                Target::Reload => (Icon::Reload, true),
                Target::Menu => (Icon::Menu, true),
                _ => {
                    self.paint_memory(pen, theme, &area);
                    continue;
                }
            };
            self.button(pen, theme, target, &area, icon, enabled);
        }

        self.paint_address(pen, theme);
    }

    fn paint_memory(&self, pen: &mut Pen, theme: &Theme, area: &Rect) {
        if let Some(color) = self.feedback(Target::Memory, theme) {
            pen.fill(area, 6.0, color);
        }

        let used = self.tabs[self.current].memory();
        let color = match used > self.limit {
            true => theme.warn,
            false => theme.soft,
        };
        let text = megabytes(used);
        let width = pen.measure(&text, ink(SMALL, color));
        pen.text(&text, &Rect::new(area.x + (area.w - width) / 2.0, area.y, width + 1.0, area.h), ink(SMALL, color));
        let track = Rect::new(area.x + 12.0, area.bottom() - 5.0, area.w - 24.0, 2.0);
        let share = (used as f32 / self.limit as f32).min(1.0);
        pen.fill(&track, 1.0, theme.press);
        pen.fill(&Rect::new(track.x, track.y, (track.w * share).max(2.0), 2.0), 1.0, match used > self.limit {
            true => theme.warn,
            false => theme.accent,
        });
    }

    fn paint_address(&self, pen: &mut Pen, theme: &Theme) {
        let area = self.address_rect();
        pen.fill(&area, 7.0, theme.field);
        let (thickness, color) = match (self.typing, self.hover == Target::Address) {
            (true, _) => (2.0, theme.accent),
            (false, true) => (1.0, theme.soft),
            (false, false) => (1.0, theme.line),
        };
        pen.outline(&area, 7.0, thickness, color);
        let inside = area.inset(0.0, 12.0, 0.0, 12.0);
        if self.typing || self.address.text.is_empty() {
            let look = FieldLook {
                theme,
                hint: "Search or enter an address",
                focused: self.typing,
                caret: self.caret_on(),
            };
            field(pen, &inside, &self.address, self.address_view, &look);
            return;
        }

        let text = readable_address(&self.address.text);
        let shown = text.strip_prefix("https://").unwrap_or(&text);
        let (scheme, rest) = match shown.split_once("://") {
            Some((scheme, rest)) => (format!("{scheme}://"), rest),
            None => (String::new(), shown),
        };
        let split = rest.find('/').unwrap_or(rest.len());
        let mut x = inside.x;
        for (part, color) in [
            (scheme.as_str(), theme.warn),
            (&rest[..split], theme.text),
            (rest[split..].trim_end_matches('/'), theme.soft),
        ] {
            let room = inside.right() - x;
            if room > 12.0 && !part.is_empty() {
                x += pen.text(part, &Rect::new(x, inside.y, room, inside.h), ink(NORMAL, color));
            }
        }
    }

    fn paint_over_page(&self, pen: &mut Pen, theme: &Theme) {
        if let Some((_, thumb)) = self.scrollbar().filter(|_| self.filled.is_none()) {
            let active = self.scroll_grab.is_some();
            let alpha = match (active, self.hover == Target::Scrollbar) {
                (true, _) => 190,
                (_, true) => 150,
                _ => 95,
            };
            pen.fill(&thumb, thumb.w / 2.0, [128, 128, 132, alpha]);
        }

        let label = self.notice.as_ref().map(|(text, _)| text.clone()).or_else(|| self.status.clone());
        if let Some(label) = label {
            self.paint_label(pen, theme, &label);
        }

        if self.finder.is_some() {
            self.paint_finder(pen, theme);
        }
    }

    fn paint_label(&self, pen: &mut Pen, theme: &Theme, text: &str) {
        let ink = ink(SMALL, theme.text);
        let width = pen.measure(text, ink).min(self.size.0 * 0.6);
        let area = match self.filled.is_some() {
            true => Rect::new((self.size.0 - width - 18.0) / 2.0, 14.0, width + 18.0, 24.0),
            false => Rect::new(8.0, self.size.1 - 32.0, width + 18.0, 24.0),
        };
        pen.fill(&area, 6.0, theme.bar);
        pen.outline(&area, 6.0, 1.0, theme.line);
        pen.text(text, &Rect::new(area.x + 9.0, area.y, width + 1.0, area.h), ink);
    }

    fn paint_finder(&self, pen: &mut Pen, theme: &Theme) {
        let Some(edit) = &self.finder else {
            return;
        };

        let bar = self.finder_rect();
        pen.shadow(&bar, 8.0, theme.shadow);
        pen.fill(&bar, 8.0, theme.bar);
        pen.outline(&bar, 8.0, 1.0, theme.line);
        let (current, count) = self.tabs[self.current].page.as_ref().map_or((0, 0), |page| page.status.matches);
        for (target, area) in self.finder_parts() {
            let icon = match target {
                Target::FindBack => Icon::Up,
                Target::FindNext => Icon::Down,
                Target::FindClose => Icon::Close,
                _ => continue,
            };
            self.button(pen, theme, target, &area, icon, target == Target::FindClose || count > 0);
        }

        let area = self.finder_parts()[0].1;
        let status = match (edit.text.is_empty(), count) {
            (true, _) => String::new(),
            (_, 0) => "No results".to_string(),
            _ => format!("{current} of {count}"),
        };
        let taken = pen.text_right(&status, &area.inset(0.0, 6.0, 0.0, 0.0), ink(SMALL, theme.soft));
        let look = FieldLook { theme, hint: "Find on this page", focused: self.finding, caret: self.caret_on() };
        field(pen, &area.inset(0.0, taken + 12.0, 0.0, 8.0), edit, 0.0, &look);
    }

    fn paint_popup(&self, pen: &mut Pen, theme: &Theme, popup: &Popup) {
        pen.shadow(&popup.area, 8.0, theme.shadow);
        pen.fill(&popup.area, 8.0, theme.bar);
        pen.outline(&popup.area, 8.0, 1.0, theme.line);
        pen.clipped(&popup.area.inset(1.0, 1.0, 1.0, 1.0), |pen| {
            for (index, area) in popup.row_rects().iter().enumerate() {
                if area.intersects(&popup.area) {
                    self.paint_row(pen, theme, popup, index, area);
                }
            }
        });
    }

    fn paint_row(&self, pen: &mut Pen, theme: &Theme, popup: &Popup, index: usize, area: &Rect) {
        let row = &popup.rows[index];
        if row.gap {
            pen.fill(&Rect::new(area.x + 4.0, area.y - 5.0, area.w - 8.0, 1.0), 0.0, theme.line);
        }

        let is_over = popup.hover.is_some_and(|(at, _)| at == index);
        if is_over && row.choices.is_empty() {
            let color = match matches!(self.pressed, Some(Target::Popup(at, _)) if at == index) {
                true => theme.press,
                false => theme.hover,
            };
            pen.fill(area, 5.0, color);
        }

        for (at, spot) in popup.choice_rects(index, area).iter().enumerate() {
            let (label, _, marked) = &row.choices[at];
            let back = match (marked, popup.hover == Some((index, at))) {
                (true, _) => Some(theme.accent_soft),
                (_, true) => Some(theme.hover),
                _ => None,
            };
            if let Some(back) = back {
                pen.fill(spot, 5.0, back);
            }

            let width = pen.measure(label, ink(SMALL, theme.text));
            let place = Rect::new(spot.x + (spot.w - width) / 2.0, spot.y, width + 1.0, spot.h);
            pen.text(label, &place, ink(SMALL, theme.text));
        }

        let is_choice = popup.kind == Kind::Select;
        let inside = area.inset(0.0, 10.0, 0.0, 10.0 + is_choice as u8 as f32 * 18.0);
        if is_choice && row.marked {
            pen.icon(Icon::Check, (area.x + 14.0, area.y + area.h / 2.0), theme.accent);
        }

        let taken = match row.detail.is_empty() {
            true => 0.0,
            false => {
                let room = Rect::new(inside.x + inside.w * 0.4, inside.y, inside.w * 0.6, inside.h);

                pen.text_right(&row.detail, &room, ink(SMALL, theme.soft)) + 12.0
            }
        };
        let label = Rect::new(inside.x, inside.y, inside.w - taken, inside.h);
        let look = match (row.command.is_some() || !row.choices.is_empty(), row.marked && !is_choice) {
            (_, true) => strong(NORMAL, theme.text),
            (true, _) => ink(NORMAL, theme.text),
            (false, _) => ink(SMALL, theme.soft),
        };
        pen.text(&row.label, &label, look);
        if let Some(share) = row.share {
            let track = Rect::new(inside.x, area.bottom() - 4.0, inside.w, 2.0);
            let color = match share > 1.0 {
                true => theme.warn,
                false => theme.accent,
            };
            pen.fill(&track, 1.0, theme.hover);
            pen.fill(&Rect::new(track.x, track.y, (track.w * share.min(1.0)).max(2.0), 2.0), 1.0, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::readable_address;

    #[test]
    fn shown_addresses_are_readable_but_not_misleading() {
        let cases = [
            ("https://en.wikipedia.org/wiki/Tarn_%28lake%29", "https://en.wikipedia.org/wiki/Tarn_(lake)"),
            ("https://bank.com@evil.example/", "https://evil.example/"),
            ("https://a.example/%E2%80%AEtxt", "https://a.example/%E2%80%AEtxt"),
            ("https://a.example/%00", "https://a.example/%00"),
        ];
        for (address, wanted) in cases {
            assert_eq!(readable_address(address), wanted);
        }
    }
}

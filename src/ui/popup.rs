use url::Url;

use crate::canvas::Rect;
use crate::dom::NodeId;

pub const ROW: f32 = 28.0;
pub const GAP: f32 = 9.0;
pub const PAD: f32 = 5.0;

#[derive(Clone, PartialEq)]
pub enum Command {
    NewTab,
    CloseTab,
    Reopen,
    Reload,
    Back,
    Find,
    Zoom(i32),
    History,
    Open(Url),
    OpenTab(Url),
    Copy,
    Cut,
    Paste,
    SelectAll,
    CopyText(String),
    Choose(u64, NodeId, usize),
    Switch(usize),
    Limit(usize),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Menu,
    Suggest,
    Select,
    Memory,
    Note,
}

#[derive(Default)]
pub struct Row {
    pub label: String,
    pub detail: String,
    pub command: Option<Command>,
    pub marked: bool,
    pub gap: bool,
    pub share: Option<f32>,
    pub choices: Vec<(String, Command, bool)>,
}

impl Row {
    pub fn new(label: &str, detail: &str, command: Command) -> Row {
        Row { label: label.to_string(), detail: detail.to_string(), command: Some(command), ..Row::default() }
    }

    pub fn note(label: &str, detail: &str) -> Row {
        Row { label: label.to_string(), detail: detail.to_string(), ..Row::default() }
    }

    pub fn after_gap(mut self) -> Row {
        self.gap = true;

        self
    }

    fn height(&self) -> f32 {
        ROW + self.gap as u8 as f32 * GAP
    }
}

pub struct Popup {
    pub kind: Kind,
    pub area: Rect,
    pub rows: Vec<Row>,
    pub hover: Option<(usize, usize)>,
    pub scroll: f32,
}

impl Popup {
    pub fn new(kind: Kind, anchor: Rect, width: f32, rows: Vec<Row>, window: (f32, f32)) -> Popup {
        let full = rows.iter().map(Row::height).sum::<f32>() + PAD * 2.0;
        let below = window.1 - anchor.bottom() - 8.0;
        let above = anchor.y - 8.0;
        let goes_up = full > below && above > below;
        let height = full.min(below.max(above)).max(ROW + PAD * 2.0);
        let y = match goes_up {
            true => anchor.y - height,
            false => anchor.bottom(),
        };
        let x = anchor.x.min(window.0 - width - 6.0).max(6.0);
        let mut popup = Popup { kind, area: Rect::new(x, y, width, height), rows, hover: None, scroll: 0.0 };
        if kind == Kind::Select {
            popup.hover = popup.rows.iter().position(|row| row.marked).map(|index| (index, 0));
            popup.reveal();
            popup.hover.take_if(|(row, _)| popup.rows[*row].command.is_none());
        }

        popup
    }

    fn content_height(&self) -> f32 {
        self.rows.iter().map(Row::height).sum::<f32>() + PAD * 2.0
    }

    pub fn wheel(&mut self, dy: f32) {
        self.scroll = (self.scroll + dy).min(self.content_height() - self.area.h).max(0.0);
    }

    pub fn row_rects(&self) -> Vec<Rect> {
        let mut y = self.area.y + PAD - self.scroll;
        let mut rects = Vec::with_capacity(self.rows.len());
        for row in &self.rows {
            y += row.height();
            rects.push(Rect::new(self.area.x + PAD, y - ROW, self.area.w - PAD * 2.0, ROW));
        }

        rects
    }

    pub fn choice_rects(&self, row: usize, area: &Rect) -> Vec<Rect> {
        let count = self.rows[row].choices.len() as f32;
        let width = 44.0;
        let start = area.right() - 6.0 - width * count;

        (0..self.rows[row].choices.len())
            .map(|index| Rect::new(start + index as f32 * width, area.y + 2.0, width - 2.0, area.h - 4.0))
            .collect()
    }

    pub fn at(&self, x: f32, y: f32) -> Option<(usize, usize)> {
        if !self.area.contains(x, y) {
            return None;
        }

        let rects = self.row_rects();
        let row = rects.iter().position(|rect| rect.contains(x, y))?;
        if self.rows[row].choices.is_empty() {
            return self.rows[row].command.as_ref().map(|_| (row, 0));
        }

        let choice = self.choice_rects(row, &rects[row]).iter().position(|rect| rect.contains(x, y))?;

        Some((row, choice))
    }

    pub fn command(&self, at: (usize, usize)) -> Option<Command> {
        let row = self.rows.get(at.0)?;

        row.choices.get(at.1).map(|choice| choice.1.clone()).or_else(|| row.command.clone())
    }

    pub fn step(&mut self, backwards: bool) {
        let usable: Vec<usize> = (0..self.rows.len()).filter(|row| self.rows[*row].command.is_some()).collect();
        if usable.is_empty() {
            return;
        }

        let current = self.hover.and_then(|(row, _)| usable.iter().position(|index| *index == row));
        let next = match (current, backwards) {
            (Some(at), true) => (at + usable.len() - 1) % usable.len(),
            (Some(at), false) => (at + 1) % usable.len(),
            (None, true) => usable.len() - 1,
            (None, false) => 0,
        };
        self.hover = Some((usable[next], 0));
        self.reveal();
    }

    fn reveal(&mut self) {
        let Some((row, _)) = self.hover else {
            return;
        };

        let rect = self.row_rects()[row];
        if rect.y < self.area.y + PAD {
            self.wheel(rect.y - self.area.y - PAD);
        }

        if rect.bottom() > self.area.bottom() - PAD {
            self.wheel(rect.bottom() - self.area.bottom() + PAD);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, PAD, Popup, ROW, Row};
    use super::Command::Find;
    use crate::canvas::Rect;

    #[test]
    fn greyed_out_rows_cannot_be_picked() {
        let rows = vec![Row { marked: true, ..Row::note("Pick one", "") }, Row::new("blue", "", Find), Row::note("red", ""), Row::new("green", "", Find)];
        let mut popup = Popup::new(Kind::Select, Rect::new(10.0, 10.0, 200.0, 20.0), 200.0, rows, (800.0, 600.0));
        assert_eq!(popup.hover, None);
        let row_at = |row: usize| popup.at(20.0, popup.area.y + PAD + ROW * (row as f32 + 0.5));
        assert_eq!([0, 1, 2, 3].map(row_at), [None, Some((1, 0)), None, Some((3, 0))]);
        let mut steps = || {
            popup.step(false);

            popup.hover
        };
        assert_eq!([steps(), steps(), steps()], [Some((1, 0)), Some((3, 0)), Some((1, 0))]);
    }
}

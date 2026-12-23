use std::ops::Range;

#[derive(Clone, Default, Debug)]
pub struct TextEdit {
    pub text: String,
    pub caret: usize,
    pub anchor: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Motion {
    Left,
    Right,
    WordLeft,
    WordRight,
    Start,
    End,
}

pub fn motion_for(key: &str, words: bool) -> Option<Motion> {
    match (key, words) {
        ("ArrowLeft", false) => Some(Motion::Left),
        ("ArrowRight", false) => Some(Motion::Right),
        ("ArrowLeft", true) => Some(Motion::WordLeft),
        ("ArrowRight", true) => Some(Motion::WordRight),
        ("Home", _) => Some(Motion::Start),
        ("End", _) => Some(Motion::End),
        _ => None,
    }
}

pub fn erasure_for(key: &str, words: bool) -> Option<Motion> {
    match (key, words) {
        ("Backspace", false) => Some(Motion::Left),
        ("Backspace", true) => Some(Motion::WordLeft),
        ("Delete", false) => Some(Motion::Right),
        ("Delete", true) => Some(Motion::WordRight),
        _ => None,
    }
}

impl TextEdit {
    pub fn new(text: &str) -> TextEdit {
        TextEdit { text: text.to_string(), caret: text.len(), anchor: None }
    }

    pub fn selected(&self) -> Range<usize> {
        let anchor = self.anchor.unwrap_or(self.caret);

        anchor.min(self.caret)..anchor.max(self.caret)
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selected()]
    }

    pub fn select_all(&mut self) {
        self.anchor = Some(0);
        self.caret = self.text.len();
    }

    fn remove(&mut self, range: Range<usize>) -> bool {
        self.anchor = None;
        self.caret = range.start;
        if range.is_empty() {
            return false;
        }

        self.text.replace_range(range, "");

        true
    }

    pub fn insert(&mut self, text: &str) {
        self.remove(self.selected());
        self.text.insert_str(self.caret, text);
        self.caret += text.len();
    }

    pub fn erase(&mut self, motion: Motion) -> bool {
        let selected = self.selected();
        if !selected.is_empty() {
            return self.remove(selected);
        }

        let target = self.target(motion);

        self.remove(target.min(self.caret)..target.max(self.caret))
    }

    pub fn step(&mut self, motion: Motion, extend: bool) {
        let selected = self.selected();
        let collapses = !extend && !selected.is_empty();
        let target = match motion {
            Motion::Left if collapses => selected.start,
            Motion::Right if collapses => selected.end,
            _ => self.target(motion),
        };
        self.place(target, extend);
    }

    pub fn place(&mut self, offset: usize, extend: bool) {
        self.anchor = match extend {
            true => self.anchor.or(Some(self.caret)),
            false => None,
        };
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }

        self.caret = offset;
    }

    pub fn select_word(&mut self, offset: usize) {
        let range = word_at(&self.text, offset);
        self.anchor = Some(range.start);
        self.caret = range.end;
    }

    fn target(&self, motion: Motion) -> usize {
        let before = &self.text[..self.caret];
        let after = &self.text[self.caret..];
        match motion {
            Motion::Left => before.char_indices().next_back().map_or(0, |(at, _)| at),
            Motion::Right => self.caret + after.chars().next().map_or(0, char::len_utf8),
            Motion::Start => before.rfind('\n').map_or(0, |at| at + 1),
            Motion::End => self.caret + after.find('\n').unwrap_or(after.len()),
            Motion::WordLeft => {
                let trimmed = before.trim_end_matches(|ch: char| !ch.is_alphanumeric());

                trimmed.rfind(|ch: char| !ch.is_alphanumeric()).map_or(0, |at| {
                    at + trimmed[at..].chars().next().map_or(0, char::len_utf8)
                })
            }
            Motion::WordRight => {
                let start = after.find(char::is_alphanumeric).unwrap_or(after.len());
                let rest = &after[start..];

                self.caret + start + rest.find(|ch: char| !ch.is_alphanumeric()).unwrap_or(rest.len())
            }
        }
    }
}

pub fn word_at(text: &str, offset: usize) -> Range<usize> {
    let mut offset = offset.min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }

    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '\'';
    let start = text[..offset].char_indices().rev().take_while(|(_, ch)| is_word(*ch)).last().map_or(offset, |(at, _)| at);
    let end = text[offset..].find(|ch| !is_word(ch)).map_or(text.len(), |at| offset + at);
    if start == end {
        let step = text[offset..].chars().next().map_or(0, char::len_utf8);

        return offset..offset + step;
    }

    start..end
}

use std::collections::HashMap;
use std::rc::Rc;

use url::Url;

use super::{FaceId, FamilyKey};

#[derive(Clone, PartialEq, Debug)]
pub enum FontSource {
    Url(Url),
    Local(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct FontRule {
    pub family: String,
    pub weights: (f32, f32),
    pub italic: bool,
    pub ranges: Vec<(u32, u32)>,
    pub sources: Vec<FontSource>,
}

impl FontRule {
    pub fn holds(&self, ch: char) -> bool {
        self.ranges.is_empty() || self.ranges.iter().any(|(start, end)| (*start..=*end).contains(&(ch as u32)))
    }

    fn distance(&self, weight: f32, italic: bool) -> f32 {
        let (low, high) = self.weights;
        let slant = match self.italic == italic { true => 0.0, false => 10_000.0 };
        if weight >= low && weight <= high {
            return slant;
        }

        let is_lighter = high < weight;
        let gap = match is_lighter { true => weight - high, false => low - weight };
        let wants_lighter = weight < 400.0 || (weight <= 500.0 && low > 500.0);
        let penalty = match is_lighter == wants_lighter || weight == 400.0 && low <= 500.0 { true => 0.0, false => 1000.0 };

        slant + gap + penalty
    }
}

pub enum Supply {
    Idle,
    Loading,
    Ready(Rc<[u8]>),
    Failed,
}

pub struct WebFont {
    pub rule: FontRule,
    pub supply: Supply,
    pub next_source: usize,
    pub is_listed: bool,
}

#[derive(Default)]
pub struct Lookup {
    pub families: HashMap<FamilyKey, Rc<[FaceId]>>,
    pub by_hash: HashMap<u64, Rc<[FaceId]>>,
}

#[derive(Default)]
pub struct Scope {
    pub fonts: Vec<WebFont>,
    pub lookup: Lookup,
    pub wanted: Vec<usize>,
}

impl Scope {
    pub fn adopt(&mut self, rules: Vec<FontRule>) -> bool {
        let listed = self.fonts.iter().filter(|font| font.is_listed).map(|font| &font.rule);
        if listed.eq(rules.iter()) {
            return false;
        }

        self.fonts.iter_mut().for_each(|font| font.is_listed = false);
        for rule in rules {
            if let Some(font) = self.fonts.iter_mut().find(|font| font.rule == rule) {
                font.is_listed = true;
                continue;
            }

            self.fonts.push(WebFont { rule, supply: Supply::Idle, next_source: 0, is_listed: true });
        }

        self.lookup = Lookup::default();

        true
    }

    pub fn best(&self, family: &str, weight: f32, italic: bool) -> Vec<usize> {
        let is_named = |font: &WebFont| font.is_listed && font.rule.family.eq_ignore_ascii_case(family);
        let known = self.fonts.iter().enumerate().filter(|(_, font)| is_named(font));
        let ranked: Vec<(usize, f32)> = known.map(|(index, font)| (index, font.rule.distance(weight, italic))).collect();
        let least = ranked.iter().map(|(_, distance)| *distance).fold(f32::MAX, f32::min);

        ranked.into_iter().rev().filter(|(_, distance)| *distance <= least).map(|(index, _)| index).collect()
    }

    pub fn want(&mut self, index: usize) {
        let font = &mut self.fonts[index];
        if matches!(font.supply, Supply::Idle) {
            font.supply = Supply::Loading;
            self.wanted.push(index);
        }
    }

    pub fn is_loading(&self) -> bool {
        self.fonts.iter().any(|font| matches!(font.supply, Supply::Loading))
    }
}

pub fn unpack(bytes: &[u8]) -> Option<Vec<u8>> {
    match bytes.get(..4)? {
        b"wOF2" => wuff::decompress_woff2(bytes).ok(),
        b"wOFF" => wuff::decompress_woff1(bytes).ok(),
        _ => Some(bytes.to_vec()),
    }
}

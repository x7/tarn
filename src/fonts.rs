use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, OwnedFd};
use std::rc::Rc;

use harfrust::{Buffer, Direction, Feature, ShapeOptions, ShapePlan, ShapePlanKey, ShaperFont, Tag};
use skrifa::bitmap::{BitmapData, BitmapStrikes, Origin};
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::outline::{DrawSettings, Engine, HintingInstance, HintingOptions, OutlinePen, SmoothMode, Target};
use skrifa::raw::TableProvider;
use skrifa::{FontRef, GlyphId, MetadataProvider};
use style::properties::style_structs::Font as StyleFont;
use style::values::computed::font::{GenericFontFamily, SingleFontFamily};
use url::Url;

use crate::broker;
use crate::fontconfig::{self, Match};
use crate::messages::{Answer, FontQuery, Question};
use crate::raster::{self, Mask, Point, Segment};

#[path = "webfonts.rs"]
mod webfonts;

pub use webfonts::{FontRule, FontSource};
use webfonts::{Lookup, Scope, Supply};

const GLYPH_CACHE_LIMIT: usize = 1024 * 1024;
const SUBPIXEL_STEPS: f32 = 4.0;
const ADVANCE_STEPS: f32 = 64.0;
pub const OFFSET_STEPS: f32 = 4.0;

const METRIC_TWINS: [(&str, &str); 6] = [
    ("arial", "liberation sans"),
    ("helvetica", "liberation sans"),
    ("times new roman", "liberation serif"),
    ("times", "liberation serif"),
    ("courier new", "liberation mono"),
    ("courier", "liberation mono"),
];

pub type FaceId = u16;

const MOST_PLANS: usize = 8;
const COMMON_WORDS: usize = 10;

struct Shape {
    font: FontRef<'static>,
    shaper: harfrust::Font,
    coords: Vec<NormalizedCoord>,
    units: f32,
    common: [u64; COMMON_WORDS],
    plans: RefCell<Vec<Rc<ShapePlan>>>,
    _data: Option<Rc<[u8]>>,
}

impl Shape {
    fn plan_for(&self, buffer: &Buffer, features: &[Feature]) -> Rc<ShapePlan> {
        let (direction, script, language) = (buffer.direction(), buffer.script(), buffer.language());
        let key = ShapePlanKey::new(&self.shaper, script, direction).language(language).features(features);
        let mut plans = self.plans.borrow_mut();
        if let Some(plan) = plans.iter().find(|plan| key.matches(plan)) {
            return plan.clone();
        }

        let plan = Rc::new(ShapePlan::new(&self.shaper, direction, script, language, features));
        plans.truncate(MOST_PLANS - 1);
        plans.insert(0, plan.clone());

        plan
    }

    fn read(bytes: &'static [u8], index: u32, variations: &[(&str, f32)], data: Option<Rc<[u8]>>) -> Option<Shape> {
        let font = FontRef::from_index(bytes, index).ok()?;
        let coords = font.axes().location(variations.iter().copied()).coords().to_vec();
        let shaper = harfrust::Font::new(bytes, index)?
            .instance_builder()
            .normalized_coords(coords.iter().copied())
            .build();
        let units = font.head().map_or(1000.0, |head| head.units_per_em() as f32);

        let charmap = font.charmap();
        let mut common = [0; COMMON_WORDS];
        for code in 0..common.len() * 64 {
            let has_glyph = charmap.map(code as u32).is_some_and(|glyph| glyph.to_u32() != 0);
            common[code / 64] |= (has_glyph as u64) << (code % 64);
        }

        Some(Shape { font, shaper, coords, units, common, plans: RefCell::default(), _data: data })
    }

    fn covers(&self, ch: char) -> bool {
        let code = ch as usize;
        if let Some(word) = self.common.get(code / 64) {
            return word >> (code % 64) & 1 == 1;
        }

        self.font.charmap().map(ch).is_some_and(|glyph| glyph.to_u32() != 0)
    }
}

#[derive(Clone, Copy, PartialEq)]
struct WebOrigin {
    scope: u64,
    index: usize,
    weight: u16,
}

#[derive(Default)]
struct Face {
    path: String,
    index: u32,
    shape: Option<Shape>,
    web: Option<WebOrigin>,
    fake_bold: bool,
    fake_italic: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Metrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub zero_width: f32,
    pub underline_offset: f32,
    pub underline_size: f32,
}

impl Metrics {
    pub fn line_height(&self) -> f32 {
        self.ascent + self.descent + self.line_gap
    }
}

#[derive(Clone, Copy)]
pub struct Glyph {
    pub id: u16,
    pub cluster: u16,
    advance: i16,
    pub dx: i8,
    pub dy: i8,
}

impl Glyph {
    pub fn advance(&self) -> f32 {
        self.advance as f32 / ADVANCE_STEPS
    }

    pub fn set_advance(&mut self, value: f32) {
        self.advance = (value * ADVANCE_STEPS).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct FamilyKey {
    names: Rc<str>,
    weight: u16,
    italic: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct GlyphKey {
    face: FaceId,
    glyph: u16,
    size: u16,
    subpixel: u8,
}

pub struct ColorImage {
    pub left: f32,
    pub top: f32,
    pub pixels: tiny_skia::Pixmap,
}

#[derive(Clone)]
pub enum GlyphImage {
    Empty,
    Mask(Rc<Mask>),
    Color(Rc<ColorImage>),
}

#[derive(Default)]
pub struct Fonts {
    faces: Vec<Face>,
    shared: Lookup,
    scopes: HashMap<u64, Scope>,
    scope: u64,
    spare: Vec<FaceId>,
    fallback: HashMap<(char, bool), Option<FaceId>>,
    metrics: HashMap<(FaceId, u32), Metrics>,
    hinters: HashMap<(FaceId, u16), Option<HintingInstance>>,
    glyphs: HashMap<GlyphKey, GlyphImage>,
    glyph_bytes: usize,
}

thread_local! {
    static FONTS: RefCell<Fonts> = RefCell::default();
}

pub fn with<R>(run: impl FnOnce(&mut Fonts) -> R) -> R {
    FONTS.with(|fonts| run(&mut fonts.borrow_mut()))
}

fn generic_name(generic: GenericFontFamily) -> &'static str {
    match generic {
        GenericFontFamily::SansSerif => "Arial",
        GenericFontFamily::Monospace => "monospace",
        GenericFontFamily::Cursive => "cursive",
        GenericFontFamily::Fantasy => "fantasy",
        GenericFontFamily::SystemUi => "system-ui",
        _ => "Times New Roman",
    }
}

fn family_names(font: &StyleFont) -> String {
    let names: Vec<_> = font
        .font_family
        .families
        .iter()
        .map(|family| match family {
            SingleFontFamily::FamilyName(name) => name.name.to_string(),
            SingleFontFamily::Generic(generic) => generic_name(*generic).to_string(),
        })
        .collect();

    names.join("\n")
}

fn accepts(requested: &str, found: &Match) -> bool {
    let requested = requested.to_ascii_lowercase();
    if matches!(requested.as_str(), "monospace" | "cursive" | "fantasy" | "system-ui" | "sans-serif" | "serif") {
        return true;
    }

    found.families.iter().map(|family| family.to_ascii_lowercase()).any(|family| {
        family == requested || METRIC_TWINS.iter().any(|(name, twin)| *name == requested && *twin == family)
    })
}

struct Source {
    found: Match,
    file: Option<(OwnedFd, usize)>,
}

fn look_up(query: &FontQuery) -> Option<Source> {
    if !broker::is_connected() {
        return fontconfig::find(query).map(|found| Source { found, file: None });
    }

    let (answer, files) = broker::ask(Question::Font(query.clone()))?;
    let Answer::Font { found, size } = answer else {
        return None;
    };

    Some(Source { found: found?, file: files.into_iter().next().map(|file| (file, size)) })
}

impl Source {
    fn map(&self) -> Option<&'static [u8]> {
        let map = match &self.file {
            Some((file, size)) => unsafe { memmap2::MmapOptions::new().len(*size).map(file.as_raw_fd()) },
            None => unsafe { memmap2::Mmap::map(&std::fs::File::open(&self.found.path).ok()?) },
        };

        Some(Box::leak(Box::new(map.ok()?)))
    }
}

fn is_private(ch: char) -> bool {
    matches!(ch as u32, 0xe000..=0xf8ff | 0xf0000..=0x10fffd)
}

impl Fonts {
    pub fn enter(&mut self, scope: u64) -> u64 {
        std::mem::replace(&mut self.scope, scope)
    }

    pub fn leave(&mut self, scope: u64) {
        self.scopes.remove(&scope);
        let is_owned = |face: &Face| face.web.is_some_and(|web| web.scope == scope);
        let gone: Vec<FaceId> = (0..self.faces.len()).filter(|id| is_owned(&self.faces[*id])).map(|id| id as FaceId).collect();
        for id in &gone {
            self.faces[*id as usize] = Face::default();
        }

        self.glyphs.retain(|key, _| !gone.contains(&key.face));
        self.metrics.retain(|(face, _), _| !gone.contains(face));
        self.hinters.retain(|(face, _), _| !gone.contains(face));
        self.spare.extend(gone);
    }

    pub fn adopt_rules(&mut self, rules: Vec<FontRule>) -> bool {
        if rules.is_empty() && !self.scopes.contains_key(&self.scope) {
            return false;
        }

        self.scopes.entry(self.scope).or_default().adopt(rules)
    }

    pub fn take_wanted(&mut self) -> Vec<(usize, Url)> {
        let mut found = Vec::new();
        while let Some(index) = self.scopes.get_mut(&self.scope).and_then(|scope| scope.wanted.pop()) {
            found.extend(self.next_source(index).map(|url| (index, url)));
        }

        found
    }

    fn next_source(&mut self, index: usize) -> Option<Url> {
        loop {
            let font = self.scopes.get_mut(&self.scope)?.fonts.get_mut(index)?;
            let Some(source) = font.rule.sources.get(font.next_source).cloned() else {
                font.supply = Supply::Failed;
                return None;
            };

            font.next_source += 1;
            let name = match source {
                FontSource::Url(url) => return Some(url),
                FontSource::Local(name) => name,
            };
            let query = FontQuery { family: name.clone(), weight: font.rule.weights.0, italic: font.rule.italic, ch: None };
            let bytes = look_up(&query).filter(|source| accepts(&name, &source.found)).and_then(|source| source.map());
            if bytes.is_some_and(|bytes| self.settle(index, bytes.into())) {
                return None;
            }
        }
    }

    pub fn supply(&mut self, index: usize, bytes: Option<&[u8]>) -> Option<Url> {
        let data = bytes.and_then(webfonts::unpack);
        if data.is_some_and(|data| self.settle(index, data.into())) {
            return None;
        }

        self.next_source(index)
    }

    fn settle(&mut self, index: usize, data: Rc<[u8]>) -> bool {
        let scope = self.scope;
        let Some(font) = self.scopes.get_mut(&scope).and_then(|entry| entry.fonts.get_mut(index)) else {
            return false;
        };

        if web_shape(&data, 400).is_none() {
            return false;
        }

        font.supply = Supply::Ready(data.clone());
        for face in &mut self.faces {
            if let Some(web) = face.web.filter(|web| web.scope == scope && web.index == index) {
                face.shape = web_shape(&data, web.weight);
            }
        }

        true
    }

    pub fn is_loading(&self) -> bool {
        self.scopes.get(&self.scope).is_some_and(Scope::is_loading)
    }

    pub fn want_family(&mut self, family: &str, text: &str) {
        let Some(scope) = self.scopes.get_mut(&self.scope) else {
            return;
        };

        for index in 0..scope.fonts.len() {
            let rule = &scope.fonts[index].rule;
            if rule.family.eq_ignore_ascii_case(family) && text.chars().any(|ch| rule.holds(ch)) {
                scope.want(index);
            }
        }
    }

    fn lookup(&mut self) -> &mut Lookup {
        match self.scopes.get_mut(&self.scope) {
            Some(scope) => &mut scope.lookup,
            None => &mut self.shared,
        }
    }

    fn web_faces(&mut self, name: &str, weight: u16, italic: bool) -> Vec<FaceId> {
        let scope = self.scope;
        let Some(entry) = self.scopes.get(&scope) else {
            return Vec::new();
        };

        let found: Vec<Face> = entry
            .best(name, weight as f32, italic)
            .into_iter()
            .map(|index| {
                let font = &entry.fonts[index];
                let shape = match &font.supply {
                    Supply::Ready(data) => web_shape(data, weight),
                    _ => None,
                };

                Face {
                    shape,
                    web: Some(WebOrigin { scope, index, weight }),
                    fake_bold: weight >= 600 && font.rule.weights.1 < 550.0,
                    fake_italic: italic && !font.rule.italic,
                    ..Face::default()
                }
            })
            .collect();

        found.into_iter().map(|face| self.keep(face)).collect()
    }

    fn keep(&mut self, face: Face) -> FaceId {
        if let Some(id) = self.spare.pop() {
            self.faces[id as usize] = face;
            return id;
        }

        self.faces.push(face);

        (self.faces.len() - 1) as FaceId
    }

    fn shape_of(&self, face: FaceId) -> Option<&Shape> {
        self.faces.get(face as usize)?.shape.as_ref()
    }

    pub fn primary(&mut self, faces: &[FaceId]) -> FaceId {
        let first = faces.iter().copied().find(|face| self.covers(*face, ' '));

        first.or_else(|| faces.iter().copied().find(|face| self.shape_of(*face).is_some())).unwrap_or(0)
    }

    pub fn faces_for(&mut self, font: &StyleFont) -> Rc<[FaceId]> {
        let hash = font.hash;
        if let Some(faces) = self.lookup().by_hash.get(&hash) {
            return faces.clone();
        }

        let key = FamilyKey {
            names: family_names(font).into(),
            weight: font.font_weight.value() as u16,
            italic: font.font_style != style::values::computed::font::FontStyle::NORMAL,
        };
        let faces = self.faces_by_key(key);
        self.lookup().by_hash.insert(hash, faces.clone());

        faces
    }

    pub fn faces_named(&mut self, names: &str, weight: u16, italic: bool) -> Rc<[FaceId]> {
        self.faces_by_key(FamilyKey { names: names.into(), weight, italic })
    }

    fn faces_by_key(&mut self, key: FamilyKey) -> Rc<[FaceId]> {
        if let Some(faces) = self.lookup().families.get(&key) {
            return faces.clone();
        }

        let mut faces = Vec::new();
        for name in key.names.split('\n').chain(["Times New Roman"]) {
            let own = self.web_faces(name, key.weight, key.italic);
            if !own.is_empty() {
                faces.extend(own);
                continue;
            }

            let query = FontQuery { family: name.to_string(), weight: key.weight as f32, italic: key.italic, ch: None };
            let Some(found) = look_up(&query).filter(|source| accepts(name, &source.found)) else {
                continue;
            };

            let face = self.load(&found, &query);
            faces.extend(face.filter(|face| !faces.contains(face)));
        }

        if faces.is_empty() {
            let family = "sans-serif".to_string();
            let query = FontQuery { family, weight: key.weight as f32, italic: key.italic, ch: None };
            faces.extend(look_up(&query).and_then(|found| self.load(&found, &query)));
        }

        let faces: Rc<[FaceId]> = faces.into();
        self.lookup().families.insert(key, faces.clone());

        faces
    }

    pub fn primary_face(&mut self, font: &StyleFont) -> FaceId {
        let faces = self.faces_for(font);

        self.primary(&faces)
    }

    fn load(&mut self, source: &Source, query: &FontQuery) -> Option<FaceId> {
        let found = &source.found;
        let fake_bold = query.weight >= 600.0 && found.weight < 550.0 && found.variations.is_empty();
        let fake_italic = query.italic && !found.italic;
        let existing = self.faces.iter().position(|face| {
            face.path == found.path
                && face.index == found.index
                && face.fake_bold == fake_bold
                && face.fake_italic == fake_italic
                && found.variations.is_empty()
        });
        if let Some(index) = existing {
            return Some(index as FaceId);
        }

        let variations: Vec<_> = found.variations.iter().map(|(tag, value)| (tag.as_str(), *value)).collect();
        let shape = Shape::read(source.map()?, found.index, &variations, None)?;
        let face = Face { path: found.path.clone(), index: found.index, shape: Some(shape), web: None, fake_bold, fake_italic };

        Some(self.keep(face))
    }

    fn covers(&mut self, face: FaceId, ch: char) -> bool {
        let entry = &self.faces[face as usize];
        let has_glyph = entry.shape.as_ref().is_some_and(|shape| shape.covers(ch));
        let Some(web) = entry.web else {
            return has_glyph;
        };

        let Some(scope) = self.scopes.get_mut(&web.scope).filter(|scope| scope.fonts[web.index].rule.holds(ch)) else {
            return false;
        };

        scope.want(web.index);

        has_glyph
    }

    pub fn face_for_char(&mut self, faces: &[FaceId], ch: char, emoji: bool) -> FaceId {
        if !emoji
            && let Some(face) = faces.iter().copied().find(|face| self.covers(*face, ch)) {
                return face;
            }

        let known = self.fallback.get(&(ch, emoji)).copied();
        if known.is_some() || is_private(ch) {
            return known.flatten().unwrap_or_else(|| self.primary(faces));
        }

        let family = match emoji {
            true => "emoji",
            false => "sans-serif",
        };
        let query = FontQuery { family: family.to_string(), weight: 400.0, italic: false, ch: Some(ch) };
        let found = look_up(&query).filter(|source| source.found.has_char).and_then(|found| self.load(&found, &query));
        self.fallback.insert((ch, emoji), found);

        found.unwrap_or_else(|| self.primary(faces))
    }

    pub fn metrics(&mut self, face: FaceId, size: f32) -> Metrics {
        let key = (face, size.to_bits());
        if let Some(metrics) = self.metrics.get(&key) {
            return *metrics;
        }

        let Some(entry) = self.shape_of(face) else {
            return Metrics::default();
        };

        let location = LocationRef::new(&entry.coords);
        let raw = entry.font.metrics(Size::new(size), location);
        let widths = entry.font.glyph_metrics(Size::new(size), location);
        let zero = entry.font.charmap().map('0').and_then(|glyph| widths.advance_width(glyph));
        let underline = raw.underline.unwrap_or_default();
        let metrics = Metrics {
            ascent: raw.ascent.round(),
            descent: (-raw.descent).round(),
            line_gap: raw.leading.max(0.0).round(),
            x_height: raw.x_height.unwrap_or(size * 0.5),
            cap_height: raw.cap_height.unwrap_or(raw.ascent),
            zero_width: zero.unwrap_or(size * 0.5),
            underline_offset: -underline.offset,
            underline_size: underline.thickness.max(1.0),
        };
        self.metrics.insert(key, metrics);

        metrics
    }

    pub fn shape(&mut self, face: FaceId, size: f32, text: &str, rtl: bool, kerning: bool) -> Vec<Glyph> {
        let Some(entry) = self.shape_of(face) else {
            return Vec::new();
        };

        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        buffer.set_direction(match rtl {
            true => Direction::RightToLeft,
            false => Direction::LeftToRight,
        });

        let features = [Feature::new(Tag::new(b"liga"), 0, ..), Feature::new(Tag::new(b"clig"), 0, ..)];
        let enabled = match kerning {
            true => &features[..0],
            false => &features[..],
        };
        let shaper = ShaperFont::new(&entry.shaper);
        let plan = entry.plan_for(&buffer, enabled);
        if harfrust::shape(&shaper, &mut buffer, ShapeOptions::new().plan(Some(&plan)).features(enabled)).is_err() {
            return Vec::new();
        }

        let scale = size / entry.units;
        let to_step = |position: f32| (position * ADVANCE_STEPS).round() / ADVANCE_STEPS;
        let mut pen = 0f32;
        let to_offset = |value: i32| (value as f32 * scale * OFFSET_STEPS).round().clamp(-128.0, 127.0) as i8;

        buffer
            .glyph_infos()
            .iter()
            .zip(buffer.glyph_positions())
            .map(|(info, position)| {
                let mut glyph = Glyph {
                    id: info.glyph_id as u16,
                    cluster: info.cluster as u16,
                    advance: 0,
                    dx: to_offset(position.x_offset),
                    dy: to_offset(position.y_offset),
                };
                let next = pen + position.x_advance as f32 * scale;
                glyph.set_advance(to_step(next) - to_step(pen));
                pen = next;

                glyph
            })
            .collect()
    }

    pub fn glyph(&mut self, face: FaceId, size: f32, glyph: u16, x: f32) -> (GlyphImage, i32) {
        let whole = x.floor();
        let subpixel = ((x - whole) * SUBPIXEL_STEPS) as u8;
        let key = GlyphKey { face, glyph, size: (size * 32.0) as u16, subpixel };
        if let Some(image) = self.glyphs.get(&key) {
            return (image.clone(), whole as i32);
        }

        if self.glyph_bytes > GLYPH_CACHE_LIMIT {
            self.glyphs.clear();
            self.glyph_bytes = 0;
        }

        let image = self.draw_glyph(face, size, glyph, subpixel as f32 / SUBPIXEL_STEPS);
        self.glyph_bytes += 64 + image_bytes(&image);
        self.glyphs.insert(key, image.clone());

        (image, whole as i32)
    }

    pub fn picture_bounds(&mut self, face: FaceId, size: f32, glyph: u16, x: f32) -> Option<tiny_skia::Rect> {
        let (GlyphImage::Color(image), whole) = self.glyph(face, size, glyph, x) else {
            return None;
        };

        tiny_skia::Rect::from_xywh(whole as f32 + image.left, image.top, image.pixels.width() as f32, image.pixels.height() as f32)
    }

    fn draw_glyph(&mut self, face: FaceId, size: f32, glyph: u16, shift: f32) -> GlyphImage {
        let Some(face_entry) = self.faces.get(face as usize) else {
            return GlyphImage::Empty;
        };

        let Some(entry) = &face_entry.shape else {
            return GlyphImage::Empty;
        };

        let glyph_id = GlyphId::new(glyph as u32);
        if let Some(image) = color_glyph(&entry.font, size, glyph_id) {
            return GlyphImage::Color(Rc::new(image));
        }

        let outlines = entry.font.outline_glyphs();
        let Some(outline) = outlines.get(glyph_id) else {
            return GlyphImage::Empty;
        };

        let location = LocationRef::new(&entry.coords);
        let hinter = self.hinters.entry((face, (size * 32.0) as u16)).or_insert_with(|| {
            let options = HintingOptions {
                engine: Engine::Auto(None),
                target: Target::Smooth {
                    mode: SmoothMode::Light,
                    symmetric_rendering: true,
                    preserve_linear_metrics: true,
                },
            };

            HintingInstance::new(&outlines, Size::new(size), location, options).ok()
        });

        let mut pen = Pen { skew: 0.0, shift, ..Pen::default() };
        if face_entry.fake_italic {
            pen.skew = 0.2;
        }

        let hinted = hinter
            .as_ref()
            .is_some_and(|instance| outline.draw(DrawSettings::hinted(instance, false), &mut pen).is_ok());
        if !hinted {
            pen.segments.clear();
            if outline.draw(DrawSettings::unhinted(Size::new(size), location), &mut pen).is_err() {
                return GlyphImage::Empty;
            }
        }

        let Some(mask) = raster::rasterize(&pen.segments) else {
            return GlyphImage::Empty;
        };

        match face_entry.fake_bold {
            true => GlyphImage::Mask(Rc::new(embolden(mask, size))),
            false => GlyphImage::Mask(Rc::new(mask)),
        }
    }

    pub fn outline(&self, face: FaceId, size: f32, glyph: u16, x: f32, path: &mut tiny_skia::PathBuilder) -> bool {
        let Some((entry, shape)) = self.faces.get(face as usize).and_then(|entry| Some((entry, entry.shape.as_ref()?))) else {
            return false;
        };

        let Some(outline) = shape.font.outline_glyphs().get(GlyphId::new(glyph as u32)) else {
            return false;
        };

        let skew = match entry.fake_italic { true => 0.2, false => 0.0 };
        let settings = DrawSettings::unhinted(Size::new(size), LocationRef::new(&shape.coords));

        outline.draw(settings, &mut Tracer { path, skew, x }).is_ok()
    }

    pub fn trim(&mut self) {
        self.glyphs.clear();
        self.glyphs.shrink_to_fit();
        self.hinters.clear();
        self.glyph_bytes = 0;
    }
}

fn web_shape(data: &Rc<[u8]>, weight: u16) -> Option<Shape> {
    let bytes: &'static [u8] = unsafe { std::mem::transmute::<&[u8], &'static [u8]>(data) };

    Shape::read(bytes, 0, &[("wght", weight as f32)], Some(data.clone()))
}

fn image_bytes(image: &GlyphImage) -> usize {
    match image {
        GlyphImage::Empty => 0,
        GlyphImage::Mask(mask) => mask.data.len(),
        GlyphImage::Color(color) => color.pixels.data().len(),
    }
}

fn embolden(mask: Mask, size: f32) -> Mask {
    let extra = (size / 24.0).ceil().max(1.0) as usize;
    let width = mask.width as usize + extra;
    let mut data = vec![0u8; width * mask.height as usize];
    for (row, line) in mask.data.chunks_exact(mask.width as usize).enumerate() {
        for (column, value) in line.iter().enumerate() {
            let start = row * width + column;
            for cell in &mut data[start..=start + extra] {
                *cell = (*cell).max(*value);
            }
        }
    }

    Mask { width: width as u32, data: data.into(), ..mask }
}

fn color_glyph(font: &FontRef, size: f32, glyph: GlyphId) -> Option<ColorImage> {
    let strikes = BitmapStrikes::new(font);
    if strikes.is_empty() {
        return None;
    }

    let bitmap = strikes.glyph_for_size(Size::new(size), glyph)?;
    let BitmapData::Png(bytes) = bitmap.data else {
        return None;
    };

    let decoded = tiny_skia::Pixmap::decode_png(bytes).ok()?;
    let ratio = size / bitmap.ppem_y;
    let unit = size / font.head().map_or(1000.0, |head| head.units_per_em() as f32);
    let above = match bitmap.placement_origin {
        Origin::TopLeft => 0.0,
        Origin::BottomLeft => bitmap.height as f32,
    };
    let top = bitmap.bearing_y * unit + (bitmap.inner_bearing_y + above) * ratio;
    let left = bitmap.bearing_x * unit + bitmap.inner_bearing_x * ratio;
    let width = decoded.width() as f32 * ratio;
    let height = decoded.height() as f32 * ratio;
    let pixels = crate::canvas::resample(decoded.as_ref(), width.ceil().max(1.0) as u32, height.ceil().max(1.0) as u32)?;

    Some(ColorImage { left, top: -top, pixels })
}

#[derive(Default)]
struct Pen {
    segments: Vec<Segment>,
    start: Point,
    current: Point,
    skew: f32,
    shift: f32,
}

impl Pen {
    fn map(&self, x: f32, y: f32) -> Point {
        (x + y * self.skew + self.shift, -y)
    }

    fn advance(&mut self, segment: Segment, end: Point) {
        self.segments.push(segment);
        self.current = end;
    }
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.start = self.map(x, y);
        self.current = self.start;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let end = self.map(x, y);
        self.advance(Segment::Line(self.current, end), end);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let control = self.map(cx, cy);
        let end = self.map(x, y);
        self.advance(Segment::Quad(self.current, control, end), end);
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let first = self.map(ax, ay);
        let second = self.map(bx, by);
        let end = self.map(x, y);
        self.advance(Segment::Cubic(self.current, first, second, end), end);
    }

    fn close(&mut self) {
        if self.current != self.start {
            self.segments.push(Segment::Line(self.current, self.start));
            self.current = self.start;
        }
    }
}

struct Tracer<'a> {
    path: &'a mut tiny_skia::PathBuilder,
    skew: f32,
    x: f32,
}

impl Tracer<'_> {
    fn map(&self, x: f32, y: f32) -> Point {
        (self.x + x + y * self.skew, -y)
    }
}

impl OutlinePen for Tracer<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        let at = self.map(x, y);
        self.path.move_to(at.0, at.1);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let at = self.map(x, y);
        self.path.line_to(at.0, at.1);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let (control, at) = (self.map(cx, cy), self.map(x, y));
        self.path.quad_to(control.0, control.1, at.0, at.1);
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let (first, second, at) = (self.map(ax, ay), self.map(bx, by), self.map(x, y));
        self.path.cubic_to(first.0, first.1, second.0, second.1, at.0, at.1);
    }

    fn close(&mut self) {
        self.path.close();
    }
}

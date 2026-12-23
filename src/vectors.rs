use std::collections::HashMap;
use std::fmt::Write;

use ::style::properties::ComputedValues;
use ::style::servo_arc::Arc;
use tiny_skia::{PathBuilder, PathSegment};
use url::Url;

use crate::dom::{Dom, Element, NodeData, NodeId, ROOT, escape_into};
use crate::drawing::{Font, spread_text};
use crate::fonts;
use crate::images::Natural;
use crate::messages::Purpose;
use crate::page::Page;
use crate::style;

pub const INLINE_HEAD: &str = "<svg data-inline=\"\"";
const MOST_USES: usize = 200;
const PAINT: [(&str, &str); 13] = [
    ("fill", "rgb(0, 0, 0)"),
    ("fill-opacity", "1"),
    ("fill-rule", "nonzero"),
    ("clip-rule", "nonzero"),
    ("stroke", "none"),
    ("stroke-opacity", "1"),
    ("stroke-width", "1px"),
    ("stroke-linecap", "butt"),
    ("stroke-linejoin", "miter"),
    ("stroke-dasharray", "none"),
    ("stroke-dashoffset", "0px"),
    ("stroke-miterlimit", "4"),
    ("color", "rgb(0, 0, 0)"),
];
const PRESENTATION: [&str; 25] = [
    "fill",
    "fill-opacity",
    "fill-rule",
    "clip-rule",
    "stroke",
    "stroke-opacity",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-miterlimit",
    "color",
    "opacity",
    "stop-color",
    "stop-opacity",
    "flood-color",
    "flood-opacity",
    "display",
    "visibility",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "letter-spacing",
];

pub fn presentation_css(element: &Element) -> String {
    let mut css = String::new();
    for name in PRESENTATION {
        let Some(value) = element.attr(name) else {
            continue;
        };

        let is_bare = matches!(name, "font-size" | "letter-spacing") && value.trim().parse::<f32>().is_ok();
        let unit = match is_bare { true => "px", false => "" };
        let _ = write!(css, "{name}:{}{unit};", value.trim());
    }

    css
}

#[derive(Default)]
pub struct Sprites(HashMap<String, Option<Dom>>);

struct Writer<'a> {
    dom: &'a Dom,
    out: String,
    uses: Vec<String>,
}

fn is_plain_name(name: &str) -> bool {
    let mut chars = name.chars();

    chars.next().is_some_and(|first| first.is_ascii_alphabetic()) && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
}

fn local_links(value: &str) -> String {
    let Some((before, rest)) = value.split_once("url(") else {
        return value.to_string();
    };

    let (address, after) = rest.split_once(')').unwrap_or((rest, ""));
    let address = address.trim_matches(['"', '\'']);

    match address.rsplit_once('#') {
        Some((_, name)) => format!("{before}url(#{name}){after}"),
        None => value.to_string(),
    }
}

fn plain_transform(value: &str) -> Option<String> {
    let is_plain = value != "none" && !value.is_empty() && !value.contains('%') && !value.contains("3d");

    is_plain.then(|| value.replace("px", "").replace("deg", ""))
}

impl Writer<'_> {
    fn paint(&mut self, style: &ComputedValues, parent: Option<&ComputedValues>) {
        let shares = |same: bool| parent.is_some() && same;
        let same_paint = shares(parent.is_some_and(|parent| std::ptr::eq(parent.get_inherited_svg(), style.get_inherited_svg())));
        let same_text = shares(parent.is_some_and(|parent| std::ptr::eq(parent.get_inherited_text(), style.get_inherited_text())));
        for (name, usual) in PAINT {
            let is_known = match name == "color" { true => same_text, false => same_paint };
            if is_known {
                continue;
            }

            let value = style::computed_text(style, name);
            let is_inherited = parent.map_or(value == usual, |parent| style::computed_text(parent, name) == value);
            if !is_inherited && !value.is_empty() {
                let _ = write!(self.out, "{name}:{};", local_links(&value).replace('"', "'"));
            }
        }
    }

    fn alone(&mut self, element: &Element, style: &ComputedValues) {
        let is_stop = element.tag() == "stop";
        for (name, usual, is_wanted) in [("opacity", "1", true), ("stop-color", "", is_stop), ("stop-opacity", "1", is_stop)] {
            let value = match is_wanted { true => style::computed_text(style, name), false => String::new() };
            if !value.is_empty() && value != usual {
                let _ = write!(self.out, "{name}:{value};");
            }
        }

        if style.get_box().display.is_none() {
            self.out.push_str("display:none;");
        }

        let visibility = style::computed_text(style, "visibility");
        if visibility != "visible" {
            let _ = write!(self.out, "visibility:{visibility};");
        }
    }

    fn attributes(&mut self, element: &Element, is_styled: bool, is_root: bool) {
        let has_moved = is_styled && !is_root;
        for attr in &element.attrs {
            let name = match &*attr.name {
                "xlink:href" => "href",
                name => name,
            };
            let is_replaced = is_styled && (name == "class" || name == "style" || PRESENTATION.contains(&name));
            let is_size = is_root && matches!(name, "width" | "height" | "x" | "y" | "data-inline" | "transform");
            if !is_plain_name(name) || is_replaced || is_size || name == "xmlns" || name.starts_with("on") {
                continue;
            }

            if name == "href" && element.tag() == "use" {
                self.uses.push(attr.value.trim().to_string());
                let target = attr.value.rsplit_once('#').map_or("", |(_, name)| name);
                let _ = write!(self.out, " href=\"#{target}\"");
                continue;
            }

            let _ = write!(self.out, " {name}=\"");
            escape_into(&attr.value, true, &mut self.out);
            self.out.push('"');
        }

        let style = style::computed(element).filter(|_| has_moved);
        if let Some(moved) = style.and_then(|style| plain_transform(&style::computed_text(&style, "transform"))) {
            let _ = write!(self.out, " transform=\"{moved}\"");
        }
    }

    fn node(&mut self, node: NodeId, parent: Option<&Arc<ComputedValues>>) {
        let element = match &self.dom.node(node).data {
            NodeData::Element(element) => element,
            NodeData::Text(text) => {
                escape_into(text, false, &mut self.out);
                return;
            }
            _ => return,
        };

        let tag = element.tag();
        if matches!(tag, "script" | "foreignObject" | "title" | "desc" | "metadata") {
            return;
        }

        let style = style::computed(element);
        if tag == "text" && style.is_some() {
            self.text(node, element);
            return;
        }

        let is_root = self.out.is_empty();
        match is_root {
            true => self.out.push_str(INLINE_HEAD),
            false => self.out.push_str(&format!("<{tag}")),
        }

        if is_root {
            self.out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }

        self.attributes(element, style.is_some(), is_root);
        if let Some(style) = &style {
            self.out.push_str(" style=\"");
            self.paint(style, parent.map(|parent| &**parent));
            if !is_root {
                self.alone(element, style);
            }

            self.out.push('"');
        }

        self.out.push('>');
        for child in self.dom.children(node) {
            self.node(child, style.as_ref().or(parent));
        }

        if !is_root {
            let _ = write!(self.out, "</{tag}>");
        }
    }

    fn text(&mut self, node: NodeId, element: &Element) {
        let mut pen = TextPen { x: 0.0, y: 0.0, chunks: Vec::new() };
        pen.walk(self.dom, node, element);
        let transform = element.attr("transform").unwrap_or("");
        self.out.push_str("<g transform=\"");
        escape_into(transform, true, &mut self.out);
        self.out.push_str("\">");
        for chunk in pen.chunks {
            let shift = match chunk.anchor {
                Anchor::Start => 0.0,
                Anchor::Middle => -chunk.width / 2.0,
                Anchor::End => -chunk.width,
            };
            for run in chunk.runs {
                let _ = write!(self.out, "<path transform=\"translate({} {})\" style=\"", run.x + shift, run.y);
                self.paint(&run.style, None);
                let _ = write!(self.out, "opacity:{}\" d=\"{}\"/>", style::computed_text(&run.style, "opacity"), run.outline);
            }
        }

        self.out.push_str("</g>");
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Anchor {
    Start,
    Middle,
    End,
}

struct TextRun {
    x: f32,
    y: f32,
    outline: String,
    style: Arc<ComputedValues>,
}

struct TextChunk {
    anchor: Anchor,
    width: f32,
    runs: Vec<TextRun>,
}

struct TextPen {
    x: f32,
    y: f32,
    chunks: Vec<TextChunk>,
}

fn first_length(value: &str, size: f32) -> Option<f32> {
    let first = value.split([' ', ',']).find(|part| !part.is_empty())?;
    if let Some(ems) = first.strip_suffix("em") {
        return ems.parse::<f32>().ok().map(|ems| ems * size);
    }

    first.trim_end_matches("px").parse().ok()
}

fn anchor_of(dom: &Dom, node: NodeId) -> Anchor {
    let declared = |node: NodeId| {
        let element = dom.element(node)?;
        let inline = element.attr("style").and_then(|css| css.split_once("text-anchor:")).map(|(_, rest)| rest.split(';').next().unwrap_or("").trim());

        inline.or_else(|| element.attr("text-anchor"))
    };

    match dom.ancestors(node).find_map(declared) {
        Some("middle") => Anchor::Middle,
        Some("end") => Anchor::End,
        _ => Anchor::Start,
    }
}

impl TextPen {
    fn walk(&mut self, dom: &Dom, node: NodeId, element: &Element) {
        let Some(style) = style::computed(element).filter(|style| !style.get_box().display.is_none()) else {
            return;
        };

        let size = style.get_font().font_size.computed_size().px();
        let at = |name: &str| element.attr(name).and_then(|value| first_length(value, size));
        let (x, y) = (at("x"), at("y"));
        self.x = x.unwrap_or(self.x) + at("dx").unwrap_or(0.0);
        self.y = y.unwrap_or(self.y) + at("dy").unwrap_or(0.0);
        if x.is_some() || y.is_some() || self.chunks.is_empty() {
            self.chunks.push(TextChunk { anchor: anchor_of(dom, node), width: 0.0, runs: Vec::new() });
        }

        for child in dom.children(node) {
            if let Some(text) = dom.node(child).text() {
                self.write(text, size, &style);
            }

            if let Some(inner) = dom.element(child).filter(|inner| matches!(inner.tag(), "tspan" | "a" | "textPath")) {
                self.walk(dom, child, inner);
            }
        }
    }

    fn write(&mut self, text: &str, size: f32, style: &Arc<ComputedValues>) {
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() {
            return;
        }

        let has_gap = text.starts_with(char::is_whitespace) && self.chunks.last().is_some_and(|chunk| !chunk.runs.is_empty());
        let spaced = format!("{}{words}{}", match has_gap { true => " ", false => "" }, match text.ends_with(char::is_whitespace) { true => " ", false => "" });
        let faces = fonts::with(|fonts| fonts.faces_for(style.get_font()));
        let (pieces, width) = spread_text(&spaced, &Font { faces, size }, 0.0);
        let mut path = PathBuilder::new();
        fonts::with(|fonts| {
            for piece in &pieces {
                fonts.outline(piece.face, size, piece.glyph, piece.x, &mut path);
            }
        });
        let outline = path.finish().map_or(String::new(), |path| outline_text(&path));
        let run = TextRun { x: self.x, y: self.y, outline, style: style.clone() };
        self.x += width;
        if let Some(chunk) = self.chunks.last_mut() {
            chunk.width += width;
            chunk.runs.push(run);
        }
    }
}

fn outline_text(path: &tiny_skia::Path) -> String {
    let mut out = String::new();
    for segment in path.segments() {
        let _ = match segment {
            PathSegment::MoveTo(to) => write!(out, "M{:.2} {:.2}", to.x, to.y),
            PathSegment::LineTo(to) => write!(out, "L{:.2} {:.2}", to.x, to.y),
            PathSegment::QuadTo(by, to) => write!(out, "Q{:.2} {:.2} {:.2} {:.2}", by.x, by.y, to.x, to.y),
            PathSegment::CubicTo(a, b, to) => {
                write!(out, "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2}", a.x, a.y, b.x, b.y, to.x, to.y)
            }
            PathSegment::Close => write!(out, "Z"),
        };
    }

    out
}

impl Page {
    pub(crate) fn supply_vectors(&mut self) {
        let vectors: Vec<_> = self.dom.whole(ROOT).into_iter().filter(|node| self.is_outer_svg(*node)).collect();
        for node in vectors {
            let Some(element) = self.dom.element(node) else {
                continue;
            };

            let natural = Natural::of_svg(element.attr("width"), element.attr("height"), element.attr("viewBox"));
            let markup = self.vector_markup(node);
            self.images.supply_svg(&format!("inline-svg:{}", node.raw()), markup, Some(natural));
        }
    }

    fn is_outer_svg(&self, node: NodeId) -> bool {
        let entry = self.dom.node(node);
        let is_shown = entry.element().and_then(style::computed).is_some_and(|style| !style.get_box().display.is_none());

        entry.tag() == "svg" && is_shown && entry.parent.is_some_and(|parent| self.dom.element(parent).is_none_or(|parent| parent.is_html()))
    }

    fn vector_markup(&mut self, node: NodeId) -> String {
        let mut writer = Writer { dom: &self.dom, out: String::new(), uses: Vec::new() };
        writer.node(node, None);
        let Writer { mut out, uses: mut waiting, .. } = writer;
        let mut done: Vec<String> = Vec::new();
        let mut missing = Vec::new();
        while let Some(address) = waiting.pop().filter(|_| done.len() < MOST_USES) {
            let (file, name) = address.split_once('#').unwrap_or((&address, ""));
            if done.iter().any(|known| *known == address) {
                continue;
            }

            let found = match file.is_empty() {
                true => self.dom.by_id_near(node, name).filter(|target| !self.dom.is_ancestor(node, *target)).map(|target| (&self.dom, target)),
                false => {
                    let sheet = self.base.join(file).ok().map(|url| (self.sprites.0.get(url.as_str()), url));
                    match sheet {
                        Some((Some(Some(sprites)), _)) => sprites.by_id(name).map(|target| (sprites, target)),
                        Some((None, url)) => {
                            missing.push(url);
                            None
                        }
                        _ => None,
                    }
                }
            };
            if let Some((dom, target)) = found {
                let mut extra = Writer { dom, out: " ".to_string(), uses: Vec::new() };
                extra.node(target, None);
                let is_local = file.is_empty();
                let inner = extra.uses.into_iter().map(|inner| match is_local || !inner.starts_with('#') { true => inner, false => format!("{file}{inner}") });
                waiting.extend(inner);
                let _ = write!(out, "<defs>{}</defs>", extra.out);
            }

            done.push(address);
        }

        out.push_str("</svg>");
        for url in missing {
            self.fetch_sprites(url);
        }

        out
    }

    fn fetch_sprites(&mut self, url: Url) {
        if self.sprites.0.contains_key(url.as_str()) {
            return;
        }

        self.sprites.0.insert(url.to_string(), None);
        self.fetch(Purpose::Sprites(url.to_string()), url);
    }

    pub(crate) fn sprites_arrived(&mut self, address: String, markup: &str) {
        self.sprites.0.insert(address, Some(Dom::parse(markup)));
        self.vectors_stale = true;
    }
}

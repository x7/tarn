use std::collections::HashMap;
use std::sync::Arc;

use url::Url;

use crate::host::{Host, Owner, Process, may_open};
use crate::messages::{Action, FrameNews, FrameOrder, FrameSource, Framing, FromPage, Input, KeyPress, Opening, Parcel, SPARE_IDS, ToPage};
use crate::net::{Fence, Mode, Request, Response, same_site};
use crate::page::can_show;
use crate::pages;
use crate::remote::RemotePage;
use crate::storage::Storage;
use crate::style::Viewport;

pub const MOST_EMBEDS: usize = 16;
pub const MOST_DEPTH: u8 = 3;

pub struct Keeper<'a> {
    pub host: &'a mut Host,
    pub next: &'a mut u64,
    pub storage: Option<&'a mut Storage>,
    pub limit: usize,
}

pub enum Echo {
    Act { page: u64, owner: Url, action: Action },
    Copied(String),
    Unhandled(KeyPress),
    Top { data: Parcel, target: String, origin: String },
}

#[derive(Default)]
pub struct Embed {
    pub page: Option<RemotePage>,
    pending: Option<u64>,
    name: String,
    sandbox: Option<String>,
    may_fill: bool,
    size: (f32, f32),
    is_shown: bool,
    is_loaded: bool,
    screen: Option<u64>,
    referrer: String,
}

impl Embed {
    fn allows(&self, word: &str) -> bool {
        self.sandbox.as_ref().is_none_or(|rules| rules.split_whitespace().any(|rule| rule.eq_ignore_ascii_case(word)))
    }

    fn fit(&mut self, scale: f32, dark: bool) {
        let (width, height) = self.size;
        let Some(page) = &mut self.page else {
            return;
        };

        if width >= 1.0 && height >= 1.0 {
            page.fit(Viewport { width, height, scale, dark });
        }

        if !self.is_shown {
            page.hide();
            return;
        }

        page.show((width * scale).round() as usize, (height * scale).round() as usize);
    }
}

fn opaque() -> Url {
    Url::parse("about:frame").expect("a fixed address")
}

fn origin_of(url: &Url) -> String {
    url.origin().ascii_serialization()
}

fn accepts(origin: &str, target: &str, sender: &str) -> bool {
    match target {
        "*" => true,
        "/" => origin == sender && origin != "null",
        _ => Url::parse(target).is_ok_and(|target| origin_of(&target) == origin),
    }
}

fn matches_ancestor(rule: &str, parent: &Url, own: &Url) -> bool {
    let rule = rule.trim();
    if rule == "*" {
        return true;
    }

    if rule.eq_ignore_ascii_case("'self'") {
        return parent.origin() == own.origin();
    }

    if let Some(scheme) = rule.strip_suffix(':') {
        return parent.scheme() == scheme;
    }

    let (scheme, place) = rule.split_once("://").map_or((None, rule), |(scheme, place)| (Some(scheme), place));
    let host = place.split(['/', ':']).next().unwrap_or("");
    let shown = parent.host_str().unwrap_or("");
    let is_host = match host.strip_prefix("*.") {
        Some(rest) => shown.strip_suffix(rest).is_some_and(|front| front.ends_with('.')),
        None => shown == host,
    };

    is_host && scheme.is_none_or(|scheme| scheme == parent.scheme() || scheme == "http" && parent.scheme() == "https")
}

fn may_embed(parent: &Url, response: &Response) -> bool {
    let policies = response.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("content-security-policy"));
    let rules = policies.flat_map(|(_, value)| value.split([';', ','])).find_map(|rule| rule.trim().strip_prefix("frame-ancestors"));
    if let Some(rules) = rules {
        return rules.split_whitespace().any(|rule| matches_ancestor(rule, parent, &response.url));
    }

    match response.header("x-frame-options").map(|value| value.trim().to_ascii_lowercase()).as_deref() {
        Some("deny") => false,
        Some("sameorigin") => parent.origin() == response.url.origin(),
        _ => true,
    }
}

impl RemotePage {
    fn origin(&self) -> String {
        let owner = self.process.page_url(self.id).filter(|_| !self.is_opaque);

        owner.map_or("null".to_string(), |url| origin_of(&url))
    }

    pub fn embedded(&self) -> impl Iterator<Item = &RemotePage> {
        self.embeds.values().filter_map(|embed| embed.page.as_ref())
    }

    pub fn embedded_mut(&mut self) -> impl Iterator<Item = &mut RemotePage> {
        self.embeds.values_mut().filter_map(|embed| embed.page.as_mut())
    }

    pub fn memory(&self) -> usize {
        self.status.memory + self.embedded().map(RemotePage::memory).sum::<usize>()
    }

    pub fn front(&self) -> &RemotePage {
        let over = self.status.over.and_then(|frame| self.embeds.get(&frame)?.page.as_ref());

        over.map_or(self, RemotePage::front)
    }

    pub fn is_editing(&self) -> bool {
        let inside = self.status.inside.and_then(|frame| self.embeds.get(&frame)?.page.as_ref());

        inside.map_or(self.status.editing, RemotePage::is_editing)
    }

    pub fn page_by_id(&self, id: u64) -> Option<&RemotePage> {
        if self.id == id {
            return Some(self);
        }

        self.embedded().find_map(|page| page.page_by_id(id))
    }

    fn holder_of(&mut self, fits: &dyn Fn(&Embed) -> bool) -> Option<(&mut RemotePage, u32)> {
        let found = self.embeds.iter().find(|(_, embed)| fits(embed)).map(|(frame, _)| *frame);
        if let Some(frame) = found {
            return Some((self, frame));
        }

        self.embedded_mut().find_map(|page| page.holder_of(fits))
    }

    pub fn holds(&mut self, id: u64, process: u64) -> bool {
        self.holder_of(&|embed| embed.page.as_ref().is_some_and(|page| page.id == id && page.process.id == process)).is_some()
    }

    pub fn lose(&mut self, process: u64) {
        for embed in self.embeds.values_mut() {
            embed.page.take_if(|page| page.process.id == process);
        }

        self.embedded_mut().for_each(|page| page.lose(process));
    }

    pub fn embed_said(&mut self, id: u64, message: FromPage, keeper: &mut Keeper) -> Option<Echo> {
        let (holder, frame) = self.holder_of(&|embed| embed.page.as_ref().is_some_and(|page| page.id == id))?;
        let echo = holder.hear(frame, message, keeper);
        let Some(Echo::Top { data, target, origin }) = echo else {
            return echo;
        };

        if accepts(&self.origin(), &target, &origin) {
            self.process.send(ToPage::Frame { page: self.id, frame: 0, news: FrameNews::Post { data, origin } });
        }

        None
    }

    fn news(&self, frame: u32, news: FrameNews) {
        self.process.send(ToPage::Frame { page: self.id, frame, news });
    }

    fn hear(&mut self, frame: u32, message: FromPage, keeper: &mut Keeper) -> Option<Echo> {
        let own = self.origin();
        let embed = self.embeds.get_mut(&frame)?;
        let page = embed.page.as_mut()?;
        let owner = page.url.clone();
        let origin = page.origin();
        match message {
            FromPage::Status { status, .. } => {
                page.update(*status);
                let has_loaded = page.status.ready && !page.status.loading && !embed.is_loaded;
                if has_loaded {
                    embed.is_loaded = true;
                    self.news(frame, FrameNews::Loaded);
                }
            }
            FromPage::Painted { width, height, .. } => {
                page.painted(width, height);
                self.show_embed(frame);
            }
            FromPage::Frame { frame, order, .. } => page.direct(frame, order, keeper),
            FromPage::Overscroll { dx, dy, .. } => self.news(frame, FrameNews::Overscroll { dx, dy }),
            FromPage::Fullscreen { on, .. } if embed.may_fill || !on => self.news(frame, FrameNews::Fullscreen(on)),
            FromPage::Post { to_top: true, data, target, .. } if self.depth > 0 => return Some(Echo::Top { data, target, origin }),
            FromPage::Post { data, target, .. } if accepts(&own, &target, &origin) => {
                self.news(frame, FrameNews::Post { data, origin });
            }
            FromPage::Store { session: false, change, .. } if !page.is_foreign => {
                if let Some(storage) = &mut keeper.storage {
                    storage.change(&owner, change);
                }
            }
            FromPage::Copied { text, .. } => return Some(Echo::Copied(text)),
            FromPage::Unhandled { key, .. } => return Some(Echo::Unhandled(key)),
            FromPage::Act { page, action } => return self.act_for(frame, page, owner, action, keeper),
            _ => {}
        }

        None
    }

    fn act_for(&mut self, frame: u32, page: u64, owner: Url, action: Action, keeper: &mut Keeper) -> Option<Echo> {
        let embed = self.embeds.get_mut(&frame)?;
        match action {
            Action::Navigate { request, new_tab: false, up: false, .. } => {
                if may_open(&owner, &request.url) {
                    self.load_embed(frame, Request { owner: Some(owner), mode: Mode::Embed, ..request }, keeper);
                }

                None
            }
            Action::Navigate { up: true, .. } if !embed.allows("allow-top-navigation") && !embed.allows("allow-top-navigation-by-user-activation") => None,
            Action::Navigate { new_tab: true, .. } if !embed.allows("allow-popups") => None,
            Action::Navigate { .. } | Action::Choose { .. } | Action::Explain { .. } => Some(Echo::Act { page, owner, action }),
            _ => None,
        }
    }

    fn show_embed(&mut self, frame: u32) {
        let Some(embed) = self.embeds.get_mut(&frame) else {
            return;
        };

        let Some(picture) = embed.page.as_ref().and_then(RemotePage::picture) else {
            return;
        };

        let news = |news| ToPage::Frame { page: self.id, frame, news };
        if embed.screen != Some(picture.serial) {
            let Ok(file) = picture.file.try_clone() else {
                return;
            };

            embed.screen = Some(picture.serial);
            self.process.send_with(news(FrameNews::Screen { width: picture.surface.width, height: picture.surface.height }), vec![file]);
        }

        self.process.send(news(FrameNews::Painted));
    }

    pub fn direct(&mut self, frame: u32, order: FrameOrder, keeper: &mut Keeper) {
        let (scale, dark) = (self.viewport.scale, self.viewport.dark);
        match order {
            FrameOrder::Open { source, name, sandbox, may_fill } => {
                if self.depth >= MOST_DEPTH || !self.embeds.contains_key(&frame) && self.embeds.len() >= MOST_EMBEDS {
                    return;
                }

                let embed = self.embeds.entry(frame).or_default();
                (embed.name, embed.sandbox, embed.may_fill) = (name, sandbox, may_fill);
                match source {
                    FrameSource::Address(given) => {
                        let request = Request { owner: Some(self.url.clone()), mode: Mode::Embed, ..given };
                        self.load_embed(frame, request, keeper);
                    }
                    FrameSource::Document(response) => self.open_embed(frame, response, keeper),
                }
            }
            FrameOrder::Adopt { page, name, may_fill } => self.adopt_embed(frame, page, name, may_fill),
            FrameOrder::Fit { width, height, is_shown } => {
                if let Some(embed) = self.embeds.get_mut(&frame) {
                    embed.size = (width.clamp(1.0, 8000.0), height.clamp(1.0, 8000.0));
                    embed.is_shown = is_shown;
                    embed.fit(scale, dark);
                }
            }
            FrameOrder::Close => drop(self.embeds.remove(&frame)),
            FrameOrder::Input(input) => self.pass(frame, input),
            FrameOrder::Post { data, target } => self.post_down(frame, data, &target),
        }
    }

    fn adopt_embed(&mut self, frame: u32, id: u64, name: String, may_fill: bool) {
        let is_full = !self.embeds.contains_key(&frame) && self.embeds.len() >= MOST_EMBEDS;
        if self.depth >= MOST_DEPTH || is_full || self.is_opaque {
            self.process.release(id);
            return;
        }

        let mut page = RemotePage::known(id, self.process.clone(), opaque(), self.viewport);
        (page.is_foreign, page.depth, page.top) = (self.is_foreign, self.depth + 1, self.top.clone());
        let embed = self.embeds.entry(frame).or_default();
        *embed = Embed { page: Some(page), name, may_fill, is_loaded: true, size: embed.size, ..Embed::default() };
    }

    fn pass(&self, frame: u32, input: Input) {
        if let Some(page) = self.embeds.get(&frame).and_then(|embed| embed.page.as_ref()) {
            page.input(input);
        }
    }

    fn post_down(&self, frame: u32, data: Parcel, target: &str) {
        let Some(page) = self.embeds.get(&frame).and_then(|embed| embed.page.as_ref()) else {
            return;
        };

        let origin = self.origin();
        if accepts(&page.origin(), target, &origin) {
            page.process.send(ToPage::Post { page: page.id, data, origin });
        }
    }

    fn load_embed(&mut self, frame: u32, request: Request, keeper: &mut Keeper) {
        let from = self.url.clone();
        let is_open_line = from.scheme() == "https" && request.url.scheme() == "http";
        let Some(embed) = self.embeds.get_mut(&frame).filter(|_| may_open(&from, &request.url) && !is_open_line) else {
            self.news(frame, FrameNews::Loaded);
            return;
        };

        *keeper.next += SPARE_IDS;
        embed.pending = Some(*keeper.next);
        embed.referrer = request.referrer();
        let skips_service = !embed.allows("allow-same-origin");
        keeper.host.fetch_document(*keeper.next, Request { private: self.is_foreign || request.private, skips_service, ..request });
    }

    pub fn awaiting(&mut self, id: u64) -> Option<(&mut RemotePage, u32)> {
        self.holder_of(&|embed| embed.pending == Some(id))
    }

    pub fn embed_arrived(&mut self, frame: u32, result: Result<Response, String>, keeper: &mut Keeper) {
        if let Ok(response) = result {
            self.open_embed(frame, response, keeper);
            return;
        }

        self.news(frame, FrameNews::Loaded);
    }

    fn process_for(&self, response: &Response, is_opaque: bool, id: u64, keeper: &mut Keeper) -> Option<Arc<Process>> {
        if response.url.scheme() == "about" && !is_opaque {
            return Some(self.process.clone());
        }

        let own = opaque();
        let site = match is_opaque { true => &own, false => &response.url };

        keeper.host.process_for(site, id).ok()
    }

    fn open_embed(&mut self, frame: u32, mut response: Response, keeper: &mut Keeper) {
        let (scale, dark) = (self.viewport.scale, self.viewport.dark);
        let Some(embed) = self.embeds.get_mut(&frame) else {
            return;
        };

        embed.pending = None;
        if !can_show(&response.content_type) {
            self.news(frame, FrameNews::Loaded);
            return;
        }

        if !may_embed(&self.url, &response) {
            response = pages::not_shown(&response.url);
        }

        let is_inner = response.url.scheme() == "about";
        let is_web = matches!(response.url.scheme(), "http" | "https" | "file");
        let is_opaque = !embed.allows("allow-same-origin") || !is_inner && !is_web || is_inner && self.is_opaque;
        let is_foreign = self.is_foreign || is_opaque || !is_inner && !same_site(&self.top, &response.url);
        let (may_script, may_fill, name) = (embed.allows("allow-scripts"), embed.may_fill, embed.name.clone());
        *keeper.next += SPARE_IDS;
        let id = *keeper.next;
        let Some(process) = self.process_for(&response, is_opaque, id, keeper) else {
            return;
        };

        let owner = match (is_opaque, is_inner) {
            (true, _) => opaque(),
            (false, true) => self.process.page_url(self.id).unwrap_or_else(opaque),
            (false, false) => response.url.clone(),
        };
        let is_linked = Arc::ptr_eq(&process, &self.process) && !is_opaque && owner.scheme() != "file";
        let stored = keeper.storage.as_mut().filter(|_| !is_foreign).map_or(Vec::new(), |storage| storage.read(&owner));
        let base = match is_inner { true => self.url.clone(), false => response.url.clone() };
        let Some(embed) = self.embeds.get_mut(&frame) else {
            return;
        };

        let opening = Opening {
            viewport: Viewport { width: embed.size.0.max(1.0), height: embed.size.1.max(1.0), scale, dark },
            scroll: (0.0, 0.0),
            visited: Vec::new(),
            image_limit: keeper.limit / 4,
            stored,
            session: Vec::new(),
            place: 0,
            referrer: match is_inner { true => self.url.to_string(), false => std::mem::take(&mut embed.referrer) },
            framing: Some(Framing { name, base, may_script, is_foreign, may_fill, depth: self.depth + 1, holder: is_linked.then_some((self.id, frame)) }),
            service: String::new(),
            response,
        };
        let mut page = RemotePage::open_for(id, process, opening, Owner { url: owner, is_foreign, fence: Fence::None, controller: None, is_framed: true });
        (page.is_opaque, page.is_foreign, page.depth, page.top) = (is_opaque, is_foreign, self.depth + 1, self.top.clone());
        if !embed.is_shown {
            page.process.send(ToPage::Hide { page: id });
        }

        embed.is_loaded = false;
        embed.screen = None;
        embed.page = Some(page);
        embed.fit(scale, dark);
    }
}

pub type Embeds = HashMap<u32, Embed>;

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn answer(headers: &[(&str, &str)]) -> Response {
        let mut response = Response::page(url("https://pay.bank.example/form"), "text/html", Vec::new());
        response.headers = headers.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect();

        response
    }

    #[test]
    fn sites_decide_who_may_show_them() {
        let other = url("https://shop.example/");
        let cases: [(&[(&str, &str)], bool); 8] = [
            (&[], true),
            (&[("x-frame-options", "DENY")], false),
            (&[("x-frame-options", "SAMEORIGIN")], false),
            (&[("content-security-policy", "default-src 'self'; frame-ancestors 'none'")], false),
            (&[("content-security-policy", "frame-ancestors 'self' https://shop.example")], true),
            (&[("content-security-policy", "frame-ancestors https://*.example")], true),
            (&[("content-security-policy", "frame-ancestors https://*.shop.example")], false),
            (&[("content-security-policy", "frame-ancestors *"), ("x-frame-options", "DENY")], true),
        ];
        for (headers, wanted) in cases {
            assert_eq!(may_embed(&other, &answer(headers)), wanted, "{headers:?}");
        }
    }

    #[test]
    fn messages_only_reach_the_named_origin() {
        let page = "https://shop.example";
        assert!(accepts(page, "*", "https://pay.example"));
        assert!(accepts(page, "https://shop.example/other", "https://pay.example"));
        assert!(!accepts(page, "https://evil.example", "https://pay.example"));
        assert!(!accepts(page, "/", "https://pay.example"));
        assert!(accepts(page, "/", "https://shop.example"));
    }
}

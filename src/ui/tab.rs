use std::collections::HashMap;
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;
use url::Url;

use crate::messages::Input;
use crate::net::Request;
use crate::remote::RemotePage;

const SETTLE_LIMIT: Duration = Duration::from_secs(8);

pub struct Entry {
    pub url: Url,
    pub title: String,
    pub scroll: (f32, f32),
    pub document: u64,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Move {
    Push,
    Replace,
    To(usize),
}

pub struct Pending {
    pub page: u64,
    pub url: Url,
    pub kind: Move,
    pub from: Option<String>,
    pub referrer: String,
}

pub struct Incoming {
    pub page: RemotePage,
    pub kind: Move,
    pub failed: bool,
    pub since: Instant,
    pub icon: Option<Pixmap>,
    pub from: Option<String>,
}

#[derive(Default)]
pub struct Tab {
    pub entries: Vec<Entry>,
    pub at: usize,
    pub page: Option<RemotePage>,
    pub pending: Option<Pending>,
    pub incoming: Option<Incoming>,
    pub icon: Option<Pixmap>,
    pub zoom: Option<f32>,
    pub hidden: Option<Instant>,
    pub frozen: bool,
    pub session: HashMap<String, Vec<(String, String)>>,
}

impl Tab {
    pub fn zoom(&self) -> f32 {
        self.zoom.unwrap_or(1.0)
    }

    pub fn entry(&self) -> Option<&Entry> {
        self.entries.get(self.at)
    }

    pub fn title(&self) -> String {
        let entry = self.entry().filter(|entry| !entry.title.is_empty());
        let address = self.pending.as_ref().map(|pending| &pending.url).or(self.entry().map(|entry| &entry.url));
        match (entry, address) {
            (Some(entry), _) => entry.title.clone(),
            (None, Some(url)) => url.host_str().unwrap_or(url.as_str()).to_string(),
            (None, None) => "New tab".to_string(),
        }
    }

    pub fn shown_url(&self) -> Option<&Url> {
        let pending = self.pending.as_ref().map(|pending| &pending.url);
        let incoming = self.incoming.as_ref().map(|incoming| &incoming.page.url);

        pending.or(incoming).or(self.page.as_ref().map(|page| &page.url)).or(self.entry().map(|entry| &entry.url))
    }

    pub fn send(&self, input: Input) {
        if let Some(page) = &self.page {
            page.input(input);
        }
    }

    pub fn page_with(&mut self, id: u64, process: u64) -> Option<&mut RemotePage> {
        let incoming = self.incoming.as_mut().map(|incoming| &mut incoming.page);

        incoming.into_iter().chain(self.page.as_mut()).find(|page| page.id == id && page.process.id == process)
    }

    pub fn set_icon(&mut self, page: u64, icon: Option<Pixmap>) {
        match self.incoming.as_mut().filter(|incoming| incoming.page.id == page) {
            Some(incoming) => incoming.icon = icon,
            None => self.icon = icon,
        }
    }

    pub fn uses(&self, process: u64) -> bool {
        self.page.as_ref().is_some_and(|page| page.process.id == process)
    }

    pub fn memory(&self) -> usize {
        self.page.as_ref().map_or(0, RemotePage::memory)
    }

    pub fn is_loading(&self) -> bool {
        let shown = self.page.as_ref().filter(|_| self.hidden.is_none());

        self.pending.is_some() || self.incoming.is_some() || shown.is_some_and(|page| page.status.loading)
    }

    pub fn progress(&self) -> f32 {
        if self.pending.is_some() {
            return 0.15;
        }

        let page = self.incoming.as_ref().map(|incoming| &incoming.page).or(self.page.as_ref());

        page.map_or(0.0, |page| 0.3 + 0.7 * page.status.progress)
    }

    pub fn can_go(&self, forward: bool) -> bool {
        match forward {
            true => self.at + 1 < self.entries.len(),
            false => self.at > 0,
        }
    }

    pub fn stop(&mut self) {
        self.pending = None;
        self.incoming = None;
    }

    pub fn request_for(&self, index: usize) -> Option<Request> {
        self.entries.get(index).map(|entry| Request::get(entry.url.clone()))
    }

    pub fn remember_place(&mut self) {
        let Some(page) = &self.page else {
            return;
        };

        if let Some(entry) = self.entries.get_mut(self.at) {
            entry.scroll = page.status.scroll;
            entry.title = page.status.title.clone();
            entry.url = page.url.clone();
        }
    }

    pub fn is_same_document(&self, index: usize) -> bool {
        let shown = self.page.as_ref().map(|page| page.id);

        self.entries.get(index).is_some_and(|entry| Some(entry.document) == shown)
    }

    pub fn add_address(&mut self, url: Url, replace: bool) {
        self.remember_place();
        let Some(current) = self.entries.get_mut(self.at) else {
            return;
        };

        if replace {
            current.url = url;
            return;
        }

        let entry = Entry { url, title: current.title.clone(), scroll: current.scroll, document: current.document };
        self.push(entry);
    }

    fn push(&mut self, entry: Entry) {
        self.entries.truncate(self.at + 1);
        self.entries.push(entry);
        self.at = self.entries.len() - 1;
    }

    pub fn commit_ready(&mut self) -> Option<(Url, String, Option<String>)> {
        let is_ready = |incoming: &mut Incoming| incoming.page.status.ready || incoming.since.elapsed() > SETTLE_LIMIT;
        let incoming = self.incoming.take_if(is_ready)?;
        self.remember_place();
        let page = incoming.page;
        let (url, title) = (page.url.clone(), page.status.title.clone());
        let entry = Entry { url: url.clone(), title: title.clone(), scroll: page.status.scroll, document: page.id };
        match incoming.kind {
            Move::To(index) if index < self.entries.len() => {
                self.at = index;
                self.entries[index] = entry;
            }
            Move::Replace if !self.entries.is_empty() => self.entries[self.at] = entry,
            _ => self.push(entry),
        }

        self.icon = incoming.icon;
        self.frozen = false;
        self.page = Some(page);

        Some((url, title, incoming.from)).filter(|_| !incoming.failed)
    }

    pub fn freeze(&mut self) {
        self.send(Input::Freeze);
        self.frozen = true;
    }

    pub fn discard(&mut self) {
        self.remember_place();
        self.page = None;
        self.frozen = true;
    }
}

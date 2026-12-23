use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use url::Url;

use crate::embeds::Embeds;
use crate::host::{Owner, Process};
use crate::messages::{Input, Opening, Probe, Status, ToPage};
use crate::style::Viewport;
use crate::surface::Surface;

static SERIAL: AtomicU64 = AtomicU64::new(1);

pub struct Frame {
    pub surface: Surface,
    ready: bool,
    pub serial: u64,
    pub file: OwnedFd,
}

impl Frame {
    fn fits(&self, width: usize, height: usize) -> bool {
        (self.surface.width, self.surface.height) == (width, height)
    }
}

pub struct RemotePage {
    pub id: u64,
    pub url: Url,
    pub status: Status,
    frame: Option<Frame>,
    last: Option<Frame>,
    pub fresh: bool,
    pub process: Arc<Process>,
    pub viewport: Viewport,
    caret: bool,
    pub embeds: Embeds,
    pub top: Url,
    pub depth: u8,
    pub is_foreign: bool,
    pub is_opaque: bool,
}

impl Drop for RemotePage {
    fn drop(&mut self) {
        self.process.release(self.id);
    }
}

impl RemotePage {
    pub fn open(id: u64, process: Arc<Process>, opening: Opening) -> RemotePage {
        let owner = Owner { url: opening.response.url.clone(), is_foreign: false, fence: opening.response.fence(), controller: None, is_framed: false };

        RemotePage::open_for(id, process, opening, owner)
    }

    pub fn open_for(id: u64, process: Arc<Process>, mut opening: Opening, mut owner: Owner) -> RemotePage {
        process.welcome(&mut owner, &mut opening);
        let url = opening.response.url.clone();
        let viewport = opening.viewport;
        let status = Status { loading: true, scroll: opening.scroll, ..Status::default() };
        process.adopt(id, owner);
        process.send(ToPage::Open { page: id, opening: Box::new(opening) });

        let mut page = RemotePage::known(id, process, url, viewport);
        page.status = status;

        page
    }

    pub fn known(id: u64, process: Arc<Process>, url: Url, viewport: Viewport) -> RemotePage {
        RemotePage {
            id,
            top: url.clone(),
            url,
            status: Status::default(),
            frame: None,
            last: None,
            fresh: false,
            process,
            viewport,
            caret: true,
            embeds: Embeds::new(),
            depth: 0,
            is_foreign: false,
            is_opaque: false,
        }
    }

    pub fn input(&self, input: Input) {
        if matches!(input, Input::Freeze) {
            self.embedded().for_each(|page| page.input(Input::Freeze));
        }

        self.process.send(ToPage::Input { page: self.id, input });
    }

    pub fn probe(&self, probe: Probe) {
        self.process.send(ToPage::Probe { page: self.id, probe });
    }

    pub fn fit(&mut self, viewport: Viewport) {
        if self.viewport != viewport {
            self.viewport = viewport;
            self.input(Input::Fit(viewport));
        }
    }

    pub fn show(&mut self, width: usize, height: usize) {
        let fits = self.frame.as_ref().is_some_and(|frame| frame.fits(width, height));
        if fits || width == 0 || height == 0 {
            return;
        }

        let Ok((surface, file)) = Surface::make(width, height) else {
            return;
        };

        self.last = self.frame.take().filter(|frame| frame.ready).or(self.last.take());
        let Ok(copy) = file.try_clone() else {
            return;
        };

        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        self.frame = Some(Frame { surface, ready: false, serial, file: copy });
        self.process.send_with(ToPage::Surface { page: self.id, width, height }, vec![file]);
    }

    pub fn picture(&self) -> Option<&Frame> {
        self.frame.as_ref().filter(|frame| frame.ready).or(self.last.as_ref())
    }

    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    pub fn is_painting(&self) -> bool {
        !self.fresh && self.picture().is_some_and(|frame| frame.surface.is_busy())
    }

    pub fn hide(&mut self) {
        self.last = None;
        if self.frame.take().is_some() {
            self.process.send(ToPage::Hide { page: self.id });
        }

        self.embedded_mut().for_each(RemotePage::hide);
    }

    pub fn painted(&mut self, width: usize, height: usize) {
        if let Some(frame) = self.frame.as_mut().filter(|frame| frame.fits(width, height)) {
            frame.ready = true;
            self.fresh = true;
            self.last = None;
        }

        self.embedded_mut().for_each(RemotePage::shown);
    }

    pub fn shown(&mut self) {
        if std::mem::take(&mut self.fresh) {
            self.process.send(ToPage::Shown { page: self.id });
        }
    }

    pub fn relocate(&mut self, url: &Url) {
        self.url = url.clone();
        self.process.moved(self.id, url);
    }

    pub fn update(&mut self, status: Status) {
        let moved = status.url.as_ref().filter(|url| **url != self.url && self.process.owns_address(url));
        if let Some(url) = moved {
            self.relocate(url);
        }

        self.status = status;
    }

    pub fn show_caret(&mut self, on: bool) {
        if self.status.editing && self.caret != on {
            self.caret = on;
            self.input(Input::Caret(on));
        }
    }
}

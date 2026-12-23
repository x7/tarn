use std::collections::HashMap;

use rquickjs::{Object, TypedArray};

use crate::boxes::{Cut, Cutter, Found, Track};
use crate::dom::NodeId;
use crate::messages::Order;
use crate::natives::{define, view};
use crate::page::Page;
use crate::reels::{Chunk, Reel, ReelOrder, Sample, Setup, shared};
use crate::script::on_page;

const MB: usize = 1024 * 1024;
const PICTURE_ROOM: usize = 24 * MB;
const SOUND_ROOM: usize = 4 * MB;
const KEPT_BEHIND: f64 = 8.0;
const LEAP: f64 = 1.0;

#[derive(Default)]
pub struct Shelf {
    stream: u32,
    is_picture: bool,
    cutter: Cutter,
    tracks: Vec<(bool, u32)>,
    reels: [Reel; 2],
    offset: f64,
    is_fresh: bool,
    end: f64,
}

#[derive(Default)]
pub struct Stream {
    pub node: Option<NodeId>,
    address: String,
    shelves: Vec<u32>,
    owners: [Option<u32>; 2],
    setups: Vec<Setup>,
    duration: Option<f64>,
    is_ready: bool,
    is_finished: bool,
}

#[derive(Default)]
pub struct Streams {
    list: HashMap<u32, Stream>,
    shelves: HashMap<u32, Shelf>,
    last: u32,
    chunks: u64,
    pub news: Vec<(u32, bool)>,
}

struct Placing {
    offset: f64,
    from: f64,
    until: f64,
    is_sequence: bool,
}

pub fn is_streamable(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    let (name, rest) = kind.split_once(';').unwrap_or((&kind, ""));
    let codecs = rest.split_once("codecs=").map_or("", |(_, list)| list.split(';').next().unwrap_or(""));
    let mut codecs = codecs.trim().trim_matches(['"', '\'']).split(',').map(str::trim);
    let is_known = |codec: &str| ["avc1.", "avc3.", "mp4a.40."].iter().any(|known| codec.starts_with(known)) || codec == "mp4a.67";

    matches!(name.trim(), "video/mp4" | "audio/mp4") && codecs.all(is_known)
}

impl Streams {
    fn next(&mut self) -> u32 {
        self.last += 1;

        self.last
    }

    pub fn at(&self, address: &str) -> Option<u32> {
        self.list.iter().find(|(_, stream)| stream.address == address).map(|(id, _)| *id)
    }

    fn start(&mut self, address: String) -> u32 {
        let id = self.next();
        self.list.insert(id, Stream { address, ..Stream::default() });

        id
    }

    pub fn attach(&mut self, id: u32, node: NodeId) {
        if let Some(stream) = self.list.get_mut(&id) {
            stream.node = Some(node);
            self.news.push((id, true));
        }
    }

    pub fn detach(&mut self, id: u32) {
        let Some(stream) = self.list.get_mut(&id) else {
            return;
        };

        let fresh = Stream { address: std::mem::take(&mut stream.address), ..Stream::default() };
        let old = std::mem::replace(stream, fresh);
        old.shelves.iter().for_each(|shelf| drop(self.shelves.remove(shelf)));
        self.news.push((id, false));
    }

    pub fn length(&self, id: u32) -> Option<f64> {
        self.list.get(&id).and_then(|stream| stream.duration)
    }

    pub fn ranges(&self, id: u32) -> Vec<(f64, f64)> {
        let Some(stream) = self.list.get(&id) else {
            return Vec::new();
        };

        let reels: Vec<&Reel> = [0, 1].into_iter().filter_map(|lane| Some(&self.shelves.get(&stream.owners[lane]?)?.reels[lane])).collect();
        let last = reels.iter().map(|reel| reel.end()).fold(0.0, f64::max);
        let mut lists = reels.iter().map(|reel| {
            let mut list = reel.ranges().to_vec();
            if let Some(range) = list.last_mut().filter(|_| stream.is_finished) {
                range.1 = last;
            }

            list
        });
        let first = lists.next().unwrap_or_default();

        lists.fold(first, |all, list| shared(&all, &list))
    }
}

impl Shelf {
    fn bytes(&self) -> usize {
        self.reels.iter().map(|reel| reel.bytes).sum()
    }

    fn ranges(&self) -> Vec<(f64, f64)> {
        let mut used = [true, false].into_iter().filter(|kind| self.tracks.iter().any(|track| track.0 == *kind));
        let list = |is_picture: bool| self.reels[!is_picture as usize].ranges().to_vec();
        let first = used.next().map(list).unwrap_or_default();

        used.fold(first, |all, kind| shared(&all, &list(kind)))
    }

    fn place(&mut self, cut: &Cut, placing: &Placing) -> Option<Sample> {
        let start = cut.decode + cut.shift;
        let is_leap = (start + self.offset - self.end).abs() > LEAP;
        if placing.is_sequence && (self.is_fresh || is_leap) {
            self.offset = self.end - start;
        }

        self.is_fresh = false;
        let start = start + self.offset;
        let end = start + cut.length;
        self.end = self.end.max(end);
        let fits = start >= placing.from - 0.001 && end <= placing.until + 0.001;

        fits.then_some(Sample { decode: cut.decode + self.offset, start, end, offset: 0, size: cut.size, is_key: cut.is_key })
    }
}

fn lay(chunk: &mut Chunk, sample: Sample, data: &[u8]) {
    let offset = chunk.data.len() as u32;
    chunk.data.extend_from_slice(data);
    chunk.size += data.len();
    chunk.samples.push(Sample { offset, ..sample });
}

impl Page {
    fn reel(&self, stream: u32, order: ReelOrder) {
        if let Some(node) = self.streams.list.get(&stream).and_then(|stream| stream.node) {
            self.order(node, Order::Reel(order));
        }
    }

    fn feed_shelf(&mut self, id: u32, bytes: &[u8], placing: Placing) -> Option<f64> {
        let mut shelf = self.streams.shelves.remove(&id)?;
        if !placing.is_sequence || shelf.is_fresh {
            shelf.offset = placing.offset;
        }

        let is_fed = self.fill_shelf(id, &mut shelf, bytes, &placing).is_some();
        let (stream, offset) = (shelf.stream, shelf.offset);
        self.streams.shelves.insert(id, shelf);
        self.check_ready(stream);
        self.needs_paint = true;

        is_fed.then_some(offset)
    }

    fn fill_shelf(&mut self, id: u32, shelf: &mut Shelf, bytes: &[u8], placing: &Placing) -> Option<()> {
        let mut chunks: [Option<Chunk>; 2] = [None, None];
        for found in shelf.cutter.feed(bytes)? {
            match found {
                Found::Start { tracks, duration } => {
                    self.send_chunks(id, shelf, &mut chunks);
                    self.begin_tracks(id, shelf, tracks, duration);
                }
                Found::Sample { cut, data } => {
                    let (is_picture, setup) = shelf.tracks[cut.track];
                    let Some(sample) = shelf.place(&cut, placing) else {
                        continue;
                    };

                    let start = || Chunk { id: 0, setup, samples: Vec::new(), data: Vec::new(), size: 0 };
                    lay(chunks[!is_picture as usize].get_or_insert_with(start), sample, &data);
                }
            }
        }

        self.send_chunks(id, shelf, &mut chunks);

        Some(())
    }

    fn begin_tracks(&mut self, id: u32, shelf: &mut Shelf, tracks: Vec<Track>, duration: Option<f64>) {
        shelf.tracks.clear();
        for track in tracks {
            let Some(stream) = self.streams.list.get_mut(&shelf.stream) else {
                return;
            };

            let is_picture = track.is_picture;
            stream.owners[!is_picture as usize].get_or_insert(id);
            stream.duration = stream.duration.or(duration);
            let known = stream.setups.iter().position(|setup| *setup == track.setup);
            let at = known.unwrap_or(stream.setups.len());
            shelf.tracks.push((is_picture, at as u32));
            if known.is_none() {
                stream.setups.push(track.setup.clone());
                self.reel(shelf.stream, ReelOrder::Setup { is_picture, id: at as u32, setup: track.setup });
            }
        }
    }

    fn send_chunks(&mut self, id: u32, shelf: &mut Shelf, chunks: &mut [Option<Chunk>; 2]) {
        for (lane, chunk) in chunks.iter_mut().enumerate() {
            let Some(mut chunk) = chunk.take() else {
                continue;
            };

            self.streams.chunks += 1;
            chunk.id = self.streams.chunks;
            let copy = Chunk { samples: chunk.samples.clone(), data: Vec::new(), ..chunk };
            shelf.reels[lane].add(copy);
            if self.streams.list.get(&shelf.stream).is_some_and(|stream| stream.owners[lane] == Some(id)) {
                self.reel(shelf.stream, ReelOrder::Add { is_picture: lane == 0, chunk });
            }
        }
    }

    fn check_ready(&mut self, id: u32) {
        let shelves = &self.streams.shelves;
        let Some(stream) = self.streams.list.get_mut(&id).filter(|stream| !stream.is_ready) else {
            return;
        };

        let is_ready = stream.shelves.iter().all(|shelf| shelves.get(shelf).is_some_and(|shelf| shelf.cutter.has_started()));
        if is_ready {
            stream.is_ready = true;
            let duration = stream.duration.unwrap_or(f64::INFINITY);
            stream.duration = Some(duration);
            self.reel(id, ReelOrder::Ready { duration });
        }
    }

    fn cut_shelf(&mut self, id: u32, start: f64, end: f64) {
        let Some(shelf) = self.streams.shelves.get_mut(&id) else {
            return;
        };

        let stream = shelf.stream;
        shelf.reels.iter_mut().for_each(|reel| reel.cut(start, end));
        let owners = self.streams.list.get(&stream).map(|stream| stream.owners).unwrap_or_default();
        for (lane, _) in owners.iter().enumerate().filter(|(_, owner)| **owner == Some(id)) {
            self.reel(stream, ReelOrder::Cut { is_picture: lane == 0, start, end });
        }
    }

    fn make_shelf_room(&mut self, id: u32, count: usize) -> bool {
        let Some(shelf) = self.streams.shelves.get(&id) else {
            return false;
        };

        let room = match shelf.is_picture {
            true => PICTURE_ROOM,
            false => SOUND_ROOM,
        };
        let node = self.streams.list.get(&shelf.stream).and_then(|stream| stream.node);
        let now = node.map_or(0.0, |node| self.film_time(node));
        let is_full = |page: &Page| page.streams.shelves.get(&id).is_some_and(|shelf| shelf.bytes() > 0 && shelf.bytes() + count > room);
        if is_full(self) {
            let edge = self.streams.shelves.get_mut(&id).and_then(|shelf| {
                let lane = !shelf.is_picture as usize;

                shelf.reels[lane].drop_before(now - KEPT_BEHIND)
            });
            edge.into_iter().for_each(|edge| self.cut_shelf(id, f64::NEG_INFINITY, edge));
        }

        while is_full(self) {
            let last = self.streams.shelves.get(&id).and_then(|shelf| shelf.ranges().last().copied());
            let Some((start, end)) = last.filter(|(start, _)| *start > now + LEAP) else {
                return false;
            };

            self.cut_shelf(id, start, end + LEAP);
        }

        true
    }

    fn add_shelf(&mut self, stream: u32, is_picture: bool) -> u32 {
        let id = self.streams.next();
        let Some(found) = self.streams.list.get_mut(&stream).filter(|stream| stream.node.is_some()) else {
            return 0;
        };

        found.shelves.push(id);
        self.streams.shelves.insert(id, Shelf { stream, is_picture, is_fresh: true, ..Shelf::default() });

        id
    }

    fn drop_shelf(&mut self, id: u32) {
        self.cut_shelf(id, f64::NEG_INFINITY, f64::INFINITY);
        let Some(shelf) = self.streams.shelves.remove(&id) else {
            return;
        };

        if let Some(stream) = self.streams.list.get_mut(&shelf.stream) {
            stream.shelves.retain(|known| *known != id);
            stream.owners.iter_mut().filter(|owner| **owner == Some(id)).for_each(|owner| *owner = None);
        }
    }

    fn set_stream_length(&mut self, id: u32, duration: f64) {
        let Some(stream) = self.streams.list.get_mut(&id) else {
            return;
        };

        stream.duration = Some(duration);
        let (node, is_ready) = (stream.node, stream.is_ready);
        self.reel(id, ReelOrder::Duration(duration));
        if let Some(node) = node.filter(|_| is_ready) {
            self.film_lasts(node, duration);
        }
    }

    fn finish_stream(&mut self, id: u32, on: bool) {
        if let Some(stream) = self.streams.list.get_mut(&id) {
            stream.is_finished = on;
            self.reel(id, ReelOrder::Finish(on));
        }
    }
}

pub fn flat(ranges: Vec<(f64, f64)>) -> Vec<f64> {
    ranges.into_iter().flat_map(|(start, end)| [start.max(0.0), end]).collect()
}

pub fn define_streams(native: &Object) {
    define(native, "canStream", |kind: String| is_streamable(&kind));
    define(native, "openStream", |address: String| on_page(|page| page.streams.start(address)));
    define(native, "addShelf", |stream: u32, is_picture: bool| on_page(|page| page.add_shelf(stream, is_picture)));
    define(native, "dropShelf", |id: u32| on_page(|page| page.drop_shelf(id)));
    define(native, "makeRoom", |id: u32, count: usize| on_page(|page| page.make_shelf_room(id, count)));
    define(native, "feedShelf", |id: u32, bytes: TypedArray<u8>, offset: f64, from: f64, until: f64, is_sequence: bool| {
        on_page(|page| page.feed_shelf(id, view(&bytes), Placing { offset, from, until, is_sequence }))
    });
    define(native, "cutShelf", |id: u32, start: f64, end: f64| on_page(|page| page.cut_shelf(id, start, end)));
    define(native, "resetShelf", |id: u32, is_new: bool| {
        on_page(|page| {
            if let Some(shelf) = page.streams.shelves.get_mut(&id) {
                shelf.is_fresh = true;
                match is_new {
                    true => shelf.cutter = Cutter::default(),
                    false => shelf.cutter.reset(),
                }
            }
        })
    });
    define(native, "shelfRanges", |id: u32| on_page(|page| flat(page.streams.shelves.get(&id).map(Shelf::ranges).unwrap_or_default())));
    define(native, "streamLength", |id: u32| on_page(|page| page.streams.length(id).unwrap_or(f64::NAN)));
    define(native, "setStreamLength", |id: u32, duration: f64| on_page(|page| page.set_stream_length(id, duration)));
    define(native, "finishStream", |id: u32, on: bool| on_page(|page| page.finish_stream(id, on)));
    define(native, "forgetStream", |id: u32| on_page(|page| drop(page.streams.list.remove(&id))));
}

#[cfg(test)]
mod tests {
    use super::is_streamable;

    #[test]
    fn only_formats_with_a_reader_are_claimed() {
        assert!(is_streamable("video/mp4; codecs=\"avc1.64001F, mp4a.40.2\""));
        assert!(is_streamable("audio/mp4;codecs=mp4a.40.5"));
        assert!(!is_streamable("video/webm; codecs=\"vp9\""));
        assert!(!is_streamable("video/mp4; codecs=\"av01.0.05M.08\""));
        assert!(!is_streamable("video/mp4"));
    }
}

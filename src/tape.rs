use crate::codec::{Decoder, Library, Piece};
use crate::reels::{Reel, ReelOrder, Sample, Setup};

const JUMP: f64 = 0.5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Fed,
    Starved,
    Over,
}

#[derive(Clone, Copy)]
struct Spot {
    chunk: u64,
    decode: f64,
    end: f64,
}

#[derive(Default)]
struct Lane {
    reel: Reel,
    setups: Vec<(u32, Setup)>,
    decoder: Option<(u32, Decoder)>,
    spot: Option<Spot>,
    goal: f64,
    needs_key: bool,
    is_drained: bool,
}

pub struct Tape {
    library: &'static Library,
    lanes: [Lane; 2],
    pub ready: Option<f64>,
    is_finished: bool,
}

struct Next {
    at: (usize, usize),
    spot: Spot,
}

impl Lane {
    fn at(&self, chunk: usize, index: usize) -> Next {
        let found = &self.reel.chunks[chunk];
        let sample = &found.samples[index];

        Next { at: (chunk, index), spot: Spot { chunk: found.id, decode: sample.decode, end: sample.end } }
    }

    fn first(&self) -> Option<Next> {
        let range = self.reel.ranges().iter().find(|(start, end)| *start <= self.goal + JUMP && *end > self.goal)?;
        let mut found = None;
        for (chunk, entry) in self.reel.chunks.iter().enumerate() {
            let fits = |sample: &&(usize, &Sample)| sample.1.is_key && sample.1.start >= range.0 - JUMP && sample.1.start < range.1;
            for (index, sample) in entry.samples.iter().enumerate().filter(|entry| fits(&entry)) {
                if found.is_none() || sample.start <= self.goal {
                    found = Some((chunk, index));
                }
            }
        }

        found.map(|(chunk, index)| self.at(chunk, index))
    }

    fn next(&self) -> Option<Next> {
        let Some(spot) = self.spot else {
            return self.first();
        };

        let chunks = &self.reel.chunks;
        let later = |chunk: usize| chunks[chunk].samples.iter().position(|sample| sample.decode > spot.decode);
        let known = chunks.iter().position(|chunk| chunk.id == spot.chunk);
        let found = match known {
            Some(at) => later(at).map(|index| (at, index)).or((at + 1 < chunks.len()).then_some((at + 1, 0))),
            None => (0..chunks.len()).find_map(|at| later(at).map(|index| (at, index))),
        };
        let (chunk, index) = found?;
        let sample = &chunks[chunk].samples[index];
        let is_near = sample.start.min(sample.decode) <= spot.end + JUMP;

        is_near.then(|| self.at(chunk, index))
    }

    fn step(&mut self, library: &'static Library, is_finished: bool, out: &mut Vec<Piece>) -> Step {
        let Some(next) = self.next() else {
            if !is_finished {
                return Step::Starved;
            }

            if let Some((_, decoder)) = self.decoder.as_mut().filter(|_| !self.is_drained) {
                decoder.finish(out);
                self.needs_key = true;
            }

            self.is_drained = true;

            return Step::Over;
        };

        self.is_drained = false;
        let chunk = &self.reel.chunks[next.at.0];
        let sample = &chunk.samples[next.at.1];
        let end = self.spot.map_or(next.spot.end, |spot| spot.end.max(next.spot.end));
        self.spot = Some(Spot { end, ..next.spot });
        if self.decoder.as_ref().is_none_or(|(setup, _)| *setup != chunk.setup) {
            if let Some((_, mut old)) = self.decoder.take() {
                old.finish(out);
            }

            let setup = self.setups.iter().find(|(id, _)| *id == chunk.setup);
            self.decoder = setup.and_then(|(id, setup)| Some((*id, Decoder::from_setup(library, setup)?)));
            self.needs_key = true;
        }

        if self.needs_key && !sample.is_key {
            return Step::Fed;
        }

        self.needs_key = false;
        let from = sample.offset as usize;
        let data = chunk.data.get(from..from.saturating_add(sample.size as usize));
        if let (Some((_, decoder)), Some(data)) = (&mut self.decoder, data) {
            decoder.feed(data, sample, out);
        }

        Step::Fed
    }

    fn turn_to(&mut self, goal: f64) {
        self.goal = goal;
        self.spot = None;
        self.needs_key = true;
        if let Some((_, decoder)) = &mut self.decoder {
            decoder.flush();
        }
    }
}

impl Tape {
    pub fn new(library: &'static Library) -> Tape {
        Tape { library, lanes: Default::default(), ready: None, is_finished: false }
    }

    fn lane(&mut self, is_picture: bool) -> &mut Lane {
        &mut self.lanes[!is_picture as usize]
    }

    pub fn has(&self, is_picture: bool) -> bool {
        !self.lanes[!is_picture as usize].setups.is_empty()
    }

    pub fn size(&self) -> (u32, u32) {
        let lane = &self.lanes[0];
        let current = lane.decoder.as_ref().and_then(|(id, _)| lane.setups.iter().find(|(known, _)| known == id));

        current.or(lane.setups.first()).map_or((0, 0), |(_, setup)| (setup.width, setup.height))
    }

    pub fn take(&mut self, order: ReelOrder) {
        match order {
            ReelOrder::Setup { is_picture, id, setup } => self.lane(is_picture).setups.push((id, setup)),
            ReelOrder::Add { is_picture, chunk } => self.lane(is_picture).reel.add(chunk),
            ReelOrder::Cut { is_picture, start, end } => self.lane(is_picture).reel.cut(start, end),
            ReelOrder::Ready { duration } => self.ready = Some(duration),
            ReelOrder::Finish(on) => self.is_finished = on,
            ReelOrder::Duration(_) => {}
        }
    }

    pub fn step(&mut self, is_picture: bool, out: &mut Vec<Piece>) -> Step {
        let (library, is_finished) = (self.library, self.is_finished);

        self.lane(is_picture).step(library, is_finished, out)
    }

    pub fn turn_to(&mut self, goal: f64) {
        self.lanes.iter_mut().for_each(|lane| lane.turn_to(goal));
    }
}

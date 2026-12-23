use std::collections::VecDeque;

use crate::reels::{Coding, Setup};

const MOST_HEADER: usize = 16 * 1024 * 1024;
const MOST_SAMPLES: usize = 200_000;
const SAMPLE_TIME: u32 = 0x100;
const SAMPLE_SIZE: u32 = 0x200;
const SAMPLE_FLAGS: u32 = 0x400;
const SAMPLE_SHIFT: u32 = 0x800;
const NOT_KEY: u32 = 0x10000;

#[derive(Clone, Debug)]
pub struct Track {
    id: u32,
    scale: f64,
    pub is_picture: bool,
    pub setup: Setup,
    length: u32,
    size: u32,
    flags: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    pub track: usize,
    pub decode: f64,
    pub shift: f64,
    pub length: f64,
    pub is_key: bool,
    pub size: u32,
    place: u64,
}

pub enum Found {
    Start { tracks: Vec<Track>, duration: Option<f64> },
    Sample { cut: Cut, data: Vec<u8> },
}

#[derive(Default)]
pub struct Cutter {
    tail: Vec<u8>,
    at: u64,
    skip_to: u64,
    tracks: Vec<Track>,
    waiting: VecDeque<Cut>,
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8], at: usize) -> Reader<'a> {
        Reader { data, at }
    }

    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let part = self.data.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;

        Some(part)
    }

    fn number(&mut self, count: usize) -> Option<u64> {
        Some(self.take(count)?.iter().fold(0, |sum, byte| sum << 8 | *byte as u64))
    }

    fn word(&mut self) -> Option<u32> {
        self.number(4).map(|value| value as u32)
    }

    fn length(&mut self) -> Option<usize> {
        let mut sum = 0;
        for _ in 0..4 {
            let byte = self.number(1)? as usize;
            sum = sum << 7 | byte & 0x7f;
            if byte & 0x80 == 0 {
                break;
            }
        }

        Some(sum)
    }
}

fn heading(data: &[u8]) -> Option<(usize, u64, [u8; 4])> {
    let mut reader = Reader::new(data, 0);
    let small = reader.word()? as u64;
    let kind = reader.take(4)?.try_into().ok()?;
    match small {
        1 => Some((16, reader.number(8)?, kind)),
        _ => Some((8, small, kind)),
    }
}

fn boxes(data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = data;

    std::iter::from_fn(move || {
        let (head, size, kind) = heading(rest)?;
        let size = match size {
            0 => rest.len(),
            size => usize::try_from(size).ok()?,
        };
        let body = rest.get(head..size)?;
        rest = &rest[size..];

        Some((kind, body))
    })
}

fn child<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |data, name| boxes(data).find(|(kind, _)| kind == *name).map(|(_, body)| body))
}

fn scale_and_length(body: &[u8]) -> Option<(f64, u64)> {
    let is_long = *body.first()? == 1;
    let (skip, width) = match is_long {
        true => (20, 8),
        false => (12, 4),
    };
    let mut reader = Reader::new(body, skip);
    let scale = reader.word()?;

    (scale > 0).then_some((scale as f64, reader.number(width)?))
}

fn sound_config(body: &[u8]) -> Option<Vec<u8>> {
    let mut reader = Reader::new(body, 4);
    while let Some(tag) = reader.number(1) {
        let length = reader.length()?;
        match tag {
            3 => {
                reader.take(2)?;
                let flags = reader.number(1)?;
                let skip = (flags >> 7 & 1) * 2 + (flags >> 5 & 1) * 2;
                reader.take(skip as usize)?;
            }
            4 => {
                let kind = reader.number(1)?;
                reader.take(12)?;
                if !matches!(kind, 0x40 | 0x66..=0x68) {
                    return None;
                }
            }
            5 => return reader.take(length).map(<[u8]>::to_vec),
            _ => drop(reader.take(length)?),
        }
    }

    None
}

fn setup_of(entries: &[u8]) -> Option<Setup> {
    let (kind, body) = boxes(entries.get(8..)?).next()?;
    match &kind {
        b"avc1" | b"avc3" => {
            let mut sizes = Reader::new(body, 24);
            let (width, height) = (sizes.number(2)? as u32, sizes.number(2)? as u32);
            let inside = body.get(78..)?;
            let extra = child(inside, &[b"avcC"])?.to_vec();
            let stretch = child(inside, &[b"pasp"]).and_then(|body| {
                let mut reader = Reader::new(body, 0);

                Some((reader.word()?, reader.word()?))
            });
            let width = match stretch.filter(|(across, down)| *across > 0 && *down > 0) {
                Some((across, down)) => (width as f64 * across as f64 / down as f64).round() as u32,
                None => width,
            };

            Some(Setup { coding: Coding::H264, extra, width, height })
        }
        b"mp4a" => {
            let extra = sound_config(child(body.get(28..)?, &[b"esds"])?)?;

            Some(Setup { coding: Coding::Aac, extra, width: 0, height: 0 })
        }
        _ => None,
    }
}

fn track_of(body: &[u8], extends: &[u8]) -> Option<Track> {
    let header = child(body, &[b"tkhd"])?;
    let is_long = *header.first()? == 1;
    let id = Reader::new(header, match is_long { true => 20, false => 12 }).word()?;
    let media = child(body, &[b"mdia"])?;
    let (scale, _) = scale_and_length(child(media, &[b"mdhd"])?)?;
    let is_picture = match child(media, &[b"hdlr"])?.get(8..12)? {
        b"vide" => true,
        b"soun" => false,
        _ => return None,
    };
    let setup = setup_of(child(media, &[b"minf", b"stbl", b"stsd"])?)?;
    let mut track = Track { id, scale, is_picture, setup, length: 0, size: 0, flags: 0 };
    let known = boxes(extends).filter(|(kind, _)| kind == b"trex").find(|(_, body)| Reader::new(body, 4).word() == Some(id));
    if let Some((_, body)) = known {
        let mut reader = Reader::new(body, 12);
        (track.length, track.size, track.flags) = (reader.word()?, reader.word()?, reader.word()?);
    }

    Some(track)
}

fn read_start(body: &[u8]) -> Option<(Vec<Track>, Option<f64>)> {
    let extends = child(body, &[b"mvex"])?;
    let (scale, length) = scale_and_length(child(body, &[b"mvhd"])?)?;
    let whole = child(extends, &[b"mehd"]).and_then(|body| {
        let width = match body.first()? { 1 => 8, _ => 4 };

        Reader::new(body, 4).number(width)
    });
    let is_unknown = |length: &u64| *length == 0 || *length == u32::MAX as u64 || *length == u64::MAX;
    let duration = Some(length).filter(|length| !is_unknown(length)).or(whole.filter(|length| !is_unknown(length)));
    let mut tracks = Vec::new();
    for (_, body) in boxes(body).filter(|(kind, _)| kind == b"trak") {
        let is_media = child(body, &[b"mdia", b"hdlr"]).and_then(|body| body.get(8..12)).is_some_and(|kind| matches!(kind, b"vide" | b"soun"));
        if is_media {
            tracks.push(track_of(body, extends)?);
        }
    }

    (!tracks.is_empty()).then_some((tracks, duration.map(|length| length as f64 / scale)))
}

struct Part<'a> {
    tracks: &'a [Track],
    start: u64,
    out: Vec<Cut>,
}

impl Part<'_> {
    fn read(&mut self, body: &[u8]) -> Option<()> {
        let mut head = Reader::new(child(body, &[b"tfhd"])?, 0);
        let flags = head.word()?;
        let id = head.word()?;
        let Some(index) = self.tracks.iter().position(|track| track.id == id) else {
            return Some(());
        };

        let mut track = self.tracks[index].clone();
        let mut base = self.start;
        if flags & 1 != 0 {
            base = head.number(8)?;
        }

        head.take((flags >> 1 & 1) as usize * 4)?;
        for (bit, field) in [(8, &mut track.length), (16, &mut track.size), (32, &mut track.flags)] {
            if flags & bit != 0 {
                *field = head.word()?;
            }
        }

        let clock = child(body, &[b"tfdt"])?;
        let width = match clock.first()? { 1 => 8, _ => 4 };
        let mut time = Reader::new(clock, 4).number(width)?;
        let mut place = base;
        for (_, run) in boxes(body).filter(|(kind, _)| kind == b"trun") {
            self.run(run, (index, &track), base, &mut place, &mut time)?;
        }

        Some(())
    }

    fn run(&mut self, body: &[u8], (index, track): (usize, &Track), base: u64, place: &mut u64, time: &mut u64) -> Option<()> {
        let mut reader = Reader::new(body, 0);
        let flags = reader.word()?;
        let is_signed = flags >> 24 > 0;
        let count = reader.word()? as usize;
        if self.out.len() + count > MOST_SAMPLES {
            return None;
        }

        if flags & 1 != 0 {
            *place = base.checked_add_signed(reader.word()? as i32 as i64)?;
        }

        let first = match flags & 4 {
            0 => None,
            _ => Some(reader.word()?),
        };
        for at in 0..count {
            let mut next = |bit: u32, usual: u32| match flags & bit {
                0 => Some(usual),
                _ => reader.word(),
            };
            let length = next(SAMPLE_TIME, track.length)?;
            let size = next(SAMPLE_SIZE, track.size)?;
            let own = next(SAMPLE_FLAGS, first.filter(|_| at == 0).unwrap_or(track.flags))?;
            let shift = next(SAMPLE_SHIFT, 0)?;
            let shift = match is_signed {
                true => shift as i32 as f64,
                false => shift as f64,
            };
            let is_key = !track.is_picture || own & NOT_KEY == 0;
            let (decode, length_in_seconds) = (*time as f64 / track.scale, length as f64 / track.scale);
            self.out.push(Cut { track: index, decode, shift: shift / track.scale, length: length_in_seconds, is_key, size, place: *place });
            *time = time.checked_add(length as u64)?;
            *place = place.checked_add(size as u64)?;
        }

        Some(())
    }
}

impl Cutter {
    pub fn has_started(&self) -> bool {
        !self.tracks.is_empty()
    }

    pub fn reset(&mut self) {
        let tracks = std::mem::take(&mut self.tracks);
        *self = Cutter { tracks, ..Cutter::default() };
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Option<Vec<Found>> {
        self.tail.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut used = 0;
        while let Some(step) = self.step(used, &mut out)? {
            used += step;
        }

        self.tail.drain(..used);
        self.tail.shrink_to(bytes.len());
        self.at += used as u64;

        Some(out)
    }

    fn step(&mut self, used: usize, out: &mut Vec<Found>) -> Option<Option<usize>> {
        let here = self.at + used as u64;
        let data = &self.tail[used..];
        let is_inside = |cut: &&Cut| cut.place < self.skip_to;
        if let Some(cut) = self.waiting.front().filter(is_inside) {
            let from = cut.place.checked_sub(here)?;
            let end = from + cut.size as u64;
            if end > data.len() as u64 {
                return Some(None);
            }

            let cut = self.waiting.pop_front()?;
            out.push(Found::Sample { cut, data: data[from as usize..end as usize].to_vec() });

            return Some(Some(end as usize));
        }

        if self.skip_to > here {
            let count = (self.skip_to - here).min(data.len() as u64) as usize;

            return Some((count > 0).then_some(count));
        }

        let Some((head, size, kind)) = heading(data) else {
            return Some(None);
        };

        if size < head as u64 || !kind.iter().all(|byte| byte.is_ascii_graphic() || *byte == b' ') {
            return None;
        }

        if !matches!(&kind, b"moov" | b"moof") {
            self.skip_to = here.checked_add(size)?;

            return Some(Some(head));
        }

        if size > MOST_HEADER as u64 {
            return None;
        }

        let Some(body) = data.get(head..size as usize) else {
            return Some(None);
        };

        if &kind == b"moov" {
            let (tracks, duration) = read_start(body)?;
            self.tracks = tracks.clone();
            out.push(Found::Start { tracks, duration });

            return Some(Some(size as usize));
        }

        let mut part = Part { tracks: &self.tracks, start: here, out: Vec::new() };
        for (_, body) in boxes(body).filter(|(kind, _)| kind == b"traf") {
            part.read(body)?;
        }

        let mut cuts = part.out;
        cuts.sort_by_key(|cut| cut.place);
        self.waiting = cuts.into();

        Some(Some(size as usize))
    }
}

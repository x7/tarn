use serde::{Deserialize, Serialize};

const GAP: f64 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Coding {
    H264,
    Aac,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub coding: Coding,
    pub extra: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sample {
    pub decode: f64,
    pub start: f64,
    pub end: f64,
    pub offset: u32,
    pub size: u32,
    pub is_key: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chunk {
    pub id: u64,
    pub setup: u32,
    pub samples: Vec<Sample>,
    pub data: Vec<u8>,
    pub size: usize,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum ReelOrder {
    Setup { is_picture: bool, id: u32, setup: Setup },
    Add { is_picture: bool, chunk: Chunk },
    Cut { is_picture: bool, start: f64, end: f64 },
    Ready { duration: f64 },
    Duration(f64),
    Finish(bool),
}

#[derive(Default)]
pub struct Reel {
    pub chunks: Vec<Chunk>,
    ranges: Vec<(f64, f64)>,
    pub bytes: usize,
}

fn joined(mut spans: Vec<(f64, f64)>, gap: f64) -> Vec<(f64, f64)> {
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (start, end) in spans {
        match out.last_mut().filter(|last| start <= last.1 + gap) {
            Some(last) => last.1 = last.1.max(end),
            None => out.push((start, end)),
        }
    }

    out
}

fn covers(spans: &[(f64, f64)], time: f64) -> bool {
    let after = spans.partition_point(|span| span.0 <= time);

    after > 0 && spans[after - 1].1 > time
}

pub fn shared(first: &[(f64, f64)], second: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let overlap = |a: &(f64, f64), b: &(f64, f64)| (a.0.max(b.0), a.1.min(b.1));

    first.iter().flat_map(|a| second.iter().map(move |b| overlap(a, b))).filter(|(start, end)| end > start).collect()
}

impl Chunk {
    fn decode_start(&self) -> f64 {
        self.samples.first().map_or(f64::INFINITY, |sample| sample.decode)
    }
}

impl Reel {
    pub fn ranges(&self) -> &[(f64, f64)] {
        &self.ranges
    }

    pub fn add(&mut self, chunk: Chunk) {
        if chunk.samples.is_empty() {
            return;
        }

        let spans = joined(chunk.samples.iter().map(|sample| (sample.start, sample.end)).collect(), 0.0);
        self.erase(&spans);
        let at = self.chunks.partition_point(|known| known.decode_start() <= chunk.decode_start());
        self.chunks.insert(at, chunk);
        self.settle();
    }

    pub fn cut(&mut self, start: f64, end: f64) {
        self.erase(&[(start, end)]);
        self.settle();
    }

    fn erase(&mut self, spans: &[(f64, f64)]) {
        let mut is_broken = false;
        for chunk in &mut self.chunks {
            chunk.samples.retain(|sample| {
                let is_covered = covers(spans, (sample.start + sample.end) / 2.0);
                is_broken = is_covered || is_broken && !sample.is_key;

                !is_broken
            });
        }

        self.chunks.retain(|chunk| !chunk.samples.is_empty());
    }

    fn settle(&mut self) {
        let spans = self.chunks.iter().flat_map(|chunk| joined(chunk.samples.iter().map(|sample| (sample.start, sample.end)).collect(), GAP));
        self.ranges = joined(spans.collect(), GAP);
        self.bytes = self.chunks.iter().map(|chunk| chunk.size).sum();
    }

    pub fn end(&self) -> f64 {
        self.ranges.last().map_or(0.0, |range| range.1)
    }

    pub fn drop_before(&mut self, time: f64) -> Option<f64> {
        let keys = self.chunks.iter().flat_map(|chunk| &chunk.samples).filter(|sample| sample.is_key && sample.start <= time);
        let edge = keys.map(|sample| sample.start).fold(f64::NEG_INFINITY, f64::max);
        let first = self.ranges.first().map_or(f64::INFINITY, |range| range.0);
        if edge <= first {
            return None;
        }

        self.cut(f64::NEG_INFINITY, edge);

        Some(edge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(id: u64, starts: &[f64], keys: &[usize]) -> Chunk {
        let sample = |(index, start): (usize, &f64)| Sample {
            decode: starts[0] + index as f64 * 0.1,
            start: *start,
            end: start + 0.1,
            offset: 0,
            size: 10,
            is_key: keys.contains(&index),
        };

        Chunk { id, setup: 1, samples: starts.iter().enumerate().map(sample).collect(), data: Vec::new(), size: starts.len() * 10 }
    }

    #[test]
    fn new_samples_replace_the_old_ones() {
        let mut reel = Reel::default();
        reel.add(chunk(1, &[0.0, 0.3, 0.1], &[0]));
        reel.add(chunk(2, &[0.2, 0.4], &[]));
        assert_eq!(reel.chunks.iter().map(|chunk| chunk.samples.len()).sum::<usize>(), 5);
        assert_eq!(reel.ranges().len(), 1);

        reel.add(chunk(3, &[2.0, 2.1, 2.2, 2.3], &[0, 3]));
        assert_eq!(reel.ranges().len(), 2);
        reel.cut(2.06, 2.19);
        let left: Vec<f64> = reel.chunks.last().unwrap().samples.iter().map(|sample| sample.start).collect();
        assert_eq!(left, [2.0, 2.3]);
        assert_eq!(reel.drop_before(2.2), Some(2.0));
        assert_eq!(reel.ranges()[0].0, 2.0);
        assert_eq!(shared(&[(0.0, 2.0), (3.0, 5.0)], &[(1.0, 4.0)]), [(1.0, 2.0), (3.0, 4.0)]);
    }
}

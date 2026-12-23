use std::io;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::sandbox::{Shared, shared_memory};

const NAP: Duration = Duration::from_micros(200);

pub struct Surface {
    memory: Shared,
    pub width: usize,
    pub height: usize,
}

impl Surface {
    fn bytes(width: usize, height: usize) -> usize {
        (width * height + 1) * 4
    }

    pub fn make(width: usize, height: usize) -> io::Result<(Surface, OwnedFd)> {
        let file = shared_memory(Surface::bytes(width, height))?;
        let surface = Surface::map(&file, width, height)?;

        Ok((surface, file))
    }

    pub fn map(file: &OwnedFd, width: usize, height: usize) -> io::Result<Surface> {
        let memory = Shared::map(file, Surface::bytes(width, height))?;

        Ok(Surface { memory, width, height })
    }

    pub fn pixels(&self) -> &[u32] {
        &self.memory.words()[..self.width * self.height]
    }

    fn strokes(&self) -> &AtomicU32 {
        unsafe { AtomicU32::from_ptr(self.memory.bytes().cast::<u32>().add(self.width * self.height)) }
    }

    pub fn tally(&self) -> u32 {
        self.strokes().load(Ordering::SeqCst)
    }

    pub fn is_busy(&self) -> bool {
        !self.tally().is_multiple_of(2)
    }

    pub fn is_steady_since(&self, tally: u32) -> bool {
        tally.is_multiple_of(2) && self.tally() == tally
    }

    pub fn steady_copy(&self, patience: Duration) -> Vec<u32> {
        let start = Instant::now();
        loop {
            self.wait_for_calm(patience);
            let tally = self.tally();
            let copy = self.pixels().to_vec();
            if self.is_steady_since(tally) || start.elapsed() >= patience {
                return copy;
            }
        }
    }

    pub fn paint(&mut self, draw: impl FnOnce(&mut [u32])) {
        let size = self.width * self.height;
        self.strokes().fetch_or(1, Ordering::SeqCst);
        draw(&mut self.memory.words_mut()[..size]);
        self.strokes().fetch_add(1, Ordering::SeqCst);
    }

    pub fn wait_for_calm(&self, patience: Duration) {
        let start = Instant::now();
        while self.is_busy() && start.elapsed() < patience {
            std::thread::sleep(NAP);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Surface;

    #[test]
    fn others_see_when_a_picture_is_unfinished() {
        let (mut ours, file) = Surface::make(4, 2).unwrap();
        let theirs = Surface::map(&file, 4, 2).unwrap();
        let before = theirs.tally();
        assert!(theirs.is_steady_since(before));
        ours.paint(|pixels| {
            assert_eq!(pixels.len(), 8);
            pixels.fill(7);
            assert!(theirs.is_busy());
        });

        assert!(!theirs.is_busy());
        assert!(!theirs.is_steady_since(before));
        assert_eq!(theirs.steady_copy(super::NAP), [7; 8]);
        assert_eq!(theirs.pixels(), [7; 8]);
    }
}

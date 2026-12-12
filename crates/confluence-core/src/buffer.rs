//! Preallocated planar audio buffer used on both sides of the engine.

/// `channels` planar channels of up to `capacity` frames each, stored contiguously.
/// `frames()` is the number of valid frames in the current block.
pub struct PlanarBuffer {
    data: Box<[f32]>,
    channels: usize,
    capacity: usize,
    frames: usize,
}

impl PlanarBuffer {
    pub fn new(channels: usize, capacity: usize) -> Self {
        Self { data: vec![0.0; channels * capacity].into_boxed_slice(), channels, capacity, frames: capacity }
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn frames(&self) -> usize {
        self.frames
    }

    /// Sets the valid block length, clamped to `capacity`.
    pub fn set_frames(&mut self, frames: usize) {
        self.frames = frames.min(self.capacity);
    }

    /// The valid frames of channel `ch`. Panics if `ch >= channels()`.
    pub fn channel(&self, ch: usize) -> &[f32] {
        let start = ch * self.capacity;
        &self.data[start..start + self.frames]
    }

    /// The valid frames of channel `ch`, mutably. Panics if `ch >= channels()`.
    pub fn channel_mut(&mut self, ch: usize) -> &mut [f32] {
        let start = ch * self.capacity;
        &mut self.data[start..start + self.frames]
    }

    /// Two channels at once, mutably (a stereo pair). Panics if `a == b` or
    /// either is out of range.
    pub fn channel_pair_mut(&mut self, a: usize, b: usize) -> (&mut [f32], &mut [f32]) {
        assert!(a != b && a < self.channels && b < self.channels);
        let frames = self.frames;
        let cap = self.capacity;
        let (lo, hi) = if a < b { (a, b) } else { (b, a) };
        let (head, tail) = self.data.split_at_mut(hi * cap);
        let first = &mut head[lo * cap..lo * cap + frames];
        let second = &mut tail[..frames];
        if a < b {
            (first, second)
        } else {
            (second, first)
        }
    }

    /// Zeroes the valid frames of every channel.
    pub fn clear(&mut self) {
        for ch in 0..self.channels {
            self.channel_mut(ch).fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_independent_and_sized_by_frames() {
        let mut b = PlanarBuffer::new(2, 8);
        b.set_frames(4);
        b.channel_mut(1).fill(1.0);
        assert_eq!(b.channel(0), &[0.0; 4]);
        assert_eq!(b.channel(1), &[1.0; 4]);
        b.set_frames(100);
        assert_eq!(b.frames(), 8);
    }

    #[test]
    fn a_pair_is_written_in_either_order() {
        let mut b = PlanarBuffer::new(3, 4);
        b.set_frames(3);
        let (l, r) = b.channel_pair_mut(2, 0);
        l.copy_from_slice(&[1.0, 2.0, 3.0]);
        r.copy_from_slice(&[4.0, 5.0, 6.0]);
        assert_eq!(b.channel(2), &[1.0, 2.0, 3.0]);
        assert_eq!(b.channel(0), &[4.0, 5.0, 6.0]);
        let (x, y) = b.channel_pair_mut(0, 1);
        x[0] = 7.0;
        y[0] = 8.0;
        assert_eq!((b.channel(0)[0], b.channel(1)[0]), (7.0, 8.0));
    }
}

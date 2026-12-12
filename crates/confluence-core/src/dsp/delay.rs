//! A fixed-capacity delay line: the workhorse of any effect that looks back
//! in time (STFT rings, combs, look-ahead). Its buffer is allocated once, in
//! [`DelayLine::new`]; pushing and popping never allocate.

/// A ring of `capacity` samples, oldest first from [`get`](Self::get).
pub struct DelayLine {
    buf: Box<[f32]>,
    /// Index of the oldest sample.
    head: usize,
    len: usize,
}

impl DelayLine {
    pub fn new(capacity: usize) -> Self {
        DelayLine { buf: vec![0.0; capacity.max(1)].into_boxed_slice(), head: 0, len: 0 }
    }

    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Samples it can still take before the oldest are overwritten.
    pub fn room(&self) -> usize {
        self.capacity() - self.len
    }

    /// Appends `x`; when full, the oldest sample is dropped.
    pub fn push(&mut self, x: f32) {
        let cap = self.capacity();
        if self.len == cap {
            self.buf[self.head] = x;
            self.head = (self.head + 1) % cap;
        } else {
            let i = (self.head + self.len) % cap;
            self.buf[i] = x;
            self.len += 1;
        }
    }

    /// Removes and returns the oldest sample.
    pub fn pop(&mut self) -> Option<f32> {
        if self.len == 0 {
            return None;
        }
        let x = self.buf[self.head];
        self.head = (self.head + 1) % self.capacity();
        self.len -= 1;
        Some(x)
    }

    /// The sample `age` places back from the oldest (`0` is the oldest).
    pub fn get(&self, age: usize) -> Option<f32> {
        if age >= self.len {
            return None;
        }
        Some(self.buf[(self.head + age) % self.capacity()])
    }

    /// The newest sample.
    pub fn last(&self) -> Option<f32> {
        self.len.checked_sub(1).and_then(|i| self.get(i))
    }

    /// Forgets every sample (the next push starts a fresh run).
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// `x` delayed by `frames`: pushes `x` and returns the sample that left.
    pub fn delay(&mut self, x: f32, frames: usize) -> f32 {
        self.push(x);
        if self.len > frames {
            self.pop().unwrap_or(0.0)
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_behaves_like_a_shift_register() {
        let mut d = DelayLine::new(3);
        for x in [1.0, 2.0, 3.0] {
            d.push(x);
        }
        assert_eq!((d.len(), d.room()), (3, 0));
        assert_eq!((d.get(0), d.get(1), d.get(2), d.get(3)), (Some(1.0), Some(2.0), Some(3.0), None));
        d.push(4.0); // full: 1.0 falls off
        assert_eq!((d.pop(), d.pop(), d.pop(), d.pop()), (Some(2.0), Some(3.0), Some(4.0), None));
    }

    #[test]
    fn a_delay_is_the_sample_from_frames_ago() {
        let mut d = DelayLine::new(4);
        assert_eq!(d.delay(1.0, 2), 0.0);
        assert_eq!(d.delay(2.0, 2), 0.0);
        assert_eq!(d.delay(3.0, 2), 1.0);
        assert_eq!(d.delay(4.0, 2), 2.0);
    }

    #[test]
    fn a_wrapped_ring_keeps_order() {
        let mut d = DelayLine::new(4);
        for x in 0..6 {
            d.push(x as f32);
        }
        let out: Vec<f32> = std::iter::from_fn(|| d.pop()).collect();
        assert_eq!(out, vec![2.0, 3.0, 4.0, 5.0]);
    }

    #[test]
    fn a_zero_capacity_line_still_works() {
        let mut d = DelayLine::new(0);
        d.push(1.0);
        assert_eq!(d.pop(), Some(1.0));
        assert_eq!(d.pop(), None);
    }
}

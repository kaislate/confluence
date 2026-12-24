//! What comes into an instrument goes on past it: the instrument plays on top.

use confluence_core::processor::BusIo;

/// Carries a bus's sends to its returns beside an instrument, as late as the
/// instrument runs, so both stay together and switching it off or on is only
/// its own sound going and coming. Allocated once, when the plugin is loaded.
pub(crate) struct Through {
    /// Per channel, the sends of the last `latency` samples (empty without).
    late: Vec<Box<[f32]>>,
    at: usize,
}

impl Through {
    pub(crate) fn new(channels: usize, latency: u32) -> Through {
        let ring = || vec![0.0; latency as usize].into_boxed_slice();
        Through { late: if latency > 0 { (0..channels).map(|_| ring()).collect() } else { Vec::new() }, at: 0 }
    }

    /// Returns = sends + `played`, whose missing channels are silent.
    pub(crate) fn mix(&mut self, io: &mut BusIo<'_>, played: Option<&Vec<Vec<f32>>>, frames: usize) {
        for c in 0..io.channels() {
            let (send, ret) = io.split(c);
            match self.late.get_mut(c) {
                Some(ring) => {
                    let mut at = self.at;
                    for (y, x) in ret.iter_mut().zip(send) {
                        *y = std::mem::replace(&mut ring[at], *x);
                        at = (at + 1) % ring.len();
                    }
                }
                None => ret.copy_from_slice(send),
            }
            if let Some(ch) = played.and_then(|p| p.get(c)) {
                for (y, x) in ret.iter_mut().zip(&ch[..frames.min(ch.len())]) {
                    *y += *x;
                }
            }
        }
        if let Some(ring) = self.late.first() {
            self.at = (self.at + io.frames()) % ring.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use confluence_core::buffer::PlanarBuffer;

    #[test]
    fn what_comes_in_goes_on_as_late_as_the_instrument() {
        let mut t = Through::new(1, 3);
        let mut sends = PlanarBuffer::new(1, 4);
        let mut returns = PlanarBuffer::new(1, 4);
        let mut heard = Vec::new();
        for block in 0..3 {
            for (i, x) in sends.channel_mut(0).iter_mut().enumerate() {
                *x = (block * 4 + i + 1) as f32;
            }
            t.mix(&mut BusIo::new(&sends, 0, &mut returns, 0, 1), Some(&vec![vec![100.0; 4]]), 4);
            heard.extend(returns.channel(0).iter().map(|y| y - 100.0));
        }
        assert_eq!(heard, [0.0, 0.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
    }

    #[test]
    fn channels_the_instrument_does_not_have_go_on_alone() {
        let mut t = Through::new(2, 0);
        let mut sends = PlanarBuffer::new(2, 4);
        let mut returns = PlanarBuffer::new(2, 4);
        sends.channel_mut(1).fill(0.5);
        t.mix(&mut BusIo::new(&sends, 0, &mut returns, 0, 2), Some(&vec![vec![0.25; 4]]), 4);
        assert_eq!((returns.channel(0)[0], returns.channel(1)[3]), (0.25, 0.5));
    }
}

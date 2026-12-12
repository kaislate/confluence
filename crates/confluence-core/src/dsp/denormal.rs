//! Denormal guards: subnormal floats make feedback paths run hundreds of
//! times slower on some CPUs. Signal values this small are inaudible, so they
//! are flushed to zero.

/// Values below this magnitude are flushed to zero (about -400 dBFS).
pub const DENORMAL_FLOOR: f32 = 1.0e-20;

/// `x`, or zero when it is subnormal-sized (or not finite and tiny).
#[inline]
pub fn flush_denormal(x: f32) -> f32 {
    if x.abs() < DENORMAL_FLOOR {
        0.0
    } else {
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_values_become_zero_and_normal_ones_do_not() {
        assert_eq!(flush_denormal(1.0e-30), 0.0);
        assert_eq!(flush_denormal(-1.0e-30), 0.0);
        assert_eq!(flush_denormal(0.0), 0.0);
        assert_eq!(flush_denormal(1.0e-6), 1.0e-6);
        assert_eq!(flush_denormal(-0.5), -0.5);
    }
}

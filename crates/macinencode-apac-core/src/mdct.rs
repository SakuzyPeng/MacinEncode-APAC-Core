//! Forward lapped transform. DCT-IV is symmetric; the time fold is
//! the transpose of the IMDCT's signed extension. All arithmetic is f64.
use crate::{FRAME, tables::*, window::Block};

pub(crate) struct Transform {
    pub sine: &'static [f64],
    phases: &'static [[f64; 2]],
    roots: &'static [[f64; 2]],
}

pub(crate) const LONG_WINDOW: Transform = Transform {
    sine: &SINE_1024,
    phases: &MOD_1024,
    roots: &TWIDDLE_1024,
};

const SHORT_WINDOW: Transform = Transform {
    sine: &SINE_128,
    phases: &MOD_128,
    roots: &TWIDDLE_128,
};

// Rising half for a stop; its mirror is the falling half for a start.
const BRIDGE: [f64; FRAME] = {
    let mut window = [0.; FRAME];
    let mut i = 448;
    while i < 576 {
        window[i] = SINE_128[i - 448];
        i += 1;
    }
    while i < FRAME {
        window[i] = 1.;
        i += 1;
    }
    window
};

pub(crate) fn analyze(block: Block, pcm: &[f32], spectrum: &mut [f64; FRAME]) {
    if block == Block::Short {
        for (i, out) in spectrum.as_chunks_mut::<128>().0.iter_mut().enumerate() {
            let start = 448 + i * 128;
            SHORT_WINDOW.analyze(&pcm[start..start + 256], &SINE_128, &SINE_128, out);
        }
    } else {
        let left = if block == Block::Stop {
            &BRIDGE
        } else {
            &SINE_1024
        };
        let right = if block == Block::Start {
            &BRIDGE
        } else {
            &SINE_1024
        };
        LONG_WINDOW.analyze(pcm, left, right, spectrum);
    }
}

impl Transform {
    // DCT-IV of length N via N/2 complex samples. Rotate directly into
    // bit-reversed order, then perform a radix-2 decimation-in-time FFT.
    fn dct4(&self, x: &mut [f64]) {
        let n = x.len();
        let count = n / 2;
        let mut scratch = [[0.0; 2]; FRAME / 2];
        let z = &mut scratch[..count];
        for (i, &[sin, cos]) in self.phases.iter().enumerate() {
            let (a, b) = (x[2 * i], x[n - 1 - 2 * i]);
            z[i.reverse_bits() >> (usize::BITS - count.trailing_zeros())] =
                [a * cos + b * sin, b * cos - a * sin];
        }
        let mut half = 1;
        while half < count {
            let stride = count / (half * 2);
            for block in z.chunks_exact_mut(half * 2) {
                let (even, odd) = block.split_at_mut(half);
                for (i, (a, b)) in even.iter_mut().zip(odd).enumerate() {
                    let [cos, sin] = self.roots[i * stride];
                    let (re, im) = (b[0] * cos - b[1] * sin, b[0] * sin + b[1] * cos);
                    *b = [a[0] - re, a[1] - im];
                    a[0] += re;
                    a[1] += im;
                }
            }
            half *= 2;
        }
        for (i, (&[sin, cos], &[re, im])) in self.phases.iter().zip(z.iter()).enumerate() {
            x[2 * i] = re * cos + im * sin;
            x[n - 1 - 2 * i] = re * sin - im * cos;
        }
    }

    /// Analyze two consecutive hops, with independent left/right half windows.
    fn analyze(&self, pcm: &[f32], left: &[f64], right: &[f64], out: &mut [f64]) {
        let n = self.sine.len();
        debug_assert_eq!(out.len(), n);
        debug_assert_eq!(pcm.len(), 2 * n);
        // Synthesis uses 1 / (N * 32768), hence 2 * 32768 here.
        for i in 0..n / 2 {
            let a = f64::from(pcm[i]) * left[i];
            let b = f64::from(pcm[n - 1 - i]) * left[n - 1 - i];
            let c = f64::from(pcm[n + i]) * right[n - 1 - i];
            let d = f64::from(pcm[2 * n - 1 - i]) * right[i];
            out[n / 2 + i] = (a - b) * 65536.;
            out[n / 2 - 1 - i] = (-c - d) * 65536.;
        }
        self.dct4(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn matches_direct_definition() {
        let t = &LONG_WINDOW;
        let x: Vec<_> = (0..2048)
            .map(|i| ((i * 47 % 73) as f32 - 36.) / 37.)
            .collect();
        let mut out = [0.; FRAME];
        t.analyze(&x, t.sine, t.sine, &mut out);
        for k in [0, 1, 17, 101, 511, 512, 831, 1023] {
            let reference: f64 = x
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let theta = PI * (i as f64 + 0.5) / 2048.;
                    f64::from(p) * theta.sin() * ((2. * theta + PI / 2.) * (k as f64 + 0.5)).cos()
                })
                .sum();
            assert!((out[k] / 65536. - reference).abs() < 1e-9, "bin {k}");
        }
    }
}

#[cfg(test)]
mod reconstruction {
    // An independent direct IMDCT with a cosine grid, no FFT, no quantizer
    // and no use of the forward window coefficients.
    use super::*;
    use std::f64::consts::PI;

    fn half(i: usize, n: usize, steep: bool) -> f64 {
        let (i, n) = if steep {
            match i {
                ..448 => return 0.,
                448..576 => (i - 448, 128),
                _ => return 1.,
            }
        } else {
            (i, n)
        };
        (PI * (i as f64 + 0.5) / (2 * n) as f64).sin()
    }

    fn inverse(x: &[f64], time: &mut [f64], block: Block) {
        let n = x.len();
        let grid: Vec<_> = (0..8 * n)
            .map(|i| (PI * i as f64 / (4 * n) as f64).cos())
            .collect();
        for (i, y) in time.iter_mut().enumerate() {
            let a = 2 * i + 1 + n;
            let mut sum = 0.;
            for (k, &v) in x.iter().enumerate() {
                sum += v * grid[a * (2 * k + 1) % (8 * n)];
            }
            let win = if i < n {
                half(i, n, block == Block::Stop)
            } else {
                half(2 * n - 1 - i, n, block == Block::Start)
            };
            *y += sum * win / (n as f64 * 32768.);
        }
    }

    #[test]
    fn tdac_through_both_transition_windows() {
        use Block::*;
        let sequence = [
            Long, Long, Start, Short, Short, Stop, Start, Short, Stop, Long,
        ];
        let n = (sequence.len() + 1) * FRAME;
        let source: Vec<_> = (0..n)
            .map(|i| (((i * 1297) % 193) as f32 - 96.) / 101.)
            .collect();
        let mut out = vec![0.; n];
        for (i, block) in sequence.into_iter().enumerate() {
            let base = i * FRAME;
            let mut spectrum = [0.; FRAME];
            analyze(block, &source[base..base + 2 * FRAME], &mut spectrum);
            if block == Short {
                for (k, part) in spectrum.as_chunks::<128>().0.iter().enumerate() {
                    let start = base + 448 + k * 128;
                    inverse(part, &mut out[start..start + 256], block);
                }
            } else {
                inverse(&spectrum, &mut out[base..base + 2 * FRAME], block);
            }
        }
        let maximum = (FRAME..n - FRAME)
            .map(|i| (f64::from(source[i]) - out[i]).abs())
            .fold(0., f64::max);
        assert!(maximum < 1e-11, "peak reconstruction error {maximum:e}");
    }
}

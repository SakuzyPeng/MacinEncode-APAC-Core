//! Forward-frequency temporal noise shaping. Each active window has
//! one lattice, reset at its lower band. Use the transmitted (quantized)
//! reflection coefficients for analysis as well as trial reconstruction.
use crate::{FRAME, analysis::Channel, bits::Bits, window::Block};

include!(concat!(env!("OUT_DIR"), "/tns.rs"));

const MAX_ORDER: usize = 12;
#[derive(Clone, Copy, Default)]
struct Filter {
    q: [i8; MAX_ORDER],
    order: usize,
}

fn reflection(q: i8) -> f64 {
    REFLECTION[(q + 8) as usize]
}

impl Filter {
    fn coefficients(&self) -> [f64; MAX_ORDER] {
        self.q.map(reflection)
    }

    /// Exact inverse of the synthesis lattice in real arithmetic. Each
    /// old backward error is consumed before the new one overwrites it.
    fn predict(&self, input: &mut [f64]) {
        let k = self.coefficients();
        let mut state = [0.; MAX_ORDER];
        for sample in input {
            let mut f = *sample;
            let mut b = f;
            for j in 0..self.order {
                let old = state[j];
                state[j] = b;
                b = old + k[j] * f;
                f += k[j] * old;
            }
            *sample = f;
        }
    }

    fn restore(&self, input: &mut [f32]) {
        let k = self.coefficients();
        let mut state = [0.; MAX_ORDER];
        for sample in input {
            let mut f = f64::from(*sample);
            for j in (0..self.order).rev() {
                f -= k[j] * state[j];
                if j + 1 < self.order {
                    state[j + 1] = state[j] + k[j] * f;
                }
            }
            state[0] = f;
            *sample = f as f32;
        }
    }

    fn width(&self) -> u8 {
        if self.q[..self.order].iter().all(|q| (-4..=3).contains(q)) {
            3
        } else {
            4
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Tns {
    filters: [Filter; 8],
    top: usize,
    bottom: usize,
}

/// Levinson recursion on a band-normalized spectrum. The autocorrelation
/// has diagonal loading and a lag window so that a single sinusoid cannot
/// produce a nearly singular predictor.
fn analyze_window(x: &[f64], offsets: &[usize], order: usize) -> Filter {
    let mut normalized = [0.; FRAME];
    let y = &mut normalized[offsets[0]..*offsets.last().unwrap()];
    let region = &x[offsets[0]..*offsets.last().unwrap()];
    let energy = region.iter().map(|v| v * v).sum::<f64>();
    // A normalized tail can look predictable even next to a lone, very
    // large tonal line. Avoid spreading its rounding error through an IIR.
    let peak = region.iter().map(|v| v * v).fold(0., f64::max);
    if energy < y.len() as f64 || peak * 8. > energy {
        return Filter::default();
    }
    for edge in offsets.windows(2) {
        let band = &x[edge[0]..edge[1]];
        let power = band.iter().map(|v| v * v).sum::<f64>() / band.len() as f64;
        let mult = 1. / (power + 1. + energy * 1e-9).sqrt();
        for (j, &v) in band.iter().enumerate() {
            y[edge[0] - offsets[0] + j] = v * mult;
        }
    }
    let mut r = [0.; MAX_ORDER + 1];
    for lag in 0..=order {
        let cross = y[lag..]
            .iter()
            .zip(y.iter())
            .map(|(&a, &b)| a * b)
            .sum::<f64>();
        r[lag] = cross / (1. + 0.002 * (lag * lag) as f64);
    }
    if r[0] < 8. {
        return Filter::default();
    }
    let mut filter = Filter::default();
    let mut lpc = [0.; MAX_ORDER + 1];
    lpc[0] = 1.;
    let mut err = r[0] * 1.01;
    for p in 1..=order {
        let residual = (1..p).fold(r[p], |sum, j| sum + lpc[j] * r[p - j]);
        let k = (-residual / err).clamp(-0.95, 0.95);
        let step = REFLECTION.partition_point(|&v| v < k).clamp(1, 15);
        let index = if k - REFLECTION[step - 1] <= REFLECTION[step] - k {
            step - 1
        } else {
            step
        };
        let q = (index as i8 - 8).clamp(-6, 6);
        filter.q[p - 1] = q;
        let prev = lpc;
        for j in 1..=p {
            lpc[j] = prev[j] + k * prev[p - j];
        }
        err *= 1. - k * k;
        if q != 0 && err < r[0] * 0.77 {
            filter.order = p;
        }
        if err < 0.04 * r[0] {
            break;
        }
    }
    filter
}

impl Tns {
    pub fn analyze(rate: u32, ch: &Channel) -> Self {
        if ch.silent {
            return Self::default();
        }
        let mut t = Self::for_block(rate, ch.block);
        let offsets = &ch.block.offsets()[t.bottom..=t.top];
        let n = FRAME / ch.block.groups();
        for (x, f) in ch.spectrum.chunks_exact(n).zip(&mut t.filters) {
            *f = analyze_window(x, offsets, if n == 128 { 7 } else { MAX_ORDER });
        }
        t
    }
    pub fn effective(&self, max_sfb: usize) -> bool {
        self.count() == 0 || self.bottom < max_sfb
    }
    /// Permit redistribution within the shaped region, bounded in
    /// each individual band and in total (including inverse CAC/TNS).
    pub fn allows(&self, ch: &Channel, y: &[f32; FRAME]) -> bool {
        let offsets = ch.block.offsets();
        let n = FRAME / ch.block.groups();
        let bands = offsets.len() - 1;
        for (window, f) in self.filters[..ch.block.groups()].iter().enumerate() {
            if f.order == 0 {
                continue;
            }
            let mut total = 0.;
            let mut budget = 0.;
            for b in self.bottom..self.top {
                let lines = window * n + offsets[b]..window * n + offsets[b + 1];
                let sum = y[lines.clone()]
                    .iter()
                    .zip(&ch.spectrum[lines])
                    .map(|(&v, &original)| (f64::from(v) - original).powi(2))
                    .sum::<f64>();
                let limit = ch.limits[window * bands + b];
                if !sum.is_finite() || sum > limit * 8. {
                    return false;
                }
                total += sum;
                budget += limit;
            }
            if total > budget * 1.25 {
                return false;
            }
        }
        true
    }

    fn for_block(rate: u32, block: Block) -> Self {
        // The lower edge is near 1.5 kHz on both grids. The high edge
        // follows the sampled layout and is clipped to the coded bands.
        let (bottom, top) = if block == Block::Short {
            (2, 14)
        } else if rate == 44100 {
            (13, LONG_44100)
        } else {
            (13, LONG_48000)
        };
        Self {
            bottom,
            top,
            ..Self::default()
        }
    }
    pub fn count(&self) -> usize {
        self.filters.iter().filter(|f| f.order != 0).count()
    }
    pub fn predict(&self, ch: &mut Channel) {
        self.filter(ch);
        self.attenuate(ch);
    }
    pub fn filter(&self, ch: &mut Channel) {
        let offsets = ch.block.offsets();
        let n = FRAME / ch.block.groups();
        for (x, f) in ch.spectrum.chunks_exact_mut(n).zip(&self.filters) {
            if f.order > 0 {
                f.predict(&mut x[offsets[self.bottom]..offsets[self.top]]);
            }
        }
    }

    /// Scale the current trial's limits, never the previous trial's.
    pub fn attenuate(&self, ch: &mut Channel) {
        let bands = ch.block.offsets().len() - 1;
        for (i, f) in self.filters.iter().enumerate() {
            if f.order > 0 {
                let attenuation = f.coefficients()[..f.order]
                    .iter()
                    .map(|k| 1. - k * k)
                    .product::<f64>()
                    .sqrt();
                for limit in &mut ch.limits[i * bands + self.bottom..i * bands + self.top] {
                    *limit *= attenuation;
                }
            }
        }
    }
    pub fn restore(&self, block: Block, max_sfb: usize, out: &mut [f32; FRAME]) {
        let offsets = block.offsets();
        if max_sfb <= self.bottom {
            return;
        }
        for (x, f) in out
            .chunks_exact_mut(FRAME / block.groups())
            .zip(&self.filters)
        {
            if f.order > 0 {
                f.restore(&mut x[offsets[self.bottom]..offsets[self.top.min(max_sfb)]]);
            }
        }
    }

    /// Bit count includes the channel presence flag and all empty windows.
    pub fn bits(&self, block: Block) -> usize {
        if self.count() == 0 {
            return 1;
        }
        let short = block == Block::Short;
        let mut bits = 1 + if short { 8 } else { 2 };
        for f in &self.filters[..block.groups()] {
            if f.order > 0 {
                bits += if short { 10 } else { 14 };
                bits += f.order * usize::from(f.width());
            }
        }
        bits
    }
    pub fn write(&self, w: &mut Bits, block: Block) {
        let start = w.len_bits();
        let present = self.count() != 0;
        w.put(u32::from(present), 1);
        if !present {
            return;
        }
        let short = block == Block::Short;
        let length = block.offsets().len() - 1 - self.bottom;
        for f in &self.filters[..block.groups()] {
            w.put(u32::from(f.order > 0), if short { 1 } else { 2 });
            if f.order == 0 {
                continue;
            }
            w.put(1, 1); // 4-bit resolution
            w.put(length as u32, if short { 4 } else { 6 });
            w.put(f.order as u32, if short { 3 } else { 5 });
            w.put(0, 1); // ascending
            let width = f.width();
            w.put(u32::from(width == 3), 1);
            for &q in &f.q[..f.order] {
                w.put(q as u32 & ((1 << width) - 1), width);
            }
        }
        debug_assert_eq!(w.len_bits() - start, self.bits(block));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example(block: Block, rate: u32) -> Tns {
        let mut t = Tns::for_block(rate, block);
        for i in (0..block.groups()).step_by(2) {
            let q = if i == 2 { [-5, 2, 1] } else { [-2, 3, -1] };
            t.filters[i].q[..3].copy_from_slice(&q);
            t.filters[i].order = 3;
        }
        t
    }

    #[test]
    fn reflection_sign_and_direct_form() {
        for q in -8i8..8 {
            let denominator = if q < 0 { 17. } else { 15. };
            let expected = (std::f64::consts::PI * f64::from(q) / denominator).sin();
            assert!((reflection(q) - expected).abs() < 1e-15);
        }
        let mut f = Filter::default();
        for (i, k) in [-4, 2, -1, 1, 0, 1, -1, 0, 1, 0, 0, -1]
            .into_iter()
            .enumerate()
        {
            f.q[i] = k;
            f.order += 1;
            // Independent direct-form prediction from successive LPC polynomials.
            let mut a = [0.; MAX_ORDER + 1];
            a[0] = 1.;
            for p in 1..=f.order {
                let prev = a;
                for j in 1..=p {
                    a[j] += reflection(f.q[p - 1]) * prev[p - j];
                }
            }
            let x: [f64; 100] = std::array::from_fn(|i| (i * 31 % 197) as f64 / 197. - 0.5);
            let mut y = x;
            f.predict(&mut y);
            for t in 0..x.len() {
                let reference: f64 = (0..=t.min(f.order)).map(|j| x[t - j] * a[j]).sum();
                assert!((y[t] - reference).abs() < 1e-14);
            }
        }
    }

    #[test]
    fn bit_cost_and_roundtrip_over_all_windows() {
        for rate in [44100, 48000] {
            for block in [Block::Long, Block::Start, Block::Short, Block::Stop] {
                let mut ch = Channel {
                    block,
                    spectrum: std::array::from_fn(|i| (i * 73 % 123) as f64 / 128. - 0.5),
                    ..Default::default()
                };
                let orig = ch.spectrum;
                let t = example(block, rate);
                t.predict(&mut ch);
                assert_ne!(ch.spectrum, orig);
                let mut out = ch.spectrum.map(|v| v as f32);
                t.restore(block, block.offsets().len() - 1, &mut out);
                assert!(
                    out.iter()
                        .zip(orig)
                        .all(|(&x, y)| (f64::from(x) - y).abs() < 2e-7)
                );
                let mut w = Bits::default();
                t.write(&mut w, block);
                assert_eq!(t.bits(block), w.len_bits());
                assert_eq!(w.len_bits(), if block == Block::Short { 88 } else { 26 });
                let mut unchanged = out;
                t.restore(block, t.bottom, &mut unchanged);
                assert_eq!(out, unchanged);
            }
        }
    }
}

//! Scale selection in the decoder's reconstruction domain.
use crate::{
    FRAME,
    tables::{GAIN, MAG},
};
use std::ops::Range;

pub(crate) fn lines(offsets: &[usize], index: usize) -> Range<usize> {
    let bands = offsets.len() - 1;
    let base = index / bands * offsets[bands];
    let band = index % bands;
    base + offsets[band]..base + offsets[band + 1]
}
fn gain(sf: i16) -> f64 {
    GAIN[(sf + 256) as usize]
}

/// First gain at or above x. Each power-of-two interval starts on an
/// exact tabulated gain and contains four steps. Use comparisons against
/// those same rounded values, including at ties and at the table ends.
#[inline]
fn lower_bound(x: f64) -> i16 {
    let first = ((x.to_bits() >> 52) as i16 - 1023) * 4 + 100;
    if first < -256 {
        return -256;
    }
    if first > 255 {
        return 256;
    }
    let i = (first + 256) as usize;
    first
        + i16::from(GAIN[i] < x)
        + i16::from(GAIN[i + 1] < x)
        + i16::from(GAIN[i + 2] < x)
        + i16::from(GAIN[i + 3] < x)
}

fn minimum(peak: f64) -> Option<i16> {
    // A band may not silently saturate. Increase the scale until the
    // largest legal escape can represent the peak, or reject the signal.
    let i = GAIN.partition_point(|&g| g * MAG[8191] < peak);
    (i < GAIN.len()).then_some(i as i16 - 256)
}

pub(super) fn inverse(q: i16, sf: i16) -> f32 {
    let value = (MAG[usize::from(q.unsigned_abs())] * gain(sf)) as f32;
    if q < 0 { -value } else { value }
}

/// x is nonnegative. sqrt(sqrt(x)^3) only locates the adjacent pair;
/// the decision uses actual Float32 reconstructions on both sides.
#[cfg(test)]
#[inline]
fn nearest(x: f64, g: f64) -> (i16, f64) {
    adjacent(x, g, power(x / g))
}

#[inline]
fn power(x: f64) -> f64 {
    (x * x.sqrt()).sqrt()
}

#[inline]
fn adjacent(x: f64, g: f64, estimate: f64) -> (i16, f64) {
    let i = (estimate as usize).min(8190);
    let a = (MAG[i] * g) as f32 as f64;
    let b = (MAG[i + 1] * g) as f32 as f64;
    if x - a <= b - x {
        (i as i16, x - a)
    } else {
        (i as i16 + 1, x - b)
    }
}

fn error(x: &[f64], powers: &[f64], sf: i16, cutoff: f64) -> f64 {
    let g = gain(sf);
    let scale = 1. / power(g);
    let mut sum = 0.;
    for (&v, &root) in x.iter().zip(powers) {
        let d = adjacent(v.abs(), g, root * scale).1;
        sum += d * d;
        // A partial sum cannot improve on the best failed scale.
        if sum >= cutoff {
            break;
        }
    }
    sum
}

/// A band may be revisited by multiple rate trials and both CAC attempts.
/// Only complete sums are reusable. A partial failed sum cannot be used
/// under a looser noise budget on the following trial.
struct Band {
    energy: f64,
    peak: f64,
    minimum: i16,
    last: i16,
    scales: [i16; 8],
    errors: [f64; 8],
}

impl Band {
    fn new(x: &[f64], powers: &mut [f64]) -> Option<Self> {
        let mut energy = 0.;
        let mut peak = 0_f64;
        for (&v, root) in x.iter().zip(powers) {
            energy += v * v;
            peak = peak.max(v.abs());
            *root = power(v.abs());
        }
        Some(Self {
            energy,
            peak,
            minimum: minimum(peak)?,
            last: lower_bound(2. * peak) - 1,
            scales: [i16::MIN; 8],
            errors: [0.; 8],
        })
    }

    fn choose(&mut self, x: &[f64], powers: &[f64], common: i16, limit: f64) -> Option<i16> {
        let low = self.minimum.max(common);
        if self.energy <= limit || self.peak <= gain(low) * 0.5 {
            return None;
        }
        let q = (0.38 * (self.energy / limit).sqrt()) as usize;
        let target = (self.energy / x.len() as f64).sqrt() / MAG[q.clamp(1, 8191)];
        let estimate = lower_bound(target);
        let upper = (estimate + 3).min(self.last).max(low);
        // Reconstructed error is not monotonic. Keep the descending order
        // and the strict tie rule even when no scale meets the budget.
        let mut best = (f64::INFINITY, low);
        for sf in (low..=upper).rev() {
            let k = sf as usize & 7;
            let e = if self.scales[k] == sf {
                self.errors[k]
            } else {
                let e = error(x, powers, sf, best.0);
                if e < best.0 {
                    self.scales[k] = sf;
                    self.errors[k] = e;
                }
                e
            };
            if e <= limit {
                return Some(sf);
            }
            if e < best.0 {
                best = (e, sf);
            }
        }
        Some(best.1)
    }
}

/// The original and rotated values are fixed per band for one search.
/// A band that enters or leaves CAC switches between the two entries.
/// The global lower scale bound still depends on the whole trial.
#[derive(Default)]
pub(crate) struct Cache {
    bands: Vec<Option<Band>>,
    powers: Vec<f64>,
}

impl Cache {
    pub fn clear(&mut self) {
        self.bands.clear();
    }

    fn prepare(
        &mut self,
        spectrum: &[f64; FRAME],
        range: Range<usize>,
        index: usize,
    ) -> Option<&mut Band> {
        if self.bands.len() <= index {
            self.bands.resize_with(index + 1, || None);
        }
        let slot = &mut self.bands[index];
        if slot.is_none() {
            self.powers.resize(FRAME, 0.);
            *slot = Some(Band::new(
                &spectrum[range.clone()],
                &mut self.powers[range],
            )?);
        }
        slot.as_mut()
    }
}

/// Active scale factors form a chain across all window groups. Passes in
/// both directions project the targets down onto the +/-60 slope bound.
pub(super) fn select(
    spectrum: &[f64; FRAME],
    offsets: &[usize],
    limits: &[f64],
    scales: &mut [Option<i16>],
    cache: &mut [Cache; 2],
    rotated: &[u8],
) -> Option<()> {
    let mut common = 0;
    for i in 0..scales.len() {
        let c = &mut cache[usize::from(rotated[i] != 0)];
        let band = c.prepare(spectrum, lines(offsets, i), i)?;
        common = common.max(band.minimum);
    }
    let common = common - 60;
    for (i, slot) in scales.iter_mut().enumerate() {
        let c = &mut cache[usize::from(rotated[i] != 0)];
        let range = lines(offsets, i);
        *slot = c.bands[i].as_mut()?.choose(
            &spectrum[range.clone()],
            &c.powers[range],
            common,
            limits[i],
        );
    }
    let mut cap = 255;
    for s in scales.iter_mut().flatten() {
        *s = (*s).min(cap);
        cap = *s + 60;
    }
    cap = 255;
    for s in scales.iter_mut().rev().flatten() {
        *s = (*s).min(cap);
        cap = *s + 60;
    }
    Some(())
}

pub(super) fn apply(x: &[f64], sf: i16, out: &mut [i16], cache: &Cache, start: usize) {
    let g = gain(sf);
    let mult = 1. / power(g);
    for ((&v, q), &root) in x.iter().zip(out).zip(&cache.powers[start..]) {
        debug_assert!(v.abs() <= MAG[8191] * g);
        let m = adjacent(v.abs(), g, root * mult).0;
        *q = if v < 0. { -m } else { m };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::LONG;
    #[test]
    fn cached_bin_locator_matches_direct_scaling_for_all_gains() {
        for grid in [crate::tables::LONG, crate::tables::SHORT] {
            assert!(grid.windows(2).all(|v| v[1] - v[0] <= 96));
        }
        for sf in -256..=255 {
            let g = gain(sf);
            let multiplier = 1. / power(g);
            for pair in MAG.windows(2) {
                let x = pair[0] * g;
                let lo = x as f32 as f64;
                let hi = (pair[1] * g) as f32 as f64;
                let half = 0.5 * (lo + hi);
                for v in [x, lo, half.next_down(), half, half.next_up()] {
                    assert_eq!(nearest(v, g), adjacent(v, g, power(v) * multiplier));
                }
            }
        }
    }

    #[test]
    fn quantizer_uses_decoded_values() {
        assert_eq!(nearest(0.45, 1.).0, 0);
        for sf in [-256, -60, 0, 100, 132, 255] {
            let g = gain(sf);
            for (q, &v) in MAG.iter().enumerate() {
                assert_eq!(nearest(v * g, g).0, q as i16);
                if q == 8191 {
                    continue;
                }
                let a = (v * g) as f32 as f64;
                let b = (MAG[q + 1] * g) as f32 as f64;
                assert_eq!(nearest((a + b) * 0.5, g).0, q as i16);
                assert_eq!(nearest(a * 0.499 + b * 0.501, g).0, q as i16 + 1);
            }
        }
    }
    #[test]
    fn exact_gain_boundaries() {
        for &value in &GAIN {
            for x in [value.next_down(), value, value.next_up()] {
                assert_eq!(
                    lower_bound(x),
                    GAIN.partition_point(|&g| g < x) as i16 - 256
                );
            }
        }
        assert_eq!(lower_bound(0.), -256);
        assert_eq!(lower_bound(f64::MAX), 256);
    }
    #[test]
    fn errors_can_cross_the_threshold_twice() {
        let x = [1., 0., 0., 0.];
        let mut powers = [0.; 4];
        let mut band = Band::new(&x, &mut powers).unwrap();
        let limit = 1e-4;
        assert_eq!(
            [70, 71, 72].map(|s| error(&x, &powers, s, f64::INFINITY) <= limit),
            [true, false, true]
        );
        for v in [limit, 1e-9, 1e-2, limit] {
            let cached = band.choose(&x, &powers, -60, v);
            let fresh = Band::new(&x, &mut powers)
                .unwrap()
                .choose(&x, &powers, -60, v);
            assert_eq!(cached, fresh);
        }
        assert_eq!(band.choose(&x, &powers, -60, limit), Some(72));
    }
    #[test]
    fn differential_chain_and_headroom() {
        let mut x = [0.; FRAME];
        for i in [0, 1, 15, 20, 42, 48] {
            x[LONG[i]] = if i % 2 == 0 { 12.0 } else { 4.1e8 };
        }
        let mut scales = [None; 49];
        select(
            &x,
            LONG,
            &[0.0001; 49],
            &mut scales,
            &mut Default::default(),
            &[0; 49],
        )
        .unwrap();
        let active: Vec<_> = scales.iter().flatten().copied().collect();
        assert!(active.windows(2).all(|w| (w[0] - w[1]).abs() <= 60));
        assert_eq!(active.len(), 6);
        for (i, s) in scales.into_iter().enumerate() {
            if let Some(sf) = s {
                assert!(gain(sf) * MAG[8191] >= x[LONG[i]]);
            }
        }
        assert_eq!(minimum(MAG[8191] * gain(255)), Some(255));
        assert!(minimum(MAG[8191] * gain(255) * 1.001).is_none());
    }
}

//! Per-speaker, per-window noise budgets in *squared MDCT units*.
//!
//! This is an encoder policy, not an APAC decoding requirement. It combines
//! concentration, simultaneous masking, a frequency-dependent floor and a
//! cap on the rise in permitted noise at an onset. No samples are modified.
use crate::FRAME;

const MAX: usize = 49;

#[derive(Clone, Copy, Default)]
struct Band {
    up: f64,
    down: f64,
    weight: f64,
}

pub(crate) struct Model {
    bands: [Band; MAX],
}
impl Model {
    pub fn new(rate: u32, offsets: &[usize]) -> Self {
        let n = *offsets.last().unwrap();
        let hz = rate as f64 / (2 * n) as f64;
        let mut bands = [Band::default(); MAX];
        let mut previous = 0.;
        for (i, edges) in offsets.windows(2).enumerate() {
            let f = (edges[0] + edges[1]) as f64 * 0.5 * hz;
            // A widening auditory bandwidth. Upward masking falls off more
            // slowly than downward masking; neither crosses channel boundaries.
            let d = (f - previous) / (110. + 0.08 * (f + previous));
            let high = f / 18000.;
            bands[i] = Band {
                up: 1. / (1. + 1.5 * d).powi(3),
                down: 1. / (1. + 2.1 * d).powi(4),
                weight: 0.65 + 0.45 * f / (f + 1200.) + high.powi(4),
            };
            previous = f;
        }
        Self { bands }
    }

    fn window(&self, state: &mut History, values: &[f64], offsets: &[usize], out: &mut [f64]) {
        let n = values.len();
        let bands = out.len();
        let mut density = [0.; MAX];
        let mut noise_like = [0.; MAX];
        let mut strongest = 0_f64;
        let mut sum = 0.;
        for (b, edges) in offsets.windows(2).enumerate() {
            let x = &values[edges[0]..edges[1]];
            let (mut energy, mut peak, mut l1) = (0., 0_f64, 0.);
            for &v in x {
                let power = v * v;
                energy += power;
                l1 += v.abs();
                peak = peak.max(power);
            }
            if energy == 0. {
                continue;
            }
            let width = x.len() as f64;
            sum += energy;
            strongest = strongest.max(peak);
            density[b] = energy / width;
            // A concentrated sinusoid tolerates less error than noise with
            // the same band energy. Both estimates are scale independent.
            let flat = l1 * l1 / (width * energy);
            let crest = (width * peak / energy - 1.) / (width - 1.);
            noise_like[b] = (1.5 * flat).min(1.) * (1. - crest).powi(3);
        }

        let mut spread = [0.; MAX];
        for b in 1..bands {
            spread[b] = self.bands[b].up * density[b - 1].max(spread[b - 1]);
        }
        let mut higher = 0_f64;
        for b in (1..bands).rev() {
            higher = self.bands[b].down * higher.max(density[b]);
            spread[b - 1] = spread[b - 1].max(higher);
        }

        let mean = sum / n as f64;
        let concentration = if sum == 0. { 0. } else { strongest / sum };
        let broadband = 1. / (1. + 400. * concentration * concentration);
        let same_grid = state.lines == n;
        state.lines = n;
        for (b, limit) in out.iter_mut().enumerate() {
            let weight = self.bands[b].weight;
            let local = density[b] * (1.6e-8 + 1.1e-5 * weight * noise_like[b] * broadband);
            let masked = (spread[b] * 2.5e-6 + mean * 4.0e-6) * weight * broadband;
            let target = local + masked;
            let mut protected = target;
            if same_grid {
                // Use the unbounded previous target to avoid a chain of
                // ever smaller budgets after a long stretch of silence.
                protected = target.min((state.previous[b] * 3.).max(target * 0.025));
            }
            state.previous[b] = target;
            let short_protection = if n < FRAME { 0.12 } else { 1. };
            let floor = 0.2 * weight * weight * n as f64 / FRAME as f64;
            *limit = (offsets[b + 1] - offsets[b]) as f64
                * (protected * short_protection + floor)
                * state.packet_weight;
        }
    }

    pub fn analyze(
        &self,
        state: &mut History,
        spectrum: &[f64; FRAME],
        offsets: &[usize],
        out: &mut [f64],
    ) {
        let bands = offsets.len() - 1;
        let n = offsets[bands];
        for (x, limits) in spectrum.chunks_exact(n).zip(out.chunks_exact_mut(bands)) {
            self.window(state, x, offsets, limits);
        }
    }
}

/// Last uncapped band thresholds on the current time/frequency grid.
#[derive(Clone)]
pub(crate) struct History {
    lines: usize,
    previous: [f64; MAX],
    hop_power: f64,
    hop_weight: f64,
    packet_weight: f64,
}
impl Default for History {
    fn default() -> Self {
        Self {
            lines: 0,
            previous: [0.; MAX],
            hop_power: 0.,
            hop_weight: 1.,
            packet_weight: 1.,
        }
    }
}
impl History {
    /// Protect a quieter hop in both packets that reconstruct it. Each
    /// packet uses the tighter budget of its two overlapping hops. Empty
    /// input drains the overlap without introducing a new level drop.
    pub fn advance(&mut self, hop: &[f32]) {
        let power =
            hop.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / hop.len().max(1) as f64;
        let weight = if !hop.is_empty() && self.hop_power > 0. {
            let ratio = power / self.hop_power;
            // For full hops, allow ordinary level variations up to 10 dB.
            // Ramp to full protection at a 20 dB drop. Partial hops can
            // contain as little as one sample, so retain their full guard.
            let limit = if hop.len() == FRAME {
                ratio.max((10. * ratio).powi(2))
            } else {
                ratio
            };
            limit.clamp(0.001, 1.)
        } else {
            1.
        };
        self.packet_weight = self.hop_weight.min(weight);
        self.hop_weight = weight;
        self.hop_power = power;
    }
    pub fn silence(&mut self, short: bool) {
        self.lines = if short { 128 } else { FRAME };
        self.previous.fill(0.);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tables::LONG;
    #[test]
    fn level_drop_protects_exactly_two_overlaps() {
        for len in [1, FRAME - 1, FRAME] {
            let mut state = History::default();
            state.advance(&[1.; FRAME]);
            assert_eq!(state.packet_weight, 1.);
            state.advance(&[0.0625; FRAME][..len]);
            assert_eq!(state.packet_weight, 1. / 256.);
            state.advance(&[0.0625; FRAME]);
            assert_eq!(state.packet_weight, 1. / 256.);
            state.advance(&[0.0625; FRAME]);
            assert_eq!(state.packet_weight, 1.);
        }
    }

    #[test]
    fn ordinary_full_hops_and_drain_do_not_tighten_budgets() {
        let mut state = History::default();
        state.advance(&[1.; FRAME]);
        state.advance(&[0.5; FRAME]);
        assert_eq!(state.packet_weight, 1.);
        state.advance(&[0.125; FRAME]);
        assert_eq!(state.packet_weight, (10_f64 / 16.).powi(2));
        state.advance(&[]);
        assert_eq!(state.packet_weight, (10_f64 / 16.).powi(2));
    }

    #[test]
    fn tone_and_attack_are_protected() {
        let model = Model::new(48000, LONG);
        let mut state = History::default();
        let mut out = [0.; MAX];
        let mut noise = [0.; FRAME];
        noise[..4].fill(1e5);
        model.analyze(&mut state, &noise, LONG, &mut out);
        let wide = out[0];
        let mut tone = [0.; FRAME];
        tone[0] = 2e5;
        model.analyze(&mut state, &tone, LONG, &mut out);
        assert!(out[0] < wide);
        state.silence(false);
        model.analyze(&mut state, &noise, LONG, &mut out);
        let attack = out[0];
        assert!(attack < wide);
        model.analyze(&mut state, &noise, LONG, &mut out);
        assert_eq!(out[0], wide);
    }
}

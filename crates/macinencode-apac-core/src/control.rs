//! Bounded average-rate allocation for live and preanalyzed input. Only the selected packet
//! advances the reservoir. Every trial has its own SQ and tool decisions.
use crate::{
    Config, FRAME, StreamInfo, TargetBitrate,
    analysis::{Channel, Frame, Limits, MAX_BANDS},
    packet::{Packet, TrialCache},
    sq,
    window::Block,
};

/// A per-hop activity estimate. Compute it from source samples, including
/// only the real portion of the last hop, before quantization or mixing.
#[derive(Default, Clone, Copy)]
pub(crate) struct Activity {
    energy: f64,
    peak_power: f64,
    difference: f64,
    previous: f64,
}

impl Activity {
    pub fn add(&mut self, x: f64) {
        let power = x * x;
        self.energy += power;
        self.peak_power = self.peak_power.max(power);
        let delta = x - self.previous;
        self.difference += delta * delta;
        self.previous = x;
    }
    pub fn weight(&self, n: usize) -> f64 {
        if self.energy == 0. {
            return 0.;
        }
        let power = self.energy / n as f64;
        // A gentle level bias and a first-difference estimate of bandwidth.
        // Never count all-zero inputs as complex material.
        let level = (power * 100.).sqrt().sqrt().sqrt().sqrt().clamp(0.35, 1.35);
        let bandwidth = (self.difference / self.energy).min(2.).sqrt().sqrt();
        // An isolated attack can have a low mean level but needs a
        // broadband spectrum. Above a 21 dB crest factor, gradually
        // reserve up to twice its weight. Floor the reference RMS at
        // -80 dBFS so near-silent noise never earns a large boost.
        let threshold = 128. * power.max(1e-8);
        let attack = if self.peak_power > threshold {
            (self.peak_power / threshold).sqrt().min(2.)
        } else {
            1.
        };
        level * (0.60 + 0.40 * bandwidth) * attack
    }
}

#[derive(Default, Clone, Copy)]
struct Hop {
    frames: usize,
    mass: f64,
}

pub(crate) fn duration_weight(frames: usize) -> f64 {
    (frames as f64 / FRAME as f64).max(0.35)
}

pub(crate) struct Controller {
    target: TargetBitrate,
    rate: u32,
    hops: [Hop; 2],
    // Cumulative unrounded budget through the preceding packet.
    allowance: f64,
    mean: f64,
    search: Search,
    pub plan: Option<crate::prepass::Plan>,
}
impl Controller {
    pub fn new(config: Config, target: TargetBitrate, plan: Option<crate::prepass::Plan>) -> Self {
        Self {
            target,
            plan,
            rate: config.sample_rate(),
            hops: [Hop::default(); 2],
            allowance: 0.,
            mean: 0.,
            search: Search::new(config),
        }
    }

    /// Called after processing the preceding packet, just as for the
    /// detector and masking state. The lookahead is never charged twice.
    pub fn advance(&mut self, pcm: &[[f32; 3 * FRAME]], frames: usize) {
        let mut mass = 0.;
        if frames != 0 {
            for ch in pcm {
                let mut a = Activity::default();
                for &v in &ch[2 * FRAME..2 * FRAME + frames] {
                    a.add(f64::from(v));
                }
                mass += a.weight(frames);
            }
            mass *= duration_weight(frames);
        }
        self.hops[0] = self.hops[1];
        self.hops[1] = Hop { frames, mass };
    }

    pub fn choose(
        &mut self,
        frame: &Frame,
        info: &StreamInfo,
        out: &mut Packet,
    ) -> Result<(), usize> {
        let [left, right] = self.hops;
        let duration = (left.frames + right.frames) as f64 / (2. * FRAME as f64);
        let weight = 0.5 * (left.mass + right.mass);
        let nominal = f64::from(self.target.bps()) * FRAME as f64 / f64::from(self.rate);
        // Only the sink's byte count includes a confirmed refresh. Charging
        // the pending copy here would penalize a packet even when it cannot fit.
        let balance = self.allowance - 8. * info.payload_bytes as f64;
        if let Some(plan) = &mut self.plan {
            let (allowance, goal) = plan.allocate(info.packets, weight, balance);
            self.allowance += allowance;
            if weight == 0. {
                return out.choose(frame);
            }
            // While more active hops remain, actual packet feedback corrects
            // small misses. Near the last *active* hop restore the fine search.
            return self.search.choose(frame, goal, out, plan.near_end(weight));
        }
        self.allowance += nominal * duration;
        if weight == 0. {
            return out.choose(frame);
        }
        let density = weight / duration.max(0.35);
        if self.mean == 0. {
            self.mean = density;
        }
        self.mean += (density - self.mean) / 32.;
        // Smooth with a short reservoir. Overages (including embedded
        // copies) and earlier savings correct subsequent packet targets.
        let relative = (density / self.mean).clamp(0.6, 1.55);
        let demand = duration.max(0.35) * (0.45 + 0.55 * relative);
        let budget = (nominal * demand + balance / 8.).clamp(nominal * 0.15, nominal * 2.5);
        self.search.choose(frame, budget, out, right.frames < FRAME)
    }
}

// Eighths of a binary power (about 0.38 dB per step) keep the trial
// grid deterministic, including near the ends of the quantizer range.
// At the masking floor a fade may still have nonzero, representable
// spectrum. Allow up to 64 binary steps of noise-power reduction so
// the search can spend available bits on that detail. The minimum
// representable scale and 8191 escape bound remain absolute limits.
const FINE: i32 = -512;
const COARSE: i32 = 192;
fn factor(step: i32) -> f64 {
    const FRACTION: [f64; 8] = [
        1.,
        1.0905077326652577,
        1.189207115002721,
        1.2968395546510096,
        std::f64::consts::SQRT_2,
        1.5422108254079407,
        1.681792830507429,
        1.8340080864093424,
    ];
    let exp = step.div_euclid(8) + 1023;
    f64::from_bits((exp as u64) << 52) * FRACTION[step.rem_euclid(8) as usize]
}

struct Search {
    work: Frame,
    candidate: Packet,
    cache: Vec<TrialCache>,
    previous: Option<i32>,
    budgets: Vec<SpeakerBudget>,
    high: [Limits; 2],
}

#[derive(Clone)]
struct SpeakerBudget {
    strongest: usize,
    max_noise: f64,
    shaping: Limits,
    high_cap: Limits,
}

impl SpeakerBudget {
    fn new() -> Self {
        Self {
            strongest: 0,
            max_noise: 0.,
            shaping: [0.; MAX_BANDS],
            high_cap: [0.; MAX_BANDS],
        }
    }

    // A uniform change in all masking thresholds can concentrate the
    // error in very few bands. Compress the range of noise densities
    // within each physical window, keeping the masking order intact.
    fn prepare(&mut self, ch: &Channel) {
        if ch.silent {
            return;
        }
        let offsets = ch.block.offsets();
        let bands = offsets.len() - 1;
        let lines = offsets[bands] as f64;
        let mut best = 0.;
        self.strongest = 0;
        for (g, limits) in ch.limits[..ch.block.bands()]
            .chunks_exact(bands)
            .enumerate()
        {
            let mean = limits.iter().sum::<f64>() / lines;
            for (i, &limit) in limits.iter().enumerate() {
                let k = g * bands + i;
                let power = ch.spectrum[sq::lines(offsets, k)]
                    .iter()
                    .map(|v| v * v)
                    .sum::<f64>();
                if power > best {
                    self.strongest = k;
                    best = power;
                }
                self.high_cap[k] = power * 0.64;
                let width = (offsets[i + 1] - offsets[i]) as f64;
                let ratio = if limit > 0. {
                    (mean * width / limit).sqrt().clamp(0.12, 2.2)
                } else {
                    1.
                };
                self.shaping[k] = limit * ratio;
            }
        }
        self.max_noise = (best * 0.18).max(ch.limits[self.strongest]);
    }
}

impl Search {
    fn new(config: Config) -> Self {
        let n = config.layout().channels();
        Self {
            work: Frame::new(config.sample_rate(), n),
            candidate: Packet::new(config),
            cache: config
                .layout()
                .elements()
                .iter()
                .map(|_| TrialCache::new())
                .collect(),
            previous: None,
            budgets: vec![SpeakerBudget::new(); n],
            high: [Block::Long, Block::Short].map(|block| {
                let offsets = block.offsets();
                let width = *offsets.last().unwrap();
                std::array::from_fn(|i| {
                    let j = i % (offsets.len() - 1);
                    let hz = (offsets[j] + offsets[j + 1]) as f64 * f64::from(config.sample_rate())
                        / (4 * width) as f64;
                    let x = ((hz - 10500.) / 5500.).clamp(0., 1.);
                    x * x * (3. - 2. * x)
                })
            }),
        }
    }

    fn scale(&mut self, frame: &Frame, step: i32) {
        let mult = factor(step);
        // Smoothly trade some high-band precision for the core under pressure.
        // Use the measured demand, so silent speakers don't dilute the budget.
        let pressure = (step as f64 / 32.).clamp(0., 1.) * 2.2;
        for ((ch, trial), budget) in frame
            .channels
            .iter()
            .zip(&mut self.work.channels)
            .zip(&self.budgets)
        {
            if ch.silent {
                continue;
            }
            // An isolated impulse has no sustained high-frequency masker.
            // Preserve the original broadband tolerance over both overlaps.
            if ch.isolated {
                for i in 0..ch.block.bands() {
                    trial.limits[i] = ch.limits[i] * mult;
                }
                let anchor = &mut trial.limits[budget.strongest];
                *anchor = anchor.min(budget.max_noise);
                continue;
            }
            let curve = &self.high[usize::from(ch.block == Block::Short)];
            for (i, &high) in curve[..ch.block.bands()].iter().enumerate() {
                let base = budget.shaping[i] * mult;
                // Limit only the *additional* noise in high bands. A
                // physically impossible target still needs the coarse grid.
                trial.limits[i] = (base * (1. + pressure * high))
                    .min(budget.high_cap[i])
                    .max(base);
            }
            let anchor = &mut trial.limits[budget.strongest];
            *anchor = anchor.min(budget.max_noise);
        }
    }

    /// Bracket the requested bit count on the log noise grid. Book changes
    /// and optional tools create discontinuities, so retain the closest
    /// actual encoding and never assume the last iteration was the best.
    fn choose(
        &mut self,
        frame: &Frame,
        budget: f64,
        out: &mut Packet,
        near_end: bool,
    ) -> Result<(), usize> {
        self.work.channels.clone_from_slice(&frame.channels);
        for (ch, budget) in frame.channels.iter().zip(&mut self.budgets) {
            budget.prepare(ch);
        }
        let active = frame.channels.iter().filter(|ch| !ch.silent).count().max(1);
        let lines = (active * FRAME) as f64;
        let start = self
            .previous
            .unwrap_or_else(|| ((9.5 - budget / lines) * 19.) as i32);
        let mut step = start.clamp(FINE, COARSE);
        let mut best_step = step;
        let mut best_miss = f64::INFINITY;
        let mut too_large: Option<(i32, f64)> = None;
        let mut too_small: Option<(i32, f64)> = None;
        // Stop only on a fully priced packet. This is a local search tolerance,
        // not the reported whole-file ±2% contract. Bound drift by the
        // reservoir and resolve short tails on the original grid.
        let tolerance = if near_end || frame.channels.iter().any(|ch| ch.isolated) {
            0.018
        } else {
            0.085
        };
        for iteration in 0..9 {
            self.scale(frame, step);
            self.candidate
                .trial(&self.work, &mut self.cache, iteration == 0)?;
            let bits = (self.candidate.bytes(0) * 8) as f64;
            let miss = bits - budget;
            if miss.abs() < best_miss {
                std::mem::swap(out, &mut self.candidate);
                best_miss = miss.abs();
                best_step = step;
            }
            if best_miss <= (budget * tolerance).max(4.) {
                break;
            }
            if miss > 0. {
                too_large = Some((step, miss));
            } else {
                too_small = Some((step, miss));
            }
            let low = too_large.map_or(FINE, |(s, _)| s + 1);
            let high = too_small.map_or(COARSE, |(s, _)| s - 1);
            if high < low {
                break;
            }
            let estimate = if let (Some((a, x)), Some((b, y))) = (too_large, too_small) {
                f64::from(a) + f64::from(b - a) * x / (x - y)
            } else {
                let slope = (lines * 0.045).min(bits / 42.).max(0.5);
                let delta = (miss.abs() / slope).clamp(3., 92.);
                f64::from(step) + delta.copysign(miss)
            };
            step = (estimate.round() as i32).clamp(low, high);
        }
        self.previous = Some(best_step);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_shaping_is_local_to_physical_windows_and_keeps_an_anchor() {
        let cfg = Config::new(48000, crate::Layout::Mono).unwrap();
        let mut search = Search::new(cfg);
        let mut frame = Frame::new(48000, 1);
        let ch = &mut frame.channels[0];
        ch.block = Block::Short;
        ch.silent = false;
        ch.spectrum.fill(100.);
        ch.spectrum[200] = 500.;
        ch.limits.fill(1.);
        ch.limits[0] = 100.;
        search.budgets[0].prepare(ch);
        let b = &search.budgets[0];
        assert!(b.shaping[0] < 100.);
        assert_eq!(b.shaping[14], b.shaping[28]);
        assert!(b.strongest >= 14 && b.strongest < 28);
        let k = b.strongest;
        let cap = b.max_noise;
        search.scale(&frame, COARSE);
        assert!(search.work.channels[0].limits[k] <= cap);
        assert_eq!(frame.channels[0].limits[0], 100.);
    }

    #[test]
    fn crest_weight_is_bounded_and_respects_the_noise_floor() {
        let weight = |count: usize, amplitude: f64| {
            let mut a = Activity::default();
            for i in 0..FRAME {
                a.add(if i % (FRAME / count) == 2 {
                    amplitude
                } else {
                    0.
                });
            }
            a.weight(FRAME)
        };
        // Equal energy and difference energy, but progressively fewer
        // samples carry the signal. A uniform level shift to near silence
        // must remove the extra allocation.
        let base = weight(16, 0.125);
        assert_eq!(weight(1, 0.5), 2. * base);
        let mid = weight(4, 0.25);
        assert!(mid > base && mid < 2. * base);
        assert_eq!(weight(1, 0.00004), weight(16, 0.00001));
        assert_eq!(weight(1, 0.), 0.);
    }
}

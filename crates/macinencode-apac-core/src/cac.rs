//! Channel-aligned coding for a shared-window pair. The two coded spectra
//! are the transpose of the decoder's orthonormal mixing matrix.
use crate::{
    FRAME,
    analysis::{Channel, MAX_BANDS},
    bits::Bits,
    sq,
    window::Block,
};

#[derive(Clone, Copy)]
struct Rotation {
    a: f64,
    b: f64,
    swap: bool,
}

include!(concat!(env!("OUT_DIR"), "/cac.rs"));

pub(crate) fn forward(gain: u8, left: f64, right: f64) -> (f64, f64) {
    if gain == 0 {
        return (left, right);
    }
    let Rotation { a, b, swap } = ROTATIONS[usize::from(gain)];
    let (u, v) = if swap { (right, left) } else { (left, right) };
    (a * u + b * v, b * u - a * v)
}

pub(crate) fn inverse(gain: u8, x: f32, y: f32) -> (f32, f32) {
    if gain == 0 {
        return (x, y);
    }
    let Rotation { a, b, swap } = ROTATIONS[usize::from(gain)];
    let (x, y) = (f64::from(x), f64::from(y));
    let u = (a * x + b * y) as f32;
    let v = (b * x - a * y) as f32;
    if swap { (v, u) } else { (u, v) }
}

/// Gain and repeat code pairs in group-major order. The final repeat
/// symbol means "all remaining slots" but covers at most 44 of them.
#[derive(Default)]
pub(crate) struct Runs {
    codes: Vec<(u8, u8)>,
}

impl Runs {
    /// Find the smallest legal representation, including splits within
    /// a constant run. No terminator is written for max_sfb = 0.
    pub fn plan(&mut self, indices: &[u8]) -> usize {
        let n = indices.len();
        debug_assert!(n <= MAX_BANDS);
        let mut cost = [0usize; MAX_BANDS + 1];
        let mut next = [0u8; MAX_BANDS];
        for start in (0..n).rev() {
            let gain = indices[start];
            cost[start] = usize::MAX;
            for end in start + 1..=n.min(start + 44) {
                if indices[end - 1] != gain || (end - start == 44 && end != n) {
                    break;
                }
                let repeat = if end == n { 43 } else { end - start - 1 };
                let bits = usize::from(GAINS[usize::from(gain)].1 + REPEATS[repeat].1) + cost[end];
                if bits < cost[start] {
                    cost[start] = bits;
                    next[start] = repeat as u8;
                }
            }
        }
        self.codes.clear();
        let mut at = 0;
        while at < n {
            let code = next[at];
            self.codes.push((indices[at], code));
            if code == 43 {
                break;
            }
            at += usize::from(code) + 1;
        }
        cost[0]
    }
    pub fn write(&self, w: &mut Bits) {
        for &(gain, repeat) in &self.codes {
            w.code(GAINS[usize::from(gain)]);
            w.code(REPEATS[usize::from(repeat)]);
        }
    }
}

/// Quantized principal-axis rotation of one band's 2×2 covariance. The
/// codebook has separate signs, so only seventeen directions compete.
/// Reject a rotation when it just trades imbalance for a higher noise
/// cost in the quieter speaker. A complete SQ trial prices the survivor.
#[derive(Clone, Copy, Default)]
pub(crate) struct Band {
    ll: f64,
    rr: f64,
    residual: f64,
    gain: usize,
}
impl Band {
    fn analyze(left: &[f64], right: &[f64]) -> Self {
        let (mut ll, mut rr, mut lr) = (0., 0., 0.);
        for (&a, &b) in left.iter().zip(right) {
            ll += a * a;
            rr += b * b;
            lr += a * b;
        }
        if ll == 0. || rr == 0. || lr * lr < 0.32 * ll * rr {
            return Self::default();
        }
        let start = if lr > 0. { 1 } else { 18 };
        let mut gain = 0;
        let mut residual = ll.min(rr);
        for (i, &Rotation { a, b, swap }) in ROTATIONS.iter().enumerate().skip(start).take(17) {
            let (u, v) = if swap { (rr, ll) } else { (ll, rr) };
            let power = (b * b * u + a * a * v - 2. * a * b * lr).max(0.);
            if power < residual {
                gain = i;
                residual = power;
            }
        }
        Self {
            ll,
            rr,
            residual,
            gain,
        }
    }
    fn select(
        self,
        l: f64,
        r: f64,
        target: bool,
        continuation: bool,
        width: usize,
    ) -> Option<(u8, f64, f64)> {
        let Self {
            ll,
            rr,
            residual,
            gain,
        } = self;
        if gain == 0 || ll <= l || rr <= r {
            return None;
        }
        let Rotation { a, b, swap } = ROTATIONS[gain];
        let (u, v) = if swap { (r, l) } else { (l, r) };
        // Split each original speaker's allowance between the two rotated
        // error components. Always verify the actual inverse afterward.
        let (x_limit, y_limit) = if target && residual < 0.005 * (ll + rr) {
            budgets(a * a, b * b, u, v)
        } else {
            (
                (u / (a * a)).min(v / (b * b)) * 0.5,
                (v / (a * a)).min(u / (b * b)) * 0.5,
            )
        };
        let before = (1. + ll / l) * (1. + rr / r);
        let after = (1. + (ll + rr - residual) / x_limit) * (1. + residual / y_limit);
        // A new gain interrupts a run. Price narrow, isolated candidates
        // conservatively. The final decision includes exact run costs.
        let penalty = if target && !continuation {
            1. + 2. / (width as f64)
        } else {
            1.
        };
        (after * penalty < before).then_some((gain as u8, x_limit, y_limit))
    }
}

/// Maximize the product of the two error budgets under both inverse
/// power constraints. A tangent of a single constraint is optimal if
/// feasible. Otherwise the two lines intersect at the optimum.
/// The caller still checks actual (possibly correlated) errors.
fn budgets(a2: f64, b2: f64, u: f64, v: f64) -> (f64, f64) {
    let ratio = 2. * a2 * b2 / (a2 * a2 + b2 * b2);
    if u <= v * ratio {
        return (0.5 * u / a2, 0.5 * u / b2);
    }
    if v <= u * ratio {
        return (0.5 * v / b2, 0.5 * v / a2);
    }
    let det = a2 * a2 - b2 * b2;
    ((u * a2 - v * b2) / det, (v * a2 - u * b2) / det)
}

pub(crate) struct Map {
    pub gains: [u8; MAX_BANDS],
    pub runs: Runs,
    pub active: usize,
}
impl Map {
    pub fn new() -> Self {
        Self {
            gains: [0; MAX_BANDS],
            runs: Runs::default(),
            active: 0,
        }
    }

    pub fn analyze(
        &mut self,
        channels: &[Channel],
        work: &mut [Channel; 2],
        bands: &mut Vec<Band>,
        target: bool,
    ) -> bool {
        let (left, right) = (&channels[0], &channels[1]);
        let block = left.block;
        let offsets = block.offsets();
        self.gains.fill(0);
        let mut changed = false;
        for i in 0..block.bands() {
            let range = sq::lines(offsets, i);
            if bands.len() == i {
                bands.push(Band::analyze(
                    &left.spectrum[range.clone()],
                    &right.spectrum[range.clone()],
                ));
            }
            let Some((gain, x_limit, y_limit)) = bands[i].select(
                left.limits[i],
                right.limits[i],
                target,
                i > 0 && usize::from(self.gains[i - 1]) == bands[i].gain,
                range.len(),
            ) else {
                continue;
            };
            if !changed {
                work.clone_from_slice(channels);
                changed = true;
            }
            self.gains[i] = gain;
            work[0].limits[i] = x_limit;
            work[1].limits[i] = y_limit;
            for line in range {
                (work[0].spectrum[line], work[1].spectrum[line]) =
                    forward(gain, left.spectrum[line], right.spectrum[line]);
            }
        }
        changed
    }

    pub fn identity(&mut self, block: Block, count: usize) -> usize {
        self.gains.fill(0);
        self.plan(block, count)
    }

    /// Remove trailing unused bands in *each* short window before RLE.
    pub fn plan(&mut self, block: Block, count: usize) -> usize {
        let mut compact = [0; MAX_BANDS];
        let bands = block.offsets().len() - 1;
        for g in 0..block.groups() {
            compact[g * count..(g + 1) * count]
                .copy_from_slice(&self.gains[g * bands..g * bands + count]);
        }
        let slots = &compact[..block.groups() * count];
        self.active = slots.iter().filter(|&&g| g != 0).count();
        self.runs.plan(slots)
    }

    pub fn restore(&self, block: Block, out: &mut [[f32; FRAME]; 2]) {
        for i in 0..block.bands() {
            let gain = self.gains[i];
            if gain != 0 {
                for line in sq::lines(block.offsets(), i) {
                    (out[0][line], out[1][line]) = inverse(gain, out[0][line], out[1][line]);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_budgets_respect_both_speakers() {
        for r in &ROTATIONS[1..] {
            let (a, b) = (r.a * r.a, r.b * r.b);
            for (u, v) in [(1., 1.), (1., 0.1), (0.5, 0.6), (0.025, 3.)] {
                let (x, y) = budgets(a, b, u, v);
                assert!(x > 0. && y > 0.);
                assert!(a * x + b * y <= u + 1e-12 && b * x + a * y <= v + 1e-12);
                let old = 0.25 * (u / a).min(v / b) * (v / a).min(u / b);
                assert!(x * y >= old - 1e-12);
            }
        }
    }
    #[test]
    fn rotations_roundtrip_both_polarities_and_swaps() {
        for g in 0..35 {
            for (l, r) in [(0., 1.), (1., 0.), (0.2, -0.3), (-0.125, 0.75)] {
                let (x, y) = forward(g, l, r);
                assert!((x * x + y * y - l * l - r * r).abs() < 1e-14);
                let (ll, rr) = inverse(g, x as f32, y as f32);
                assert!((f64::from(ll) - l).abs() < 1e-7);
                assert!((f64::from(rr) - r).abs() < 1e-7);
            }
        }
        assert_eq!(forward(9, 1., 1.).1, 0.);
        assert_eq!(forward(26, 1., -1.).1, 0.);
    }

    fn read(w: &Bits, at: &mut usize, table: &[(u32, u8)]) -> u8 {
        let mut code = 0;
        for len in 1..=14 {
            code = (code << 1) | u32::from((w.bytes()[*at / 8] >> (7 - *at % 8)) & 1);
            *at += 1;
            if let Some(i) = table.iter().position(|&v| v == (code, len)) {
                return i as u8;
            }
        }
        panic!("invalid code")
    }

    #[test]
    fn all_symbols_and_run_lengths_obey_terminal_capacity() {
        for table in [GAINS, REPEATS] {
            for (i, &word) in table.iter().enumerate() {
                let mut w = Bits::default();
                w.code(word);
                w.align();
                let mut bit = 0;
                assert_eq!(read(&w, &mut bit, table), i as u8);
                assert_eq!(bit, word.1 as usize);
            }
        }
        let mut runs = Runs::default();
        let mut w = Bits::default();
        for n in 0..=MAX_BANDS {
            for len in [1, 2, 13, 43, 44, 45, 49, 112] {
                let indices: Vec<u8> = (0..n).map(|i| (i / len % 35) as u8).collect();
                let cost = runs.plan(&indices);
                w.clear();
                runs.write(&mut w);
                assert_eq!(cost, w.len_bits());
                w.align();
                let mut got = Vec::new();
                let mut at = 0;
                while at < cost {
                    let g = read(&w, &mut at, GAINS);
                    let code = read(&w, &mut at, REPEATS);
                    let count = if code == 43 {
                        assert_eq!(at, cost);
                        assert!((1..=44).contains(&(n - got.len())));
                        n - got.len()
                    } else {
                        assert!(at < cost);
                        usize::from(code) + 1
                    };
                    got.extend(std::iter::repeat_n(g, count));
                }
                assert_eq!(got, indices);
            }
        }
    }
}

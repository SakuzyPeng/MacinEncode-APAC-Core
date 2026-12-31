//! Per-speaker attack detector and overlap scheduling.
use crate::FRAME;

/// Code values used by the independent ICS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Block {
    Long = 0,
    Start = 1,
    Short = 2,
    Stop = 3,
}

#[derive(Clone, Default)]
pub(crate) struct Detector {
    previous: f64,
    full: f64,
    high: f64,
    hold: u8,
    left_short: bool,
}

impl Detector {
    // Compare 128-sample energies to a decaying peak. The first difference
    // picks out attacks masked by a sustained bass tone. Test amplitudes in
    // normalized PCM, before the MDCT's fixed gain.
    fn attack(&mut self, hop: &[f32]) -> bool {
        debug_assert_eq!(hop.len(), FRAME);
        let mut attack = false;
        for part in hop.as_chunks::<128>().0 {
            let mut e = 0.;
            let mut h = 0.;
            for &x in part {
                let x = f64::from(x);
                let d = x - self.previous;
                self.previous = x;
                e += x * x;
                h += d * d;
            }
            attack |= e > 12. * self.full.max(1e-9) || h > 16. * self.high.max(1e-9);
            self.full = e.max(self.full * 0.64);
            self.high = h.max(self.high * 0.64);
        }
        attack
    }

    /// The input is one hop *ahead* of the frame being encoded. Protect
    /// both frames straddling an attack, not just the frame containing it.
    pub fn advance(&mut self, hop: &[f32]) -> Block {
        let attack = self.attack(hop);
        let right_short = attack || self.hold != 0;
        self.hold = if attack {
            2
        } else {
            self.hold.saturating_sub(1)
        };
        let block = match (self.left_short, right_short) {
            (false, false) => Block::Long,
            (false, true) => Block::Start,
            (true, true) => Block::Short,
            (true, false) => Block::Stop,
        };
        self.left_short = right_short;
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn advance_prepares_and_releases_both_overlaps() {
        let mut d = Detector::default();
        let empty = [0.; FRAME];
        let mut hit = empty;
        hit[997] = 0.5;
        let got = [empty, hit, empty, empty, empty, empty].map(|hop| d.advance(&hop));
        assert_eq!(
            got,
            [
                Block::Long,
                Block::Start,
                Block::Short,
                Block::Short,
                Block::Stop,
                Block::Long
            ]
        );
    }
    #[test]
    fn steady_bass_does_not_flap() {
        let mut d = Detector::default();
        let mut x = [0.; FRAME];
        for n in 0..100 {
            for (i, v) in x.iter_mut().enumerate() {
                *v = 0.3 * (std::f32::consts::TAU * 35. * (i + n * FRAME) as f32 / 48000.).sin();
            }
            let block = d.advance(&x);
            if n > 5 {
                assert_eq!(block, Block::Long);
            }
        }
    }
}

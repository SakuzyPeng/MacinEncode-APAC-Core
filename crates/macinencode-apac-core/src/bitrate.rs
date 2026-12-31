//! All bitrate calculations use the sum of APAC packet bytes and the
//! *valid* playback duration, before any rounding for display.
use std::{fmt, num::NonZeroU32, str::FromStr};

/// Total target in bits per second, across all channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetBitrate(NonZeroU32);

/// An out-of-tolerance result does not invalidate a finished bitstream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BitrateReport {
    pub target: TargetBitrate,
    pub actual_bps: f64,
    pub deviation_percent: f64,
    pub met_target: bool,
}

impl TargetBitrate {
    pub const fn new(bits_per_second: u32) -> Option<Self> {
        match NonZeroU32::new(bits_per_second) {
            Some(v) => Some(Self(v)),
            None => None,
        }
    }
    pub const fn bps(self) -> u32 {
        self.0.get()
    }

    /// Evaluate the inclusive ±2% requirement, even for a very long file.
    /// Returns None when the duration is undefined or zero.
    pub fn measure(
        self,
        sample_rate: u32,
        valid_frames: u64,
        payload_bytes: u64,
    ) -> Option<BitrateReport> {
        if sample_rate == 0 || valid_frames == 0 {
            return None;
        }
        let actual = u128::from(payload_bytes) * 8 * u128::from(sample_rate);
        let target = u128::from(self.bps()) * u128::from(valid_frames);
        let diff = actual as i128 - target as i128;
        Some(BitrateReport {
            target: self,
            actual_bps: actual as f64 / valid_frames as f64,
            deviation_percent: 100. * diff as f64 / target as f64,
            met_target: diff.unsigned_abs() * 50 <= target,
        })
    }
}

impl fmt::Display for TargetBitrate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Decimal SI suffixes. Only whole bits/s are accepted, including
/// when the caller uses a fractional number of kbit/s or Mbit/s.
impl FromStr for TargetBitrate {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "expected positive whole bits/s such as 2048000, 2048k or 2.048M";
        let (digits, places) = match s.as_bytes().last() {
            Some(b'k' | b'K') => (&s[..s.len() - 1], 3),
            Some(b'M' | b'm') => (&s[..s.len() - 1], 6),
            _ => (s, 0),
        };
        let (whole, fraction) = match digits.split_once('.') {
            Some((w, f)) if !f.is_empty() && f.len() <= places => (w, f),
            Some(_) => return Err(INVALID),
            None => (digits, ""),
        };
        if whole.is_empty()
            || !whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
        {
            return Err(INVALID);
        }
        let mut value = whole.parse::<u32>().map_err(|_| INVALID)?;
        for d in fraction.bytes().chain(std::iter::repeat(b'0')).take(places) {
            value = value
                .checked_mul(10)
                .and_then(|v| v.checked_add(u32::from(d - b'0')))
                .ok_or(INVALID)?;
        }
        Self::new(value).ok_or(INVALID)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decimal_units_are_exact() {
        for s in [
            "2048000",
            "2048k",
            "2048K",
            "2048.000k",
            "2.048M",
            "2.048000m",
        ] {
            let target = s.parse::<TargetBitrate>().unwrap();
            assert_eq!(target.bps(), 2048000);
            assert_eq!(target.to_string(), "2048000");
        }
        assert_eq!(
            "4294.967295M".parse::<TargetBitrate>().unwrap().bps(),
            u32::MAX
        );
        assert_eq!("0.001k".parse::<TargetBitrate>().unwrap().bps(), 1);
        for s in [
            "",
            "0",
            "-1",
            "0.0M",
            "1e6",
            "1.",
            "1.k",
            "1.9",
            "k",
            "0.0001k",
            "1.0000001M",
            "4294967296",
            "4294.967296M",
            "42949672950k",
            "0x80",
            " 1",
            "2kHz",
            "码率",
        ] {
            assert!(s.parse::<TargetBitrate>().is_err(), "{s}");
        }
    }

    #[test]
    fn exact_two_percent_including_one_byte_neighbors() {
        let target = TargetBitrate::new(3000000).unwrap();
        for rate in [44100, 48000] {
            for (bytes, met) in [
                (2939999, false),
                (2940000, true),
                (3000000, true),
                (3060000, true),
                (3060001, false),
            ] {
                let report = target.measure(rate, u64::from(rate) * 8, bytes).unwrap();
                assert_eq!(report.met_target, met);
                assert_eq!(report.actual_bps, bytes as f64);
                assert_eq!(report.deviation_percent, (bytes as f64 - 3000000.) / 30000.);
            }
        }
        assert!(target.measure(48000, 0, 1).is_none());
        // An integer that a floating point comparison would round to the boundary.
        let k = 1u64 << 47;
        let target = TargetBitrate::new(48000 * 8).unwrap();
        assert!(target.measure(48000, k * 100, k * 102).unwrap().met_target);
        assert!(
            !target
                .measure(48000, k * 100, k * 102 + 1)
                .unwrap()
                .met_target
        );
        assert!(!target.measure(u32::MAX, 1, u64::MAX).unwrap().met_target);
    }
}

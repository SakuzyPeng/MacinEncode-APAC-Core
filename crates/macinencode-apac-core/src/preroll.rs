//! Bound the extra storage to one ordinary packet. Retain a packet only
//! when it could be used at the very next refresh point.
use crate::{Config, bits::Bits};

/// Nominal spacing in outer packets. Packet numbers start at zero.
pub const PREROLL_INTERVAL: u64 = 75;
pub(crate) const REFRESH_HEADER_BITS: usize = 24;
pub(crate) const COPY_BYTES_PER_CHANNEL: usize = 2048;

/// Refresh intervals include the distance from packet zero to the first
/// insertion. An overdue refresh at EOF is reported, never synthesized.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrerollInfo {
    pub refreshes: u64,
    /// Sum of embedded packets only. The outer headers are in payload_bytes.
    pub embedded_bytes: u64,
    pub first_packet: Option<u64>,
    pub last_packet: Option<u64>,
    pub min_interval: Option<u64>,
    pub max_interval: Option<u64>,
    pub last_interval: Option<u64>,
    /// Number of actual refreshes later than the nominal position.
    pub delayed_refreshes: u64,
    /// Number of opportunities skipped for size, including any pending at EOF.
    pub skipped_packets: u64,
    /// Subset skipped because the *combined* ASP packet would be too large.
    pub oversized_outer: u64,
    pub pending: bool,
}

pub(crate) struct Schedule {
    capacity: usize,
    previous: Vec<u8>,
}
impl Schedule {
    pub fn new(config: Config) -> Self {
        Self {
            capacity: if config.options().preroll {
                config.layout().channels() * COPY_BYTES_PER_CHANNEL
            } else {
                0
            },
            previous: Vec::new(),
        }
    }
    pub fn embedded(&self) -> &[u8] {
        &self.previous
    }

    /// The native reader enforces two different limits. At 44.1 kHz
    /// with AudioToolbox 27.3, a complete refresh at 4096 bytes per
    /// channel succeeds, but one more byte fails with OSStatus -50.
    pub fn fit(&self, outer_bytes: usize) -> &[u8] {
        if outer_bytes <= 2 * self.capacity {
            &self.previous
        } else {
            &[]
        }
    }

    /// Commit only after the sink accepts the selected packet. Never
    /// re-quantize a copy: doing so would change the next overlap.
    pub fn record(&mut self, index: u64, packet: &[u8], info: &mut PrerollInfo) {
        if self.capacity == 0 {
            return;
        }
        let distance = index - info.last_packet.unwrap_or(0);
        if packet[0] >> 6 == 2 {
            debug_assert!(!self.previous.is_empty());
            info.embedded_bytes += self.previous.len() as u64;
            self.previous.clear();
            info.refreshes += 1;
            info.first_packet.get_or_insert(index);
            info.last_packet = Some(index);
            info.last_interval = Some(distance);
            info.min_interval = Some(info.min_interval.unwrap_or(distance).min(distance));
            info.max_interval = Some(info.max_interval.unwrap_or(distance).max(distance));
            info.delayed_refreshes += u64::from(distance > PREROLL_INTERVAL);
            info.pending = false;
            return;
        }
        if !self.previous.is_empty() {
            self.previous.clear();
            info.oversized_outer += 1;
        }
        if distance >= PREROLL_INTERVAL {
            info.skipped_packets += 1;
            info.pending = true;
        }
        if distance + 1 >= PREROLL_INTERVAL && packet.len() <= self.capacity {
            debug_assert_eq!(packet[0] >> 6, 1);
            self.previous.extend_from_slice(packet);
        }
    }
}

pub(crate) fn write_header(w: &mut Bits, embedded: &[u8]) {
    if embedded.is_empty() {
        w.put(1, 2);
    } else {
        debug_assert!(embedded.len() < 65535 && embedded[0] >> 6 == 1);
        w.put(2, 2);
        w.put(0, 1); // no reconfiguration
        w.put(1, 2); // exactly one preroll
        w.put(embedded.len() as u32, 16);
        w.align();
        w.extend_aligned(embedded);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Layout;

    #[test]
    fn combined_packet_limit_is_inclusive_and_defers_without_loss() {
        for layout in Layout::ALL {
            let mut schedule =
                Schedule::new(Config::new(44100, layout).unwrap().with_preroll(true));
            let mut stats = PrerollInfo::default();
            let capacity = layout.channels() * 2048;
            let ordinary = vec![0x40; capacity];
            schedule.record(74, &ordinary, &mut stats);
            assert_eq!(schedule.fit(2 * capacity), ordinary);
            assert!(schedule.fit(2 * capacity + 1).is_empty());
            schedule.record(75, &[0x40, 0], &mut stats);
            assert_eq!(schedule.embedded(), &[0x40, 0]);
            assert!(stats.pending);
            schedule.record(76, &[0x88], &mut stats);
            assert_eq!(stats.first_packet, Some(76));
            assert_eq!(stats.skipped_packets, 1);
            assert_eq!(stats.oversized_outer, 1);
            assert_eq!(stats.embedded_bytes, 2);
            assert_eq!(stats.delayed_refreshes, 1);
            assert!(!stats.pending);
        }
    }
    #[test]
    fn boundary_delays_rebase_and_pending_end() {
        for layout in Layout::ALL {
            let mut schedule =
                Schedule::new(Config::new(48000, layout).unwrap().with_preroll(true));
            let limit = layout.channels() * 2048;
            let cap = vec![0x40; limit];
            let over = vec![0x40; limit + 1];
            let mut stats = PrerollInfo::default();
            for index in 0..=228 {
                let source: &[u8] = match index {
                    74 | 75 | 226 | 227 | 228 => &over,
                    76 | 151 => &cap,
                    77 | 152 => &[0x88],
                    _ => &[0x40],
                };
                if matches!(index, 77 | 152) {
                    assert_eq!(schedule.embedded(), cap);
                } else {
                    assert!(schedule.embedded().is_empty());
                }
                schedule.record(index, source, &mut stats);
            }
            assert_eq!(stats.refreshes, 2);
            assert_eq!(stats.first_packet, Some(77));
            assert_eq!(stats.last_packet, Some(152));
            assert_eq!(stats.min_interval, Some(75));
            assert_eq!(stats.max_interval, Some(77));
            assert_eq!(stats.skipped_packets, 4);
            assert_eq!(stats.delayed_refreshes, 1);
            assert!(stats.pending);
        }
    }
    #[test]
    fn lengths_and_alignment() {
        for n in [1, 250, 2048, 4096, 49152] {
            let mut w = Bits::default();
            let packet = vec![0x41; n];
            write_header(&mut w, &packet);
            let [a, b, c] = w.bytes()[..3].try_into().unwrap();
            assert_eq!(u32::from_be_bytes([0, a, b, c]), 0x880000 + (n as u32) * 8);
            assert_eq!(&w.bytes()[3..], packet);
            assert_eq!(w.len_bits(), (n + 3) * 8);
        }
    }
}

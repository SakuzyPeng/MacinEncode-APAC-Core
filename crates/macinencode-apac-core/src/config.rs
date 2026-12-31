use crate::{Error, TargetBitrate, bits::Bits};

/// A named speaker arrangement. Channel count alone is not a layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    Mono,
    Stereo,
    Surround51,
    Surround71,
    Surround714,
    Surround916,
    Surround222,
}

// Wire identifiers for transport channel elements.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Element {
    Single = 0,
    Pair = 1,
    Lfe = 3,
}

impl Layout {
    pub const ALL: [Self; 7] = [
        Self::Mono,
        Self::Stereo,
        Self::Surround51,
        Self::Surround71,
        Self::Surround714,
        Self::Surround916,
        Self::Surround222,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Mono => "mono",
            Self::Stereo => "stereo",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
            Self::Surround714 => "7.1.4",
            Self::Surround916 => "9.1.6",
            Self::Surround222 => "22.2",
        }
    }
    /// Channel labels in the exact interleaved input order for the core.
    pub const fn labels(self) -> &'static [&'static str] {
        match self {
            Self::Mono => &["Mono"],
            Self::Stereo => &["L", "R"],
            Self::Surround51 => &["L", "R", "C", "LFE", "Ls", "Rs"],
            Self::Surround71 => &["L", "R", "C", "LFE", "Ls", "Rs", "Rls", "Rrs"],
            Self::Surround714 => &[
                "L", "R", "C", "LFE", "Ls", "Rs", "Rls", "Rrs", "Vhl", "Vhr", "Ltr", "Rtr",
            ],
            Self::Surround916 => &[
                "L", "R", "C", "LFE", "Ls", "Rs", "Rls", "Rrs", "Lw", "Rw", "Vhl", "Vhr", "Ltm",
                "Rtm", "Ltr", "Rtr",
            ],
            Self::Surround222 => &[
                "Lw", "Rw", "C", "LFE2", "Rls", "Rrs", "L", "R", "Cs", "LFE3", "Lss", "Rss", "Vhl",
                "Vhr", "Vhc", "Ts", "Ltr", "Rtr", "Ltm", "Rtm", "Ctr", "Cb", "Lb", "Rb",
            ],
        }
    }
    pub const fn channels(self) -> usize {
        self.labels().len()
    }
    const fn descriptor(self) -> (u32, u32, &'static [Element]) {
        use Element::{Lfe as L, Pair as P, Single as S};
        match self {
            Self::Mono => (100, 0, &[S]),
            Self::Stereo => (101, 0, &[P]),
            Self::Surround51 => (121, 1, &[P, S, L, P]),
            Self::Surround71 => (128, 2, &[P, S, L, P, P]),
            Self::Surround714 => (192, 3, &[P, S, L, P, P, P, P]),
            Self::Surround916 => (193, 4, &[P, S, L, P, P, P, P, P, P]),
            Self::Surround222 => (204, 4, &[P, S, L, P, P, S, L, P, P, S, S, P, P, S, S, P]),
        }
    }
    pub(crate) const fn elements(self) -> &'static [Element] {
        self.descriptor().2
    }
    /// Core Audio layout tag, including channel count.
    pub const fn tag(self) -> u32 {
        (self.descriptor().0 << 16) | self.channels() as u32
    }
    pub fn from_tag(tag: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|layout| layout.tag() == tag)
    }
}
impl std::fmt::Display for Layout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}
impl std::str::FromStr for Layout {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|l| l.name().eq_ignore_ascii_case(s))
            .ok_or("expected mono, stereo, 5.1, 7.1, 7.1.4, 9.1.6 or 22.2")
    }
}

/// Optional per-element tools. They change packet contents, never the
/// declared speaker order, timing or decoder configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodingTools {
    /// Omit the element only when all its speakers have zero input over both hops.
    pub omit_silence: bool,
    /// Try a shared ICS and channel-aligned coding for compatible channel pairs.
    pub cac: bool,
    /// Try temporal noise shaping on non-LFE windows.
    pub tns: bool,
}
impl CodingTools {
    /// Independent SQ as emitted by the 0.1.0 encoder.
    pub const INDEPENDENT: Self = Self {
        omit_silence: false,
        cac: false,
        tns: false,
    };
}
impl Default for CodingTools {
    fn default() -> Self {
        Self {
            omit_silence: true,
            cac: true,
            tns: true,
        }
    }
}

/// Encoding choices independent of the PCM source and file format.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EncoderOptions {
    pub tools: CodingTools,
    /// None preserves the original high-quality VBR policy.
    pub bitrate: Option<TargetBitrate>,
    /// Include one ordinary packet at each eligible refresh point.
    pub preroll: bool,
}

/// Single-component discrete APAC stream configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Config {
    sample_rate: u32,
    layout: Layout,
    options: EncoderOptions,
}
impl Config {
    pub fn new(sample_rate: u32, layout: Layout) -> Result<Self, Error> {
        if !matches!(sample_rate, 44100 | 48000) {
            return Err(Error::SampleRate(sample_rate));
        }
        Ok(Self {
            sample_rate,
            layout,
            options: EncoderOptions::default(),
        })
    }
    pub const fn with_options(mut self, options: EncoderOptions) -> Self {
        self.options = options;
        self
    }
    pub const fn options(self) -> EncoderOptions {
        self.options
    }
    pub const fn with_bitrate(mut self, target: TargetBitrate) -> Self {
        self.options.bitrate = Some(target);
        self
    }
    pub const fn with_preroll(mut self, enabled: bool) -> Self {
        self.options.preroll = enabled;
        self
    }
    pub const fn with_tools(mut self, tools: CodingTools) -> Self {
        self.options.tools = tools;
        self
    }
    pub const fn tools(self) -> CodingTools {
        self.options.tools
    }
    pub const fn sample_rate(self) -> u32 {
        self.sample_rate
    }
    pub const fn layout(self) -> Layout {
        self.layout
    }
    /// Full, length-prefixed `dapa` decoder configuration (CAF magic cookie).
    pub fn cookie(self) -> Vec<u8> {
        let mut w = Bits::default();
        w.put(0, 32);
        w.put(u32::from_be_bytes(*b"dapa"), 32);
        w.put(0, 32); // version and flags
        w.put(0x0800, 16);
        w.put(31, 6); // discrete profile
        w.put(self.layout.descriptor().1, 4);
        w.put(0, 1);
        w.put(if self.sample_rate == 48000 { 3 } else { 4 }, 6);
        w.put(0, 6); // 1024 samples per packet
        w.put(self.layout.channels() as u32, 8);
        w.put(2, 8);
        w.put(0, 1);
        w.put(1, 3); // one component
        w.put(0, 8); // first channel
        w.put(0, 3); // channel ASC
        w.put(0, 1);
        w.put(self.layout.elements().len() as u32, 5);
        for &e in self.layout.elements() {
            w.put(e as u32, 3);
        }
        w.put(self.layout.tag() >> 16, 16);
        w.put(0, 13); // no remapping, scenes, DRC or extensions
        w.align();
        let mut data = w.into_bytes();
        let len = data.len() as u32;
        data[..4].copy_from_slice(&len.to_be_bytes());
        data
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stereo_cookie() {
        let b = Config::new(48000, Layout::Stereo).unwrap().cookie();
        assert_eq!(
            b,
            b"\0\0\0\x1adapa\0\0\0\0\x08\0\x7c\x01\x80\x04\x04\x20\0\x12\0\xca\0\0"
        );
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn all_named_layouts() {
        for layout in Layout::ALL {
            assert_eq!(layout.name().parse(), Ok(layout));
            assert_eq!(Layout::from_tag(layout.tag()), Some(layout));
            let mut count = 0;
            for e in layout.elements() {
                assert_eq!(
                    *e == Element::Lfe,
                    layout.labels()[count].starts_with("LFE")
                );
                count += if *e == Element::Pair { 2 } else { 1 };
            }
            assert_eq!(layout.channels(), count);
        }
        assert_eq!(Layout::from_tag((190 << 16) | 16), None);
        assert!(Config::new(96000, Layout::Stereo).is_err());
    }
}

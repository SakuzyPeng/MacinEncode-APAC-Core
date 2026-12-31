//! Only explicit assignments of speaker roles are accepted for surround.
//! Indices always map an APAC output position to a source PCM position.
use super::{Container, invalid};
use crate::Layout;
use std::{io, str::FromStr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputOrder {
    Apac,
    Wave,
    /// Names in *input* order, one per channel. See `Layout::labels`.
    Speakers(Vec<String>),
}

impl FromStr for InputOrder {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.eq_ignore_ascii_case("apac") {
            Ok(Self::Apac)
        } else if s.eq_ignore_ascii_case("wave") {
            Ok(Self::Wave)
        } else if s.split(',').any(|item| item.trim().is_empty()) {
            Err("empty speaker name")
        } else {
            Ok(Self::Speakers(
                s.split(',').map(|v| v.trim().to_owned()).collect(),
            ))
        }
    }
}

/// Supply both fields when a multichannel file has no speaker assignments.
/// Existing metadata is checked for agreement, never silently overwritten.
#[derive(Default, Clone, Debug)]
pub struct InputOptions {
    pub layout: Option<Layout>,
    pub order: Option<InputOrder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutSource {
    File,
    Conventional,
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Channels {
    pub layout: Layout,
    pub indices: Vec<usize>,
}

fn apac(layout: Layout) -> Channels {
    Channels {
        layout,
        indices: (0..layout.channels()).collect(),
    }
}

fn wave(layout: Layout) -> io::Result<Channels> {
    let mut out = apac(layout);
    match layout {
        Layout::Surround71 | Layout::Surround714 => {
            out.indices[4..8].copy_from_slice(&[6, 7, 4, 5]);
        }
        Layout::Surround916 | Layout::Surround222 => {
            return Err(invalid(
                "no WAVE speaker mask for this layout; use LPCM CAF",
            ));
        }
        _ => (),
    }
    Ok(out)
}

pub(super) fn wave_mask(value: u32) -> io::Result<Channels> {
    let layout = match value {
        0x4 => Layout::Mono,
        0x3 => Layout::Stereo,
        0x3f | 0x60f => Layout::Surround51,
        0x63f => Layout::Surround71,
        0x2d63f => Layout::Surround714,
        _ => return Err(invalid(format!("unsupported WAVE speaker mask {value:#x}"))),
    };
    wave(layout)
}

pub(super) fn caf_bitmap(value: u32) -> io::Result<Channels> {
    // Core Audio bits 4/5 are Ls/Rs and 9/10 are SurroundDirect. There
    // are no bitmap bits for Rls/Rrs (labels 33/34). Never infer a rear
    // pair from a WAVE mask with the same numeric value.
    match value {
        0x4 => Ok(apac(Layout::Mono)),
        0x3 => Ok(apac(Layout::Stereo)),
        0x3f => Ok(apac(Layout::Surround51)),
        _ => Err(invalid(format!(
            "unsupported CAF channel bitmap {value:#x}; use a matching layout tag or speaker descriptions"
        ))),
    }
}

pub(super) fn tagged(tag: u32) -> io::Result<Channels> {
    if let Some(layout) = Layout::from_tag(tag) {
        return Ok(apac(layout));
    }
    // Exactly the same set of speaker labels, in other Core Audio
    // arrangements. Do not accept a front-wide 7.1 or an HOA layout
    // just because the channel count matches.
    let speakers: &[u32] = match (tag >> 16, tag & 65535) {
        (122, 6) => &[1, 2, 5, 6, 3, 4],
        (123, 6) => &[1, 3, 2, 5, 6, 4],
        (124, 6) => &[3, 1, 2, 5, 6, 4],
        (160, 8) => &[1, 3, 2, 5, 6, 4, 33, 34],
        (183, 8) => &[3, 1, 2, 5, 6, 33, 34, 4],
        (189, 8) => &[1, 2, 3, 4, 33, 34, 5, 6],
        (201, 8) => &[1, 2, 5, 6, 33, 34, 3, 4],
        (215, 8) => &[1, 3, 2, 5, 6, 33, 34, 4],
        (219, 8) => &[1, 2, 33, 34, 5, 6, 3, 4],
        (202, 12) => &[1, 2, 33, 34, 5, 6, 3, 4, 13, 15, 52, 54],
        _ => return Err(invalid(format!("unsupported CAF layout tag {tag:#x}"))),
    };
    described(speakers)
}

// Core Audio speaker IDs, in the order reported for the corresponding
// discrete layout. 22.2 starts with the wide pair and has LFE2 and LFE3.
fn ids(layout: Layout) -> &'static [u32] {
    match layout {
        Layout::Mono => &[42],
        Layout::Stereo => &[1, 2],
        Layout::Surround51 => &[1, 2, 3, 4, 5, 6],
        Layout::Surround71 => &[1, 2, 3, 4, 5, 6, 33, 34],
        Layout::Surround714 => &[1, 2, 3, 4, 5, 6, 33, 34, 13, 15, 52, 54],
        Layout::Surround916 => &[1, 2, 3, 4, 5, 6, 33, 34, 35, 36, 13, 15, 49, 51, 52, 54],
        Layout::Surround222 => &[
            35, 36, 3, 37, 33, 34, 1, 2, 9, 62, 55, 56, 13, 15, 14, 12, 52, 54, 49, 51, 53, 59, 57,
            58,
        ],
    }
}

pub(super) fn described(speakers: &[u32]) -> io::Result<Channels> {
    // A single Center is the description equivalent of CAF bitmap 0x4.
    if speakers == [3] {
        return Ok(apac(Layout::Mono));
    }
    for layout in Layout::ALL {
        if layout.channels() != speakers.len() {
            continue;
        }
        if let Some(indices) = ids(layout)
            .iter()
            .map(|id| speakers.iter().position(|x| x == id))
            .collect::<Option<Vec<_>>>()
        {
            return Ok(Channels { layout, indices });
        }
    }
    Err(invalid(
        "CAF channel labels are ambiguous, duplicated or unsupported",
    ))
}

fn explicit(layout: Layout, order: &InputOrder) -> io::Result<Channels> {
    match order {
        InputOrder::Apac => Ok(apac(layout)),
        InputOrder::Wave => wave(layout),
        InputOrder::Speakers(names) => {
            if names.len() != layout.channels() {
                return Err(invalid("input order length disagrees with layout"));
            }
            let indices = layout
                .labels()
                .iter()
                .map(|name| {
                    names
                        .iter()
                        .position(|x| x.eq_ignore_ascii_case(name))
                        .ok_or_else(|| {
                            invalid(format!("input order for {layout} is missing {name}"))
                        })
                })
                .collect::<io::Result<Vec<_>>>()?;
            Ok(Channels { layout, indices })
        }
    }
}

pub(super) fn resolve(
    container: Container,
    count: usize,
    declared: Option<Channels>,
    opts: &InputOptions,
) -> io::Result<(Channels, LayoutSource)> {
    if container != Container::Caf && count > 12 {
        return Err(invalid(
            "WAVE input supports up to 7.1.4; use LPCM CAF for 9.1.6 or 22.2",
        ));
    }
    if let Some(ch) = declared {
        if ch.layout.channels() != count {
            return Err(invalid("layout channel count disagrees with PCM header"));
        }
        if let Some(layout) = opts.layout
            && layout != ch.layout
        {
            return Err(invalid(format!(
                "requested {layout} conflicts with declared {}",
                ch.layout
            )));
        }
        if let Some(order) = &opts.order
            && explicit(ch.layout, order)? != ch
        {
            return Err(invalid(
                "requested input order conflicts with file declaration",
            ));
        }
        return Ok((ch, LayoutSource::File));
    }
    let basic = match count {
        1 => Some(Layout::Mono),
        2 => Some(Layout::Stereo),
        _ => None,
    };
    let missing =
        || invalid("missing multichannel layout; supply both --input-layout and --input-order");
    let layout = opts.layout.or(basic).ok_or_else(missing)?;
    if layout.channels() != count {
        return Err(invalid(format!(
            "requested {layout} disagrees with {count} PCM channels"
        )));
    }
    if let Some(order) = &opts.order {
        return Ok((explicit(layout, order)?, LayoutSource::Explicit));
    }
    if basic.is_none() {
        return Err(missing());
    }
    Ok((apac(layout), LayoutSource::Conventional))
}

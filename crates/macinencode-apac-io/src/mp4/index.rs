//! Packet length and sync indices are the only variable-size metadata.
//! Re-read them in bounded chunks to derive stco/co64 and prol runs.
use super::boxes::{atom, size_error, start, words};
use std::io::{self, BufReader, Read, Seek, Write};
use tempfile::SpooledTempFile;

const PER_CHUNK: u32 = 24;

/// Bound the sample tables with co64 offsets and the densest legal
/// refresh schedule. Deferral can only decrease the number of syncs.
pub(super) fn reserved_bytes(count: u32, preroll: bool) -> u64 {
    debug_assert!(count > 0);
    let chunks = count.div_ceil(PER_CHUNK);
    let stsc = if chunks > 1 && !count.is_multiple_of(PER_CHUNK) {
        40
    } else {
        28
    };
    let samples = u64::from(count);
    let syncs = if preroll {
        1 + (samples - 1) / macinencode_apac_core::PREROLL_INTERVAL
    } else {
        1
    };
    // For at most u32::MAX packets only stsz can need a wide atom header.
    let stsz = 20 + 4 * samples;
    let stsz = stsz + 8 * u64::from(stsz > u64::from(u32::MAX));
    let co64 = 16 + 8 * u64::from(chunks);
    let stss = 16 + 4 * syncs;
    let sbgp = 20 + 16 * syncs;
    24 + stsc + co64 + stsz + stss + 26 + sbgp
}

pub(super) struct Index {
    sizes: SpooledTempFile,
    sync: SpooledTempFile,
    count: u32,
    syncs: u32,
    last_sync: u32,
    first: u64,
    position: u64,
    last_chunk: u64,
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut x = [0; 4];
    r.read_exact(&mut x)?;
    Ok(u32::from_be_bytes(x))
}

fn copy(src: &mut SpooledTempFile, out: &mut impl Write, n: u32) -> io::Result<()> {
    src.rewind()?;
    if io::copy(src, out)? != 4 * u64::from(n) {
        return Err(io::Error::other("incomplete MP4 table"));
    }
    Ok(())
}

impl Index {
    pub fn new(first: u64, sizes: SpooledTempFile, sync: SpooledTempFile) -> Self {
        Self {
            sizes,
            sync,
            count: 0,
            syncs: 0,
            last_sync: 0,
            first,
            position: first,
            last_chunk: first,
        }
    }
    pub fn record(&mut self, bytes: usize, refresh: bool) -> io::Result<()> {
        let n = u32::try_from(bytes).map_err(|_| size_error())?;
        let sample = self.count.checked_add(1).ok_or_else(size_error)?;
        if self.count.is_multiple_of(PER_CHUNK) {
            self.last_chunk = self.position;
        }
        self.position = self
            .position
            .checked_add(u64::from(n))
            .ok_or_else(size_error)?;
        self.sizes.write_all(&n.to_be_bytes())?;
        if sample == 1 || refresh {
            // stss uses one-based numbering. Only the first packet and
            // packets with an actual embedded copy are sync samples.
            self.sync.write_all(&sample.to_be_bytes())?;
            self.syncs += 1;
            self.last_sync = sample;
        }
        self.count = sample;
        Ok(())
    }

    pub fn write(&mut self, out: &mut impl Write) -> io::Result<()> {
        if self.count == 0 {
            return Err(io::Error::other("empty MP4 sample table"));
        }
        atom(out, b"stts", &words(&[0, 1, self.count, 1024]))?;
        self.chunks(out)?;
        start(out, b"stsz", 12 + 4 * u64::from(self.count))?;
        out.write_all(&words(&[0, 0, self.count]))?;
        copy(&mut self.sizes, out, self.count)?;
        start(out, b"stss", 8 + 4 * u64::from(self.syncs))?;
        out.write_all(&words(&[0, self.syncs]))?;
        copy(&mut self.sync, out, self.syncs)?;
        self.preroll_groups(out)
    }

    fn chunks(&mut self, out: &mut impl Write) -> io::Result<()> {
        let chunks = self.count.div_ceil(PER_CHUNK);
        let tail = self.count % PER_CHUNK;
        if chunks > 1 && tail != 0 {
            atom(
                out,
                b"stsc",
                &words(&[0, 2, 1, PER_CHUNK, 1, chunks, tail, 1]),
            )?;
        } else {
            atom(
                out,
                b"stsc",
                &words(&[0, 1, 1, PER_CHUNK.min(self.count), 1]),
            )?;
        }
        let wide = self.last_chunk > u64::from(u32::MAX);
        start(
            out,
            if wide { b"co64" } else { b"stco" },
            8 + u64::from(chunks) * if wide { 8 } else { 4 },
        )?;
        out.write_all(&words(&[0, chunks]))?;
        self.sizes.rewind()?;
        let mut sizes = BufReader::new(&mut self.sizes);
        let mut offset = self.first;
        for i in 0..self.count {
            if i.is_multiple_of(PER_CHUNK) {
                if wide {
                    out.write_all(&offset.to_be_bytes())?;
                } else {
                    out.write_all(
                        &u32::try_from(offset)
                            .map_err(|_| size_error())?
                            .to_be_bytes(),
                    )?;
                }
            }
            offset = offset
                .checked_add(u64::from(read_u32(&mut sizes)?))
                .ok_or_else(size_error)?;
        }
        if offset != self.position {
            return Err(io::Error::other("inconsistent MP4 chunk offsets"));
        }
        Ok(())
    }

    fn preroll_groups(&mut self, out: &mut impl Write) -> io::Result<()> {
        // Ordinary packets require one predecessor. A sync sample needs
        // no external dependency. There are no adjacent refresh points.
        atom(out, b"sgpd", b"\x01\0\0\0prol\0\0\0\x02\0\0\0\x01\0\x01")?;
        let trailing = self.count - self.last_sync;
        let runs = self.syncs.checked_mul(2).ok_or_else(size_error)? - u32::from(trailing == 0);
        start(out, b"sbgp", 12 + u64::from(runs) * 8)?;
        out.write_all(b"\0\0\0\0prol")?;
        out.write_all(&runs.to_be_bytes())?;
        self.sync.rewind()?;
        let mut sync = BufReader::new(&mut self.sync);
        let mut previous = 0;
        for _ in 0..self.syncs {
            let at = read_u32(&mut sync)?;
            if previous != 0 {
                out.write_all(&words(&[at - previous - 1, 1]))?;
            }
            out.write_all(&words(&[1, 0]))?;
            previous = at;
        }
        if trailing > 0 {
            out.write_all(&words(&[trailing, 1]))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn table<'a>(boxes: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
        let mut pos = 0;
        while pos < boxes.len() {
            let len = u32::from_be_bytes(boxes[pos..pos + 4].try_into().unwrap()) as usize;
            if &boxes[pos + 4..pos + 8] == tag {
                return &boxes[pos + 8..pos + len];
            }
            pos += len;
        }
        panic!("missing {tag:?}")
    }
    fn tables(sizes: &[usize], points: &[usize], limit: usize) -> Vec<u8> {
        let mut index = Index::new(40, SpooledTempFile::new(limit), SpooledTempFile::new(limit));
        for (i, &n) in sizes.iter().enumerate() {
            index.record(n, points.contains(&i)).unwrap();
        }
        let mut file = Vec::new();
        index.write(&mut file).unwrap();
        file
    }

    #[test]
    fn reserved_index_covers_all_boundary_tables() {
        for n in [2, 23, 24, 25, 48, 74, 75, 76, 77, 150, 151, 152, 1001] {
            for pre in [false, true] {
                let points = if pre {
                    (75..n).step_by(75).collect::<Vec<_>>()
                } else {
                    vec![]
                };
                let actual = tables(&vec![1; n], &points, 128);
                let reserve = reserved_bytes(n as u32, pre);
                assert!(reserve >= actual.len() as u64);
                assert!(reserve - actual.len() as u64 <= 4 * (n as u64).div_ceil(24) + 8);
            }
        }
        assert!(reserved_bytes(u32::MAX, true) > 4 * u64::from(u32::MAX));
    }

    #[test]
    fn last_chunk_start_selects_width_after_reservation() {
        for extra in [0, 1] {
            let first = u64::from(u32::MAX) - u64::from(PER_CHUNK) + extra;
            let mut index = Index::new(first, SpooledTempFile::new(16), SpooledTempFile::new(16));
            for _ in 0..=PER_CHUNK {
                index.record(1, false).unwrap();
            }
            let mut out = Vec::new();
            index.write(&mut out).unwrap();
            let word = if extra == 0 { b"stco" } else { b"co64" };
            let entries = table(&out, word);
            assert_eq!(u32::from_be_bytes(entries[4..8].try_into().unwrap()), 2);
            assert_eq!(entries.len(), if extra == 0 { 16 } else { 24 });
        }
    }

    #[test]
    fn entries_crossing_four_gib_use_64_bit_chunk_offsets() {
        // 273 complete chunks. Exercise the real table writer without
        // allocating or writing the 6.4 GiB media these records describe.
        let n = 273;
        let out = tables(&vec![1 << 20; n * 24 + 1], &[], 128);
        let t = table(&out, b"co64");
        assert_eq!(t.len(), 8 + (n + 1) * 8);
        for (i, entry) in t[8..].as_chunks::<8>().0.iter().enumerate() {
            assert_eq!(u64::from_be_bytes(*entry), 40 + ((i as u64 * 24) << 20));
        }
        let stsc = table(&out, b"stsc");
        assert_eq!(stsc, words(&[0, 2, 1, 24, 1, n as u32 + 1, 1, 1]));
    }

    #[test]
    fn refresh_tables_follow_real_deferrals_and_terminal_refreshes() {
        for n in [2, 24, 25, 75, 76, 79, 144, 154, 167] {
            let sizes: Vec<_> = (0..n).map(|i| 500 + 3 * i).collect();
            let out = tables(&sizes, &[78, 153], 1);
            assert_eq!(out, tables(&sizes, &[78, 153], 4096));
            let sync = table(&out, b"stss");
            let positions: Vec<_> = sync[8..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|&v| u32::from_be_bytes(v) as usize)
                .collect();
            assert_eq!(
                positions,
                [1, 79, 154]
                    .into_iter()
                    .filter(|&p| p <= n)
                    .collect::<Vec<_>>()
            );
            let groups = table(&out, b"sbgp");
            assert_eq!(&groups[4..8], b"prol");
            let mut mapped = Vec::new();
            for entry in groups[12..].as_chunks::<8>().0 {
                let count = u32::from_be_bytes(entry[..4].try_into().unwrap()) as usize;
                assert!(count > 0);
                let value = u32::from_be_bytes(entry[4..].try_into().unwrap());
                mapped.extend(std::iter::repeat_n(value, count));
            }
            let expected: Vec<_> = (1..=n)
                .map(|i| u32::from(!positions.contains(&i)))
                .collect();
            assert_eq!(mapped, expected);
            let offsets = table(&out, b"stco");
            for (i, &record) in offsets[8..].as_chunks::<4>().0.iter().enumerate() {
                assert_eq!(
                    u32::from_be_bytes(record) as usize,
                    40 + sizes[..24 * i].iter().sum::<usize>()
                );
            }
        }
    }

    #[test]
    fn sample_count_does_not_wrap() {
        let mut index = Index::new(40, SpooledTempFile::new(64), SpooledTempFile::new(64));
        index.count = u32::MAX;
        assert!(index.record(13, false).is_err());
    }
}

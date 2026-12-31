use super::huffman::INF;
use crate::bits::Bits;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Section {
    pub begin: usize,
    pub end: usize,
    pub book: usize,
}
impl Section {
    pub fn write(self, w: &mut Bits, width: u8) {
        w.put(self.book as u32, 4);
        let mut n = self.end - self.begin;
        let escape = (1 << width) - 1;
        while n >= escape {
            w.put(escape as u32, width);
            n -= escape;
        }
        w.put(n as u32, width);
    }
}

/// Shortest path over band boundaries for a fixed quantized spectrum.
/// Empty bands carry the preceding factor, so taking or skipping a zero
/// band never changes the delta at the next active band.
pub(super) fn plan(costs: &[[u32; 12]], width: u8, sections: &mut Vec<Section>) -> u32 {
    let escape = (1 << width) - 1;
    let header = 4 + u32::from(width);
    let mut best = [INF; 50];
    let mut last = [Section::default(); 50];
    // For a fixed book, all open sections pay the same cost to add a
    // band, except at an escape. A losing start cannot overtake the
    // winner until the winner itself pays an extra length field.
    let mut open = [(0usize, INF); 12];
    best[0] = 0;
    for (i, row) in costs.iter().enumerate() {
        let end = i + 1;
        let single = best[i] + header;
        for (book, (start, cost)) in open.iter_mut().enumerate() {
            let added = row[book];
            if added == INF {
                *cost = INF;
                continue;
            }
            if single <= *cost {
                *start = i;
                *cost = single + added;
            } else if (end - *start).is_multiple_of(escape) {
                *cost = INF;
                let mut sum = 0;
                for j in (0..end).rev() {
                    let value = costs[j][book];
                    if value == INF {
                        break;
                    }
                    sum += value;
                    let extra = ((end - j) / escape) as u32 * u32::from(width);
                    let trial = best[j] + header + extra + sum;
                    if trial < *cost {
                        *cost = trial;
                        *start = j;
                    }
                }
            } else {
                *cost += added;
            }
            // Match the canonical tie order: later boundary, then lower book.
            if *cost < best[end] || (*cost == best[end] && *start > last[end].begin) {
                best[end] = *cost;
                last[end] = Section {
                    begin: *start,
                    end,
                    book,
                };
            }
        }
    }
    let mut i = costs.len();
    let start = sections.len();
    while i > 0 {
        let run = last[i];
        sections.push(run);
        i = run.begin;
    }
    sections[start..].reverse();
    best[costs.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sq::huffman;
    fn exhaustive(costs: &[[u32; 12]], width: u8) -> u32 {
        if costs.is_empty() {
            return 0;
        }
        let mut best = INF;
        for end in 1..=costs.len() {
            let rest = exhaustive(&costs[end..], width);
            for book in 0..12 {
                if costs[..end].iter().any(|b| b[book] == INF) {
                    continue;
                }
                let mut bits = Bits::default();
                Section {
                    begin: 0,
                    end,
                    book,
                }
                .write(&mut bits, width);
                best = best.min(
                    rest + bits.len_bits() as u32
                        + costs[..end].iter().map(|c| c[book]).sum::<u32>(),
                );
            }
        }
        best
    }
    // Keep an independent all-boundaries solver for the canonical wire
    // choice, including ties between starts and between codebooks.
    fn reference(costs: &[[u32; 12]], width: u8) -> (u32, Vec<Section>) {
        let mut best = vec![0];
        let mut runs = vec![Section::default()];
        for end in 1..=costs.len() {
            let mut minimum = INF;
            let mut chosen = Section::default();
            let mut total = [0; 12];
            for begin in (0..end).rev() {
                let bits = best[begin]
                    + 4
                    + u32::from(width) * (1 + (end - begin) as u32 / ((1 << width) - 1));
                for (book, sum) in total.iter_mut().enumerate() {
                    *sum = (*sum + costs[begin][book]).min(INF);
                    if bits + *sum < minimum {
                        minimum = bits + *sum;
                        chosen = Section { begin, end, book };
                    }
                }
            }
            best.push(minimum);
            runs.push(chosen);
        }
        let mut answer = Vec::new();
        let mut end = costs.len();
        while end > 0 {
            answer.push(runs[end]);
            end = runs[end].begin;
        }
        answer.reverse();
        (best[costs.len()], answer)
    }

    #[test]
    fn canonical_paths_match_full_search_including_length_escapes() {
        let mut seed = 18317u32;
        for (width, count) in [(3, 14), (5, 49)] {
            for case in 0..512 {
                let mut costs = vec![[0; 12]; count];
                for row in &mut costs {
                    for (book, entry) in row.iter_mut().enumerate() {
                        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                        *entry = match case % 4 {
                            0 => 0, // many ties, one full section
                            1 => seed % 3,
                            _ if book != 11 && seed & 0x8000 != 0 => INF,
                            _ => seed % 97,
                        };
                    }
                }
                let (expected, sections) = reference(&costs, width);
                let mut actual = Vec::new();
                assert_eq!(plan(&costs, width, &mut actual), expected);
                assert_eq!(actual, sections, "width {width} case {case}");
            }
        }
    }

    #[test]
    fn section_cost_matches_exhaustive_search() {
        let costs = [0, 1, 2, 0, 15, 19, 1, 0].map(|x| huffman::costs(&[x, -x, 0, x], 3));
        for width in [3, 5] {
            for n in 0..=costs.len() {
                let mut sections = vec![];
                let optimal = plan(&costs[..n], width, &mut sections);
                assert_eq!(optimal, exhaustive(&costs[..n], width));
                let mut pos = 0;
                for section in sections {
                    assert_eq!(section.begin, pos);
                    pos = section.end;
                }
                assert_eq!(pos, n);
            }
        }
    }
    #[test]
    fn escape_and_zero_terminators_count() {
        for (width, n, expected) in [
            (5, 30, 9),
            (5, 31, 14),
            (5, 49, 14),
            (3, 7, 10),
            (3, 14, 13),
        ] {
            let mut sections = vec![];
            let cost = plan(&vec![huffman::costs(&[0; 4], 1); n], width, &mut sections);
            assert_eq!(cost, expected);
            let mut writer = Bits::default();
            for run in sections {
                run.write(&mut writer, width);
            }
            assert_eq!(writer.len_bits(), expected as usize);
        }
    }
}

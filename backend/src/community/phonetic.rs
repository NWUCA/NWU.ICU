//! Read-only dictionary. All offsets are into embedded, validated build inputs.
const SINGLE: &[u8] = include_bytes!("readings/single.bin");
const TREE: &[u8] = include_bytes!("readings/tree.bin");
const SYLLABLES: &[u8] = include_bytes!("readings/syllables.bin");
const FOLD: &[u8] = include_bytes!("readings/fold.bin");
const POOL: &[u8] = include_bytes!("readings/pool.bin");

fn short(bytes: &[u8], pos: usize) -> usize {
    usize::from(u16::from_le_bytes([bytes[pos], bytes[pos + 1]]))
}
fn word(bytes: &[u8], pos: usize) -> usize {
    u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize
}
fn reading(off: usize) -> &'static str {
    let len = short(POOL, off);
    std::str::from_utf8(&POOL[off + 2..off + 2 + len]).unwrap_or_default()
}
fn lookup<const N: usize>(data: &[u8], c: char) -> Option<&[u8; N]> {
    let (records, _) = data.as_chunks::<N>();
    records
        .binary_search_by_key(&(c as usize), |r| word(r, 0))
        .ok()
        .map(|i| &records[i])
}
fn single(c: char) -> usize {
    let off = (c as usize) * 4;
    if off < SINGLE.len() {
        word(SINGLE, off)
    } else {
        0
    }
}
fn folded(out: &mut String, c: char) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase())
    } else if let Some(r) = lookup::<8>(FOLD, c) {
        out.push_str(reading(word(r, 4)))
    } else {
        out.push(c)
    }
}
fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        folded(&mut out, c)
    }
    out
}

fn han(mut run: &[char], out: &mut String, mut ends: Option<&mut Vec<usize>>) {
    while !run.is_empty() {
        let mut node = &TREE[..16];
        let mut used = 0;
        for &c in run {
            let first = word(node, 4) * 16;
            let len = short(node, 8) * 16;
            let Some(child) = lookup::<16>(&TREE[first..first + len], c) else {
                break;
            };
            used += 1;
            node = child;
        }
        let offset = word(node, 12);
        if offset != 0 {
            let phrase = reading(offset);
            if let Some(ends) = ends.as_deref_mut() {
                // Use the phrase's own syllables even when adjacent characters
                // both differ from their isolated readings (参差 = cen + ci).
                let start = short(node, 10);
                let mut end = out.len();
                for &len in &SYLLABLES[start..start + used] {
                    end += usize::from(len);
                    ends.push(end);
                }
            }
            out.push_str(phrase);
            run = &run[used..];
        } else {
            // Match the dictionary's longest-prefix segmentation even at
            // the end of an unfinished phrase, preserving historical keys.
            let n = if used == run.len() { used } else { 1 };
            for &c in &run[..n] {
                match single(c) {
                    0 | 1 => out.push(c),
                    off => out.push_str(reading(off)),
                }
                if let Some(ends) = ends.as_deref_mut() {
                    ends.push(out.len())
                }
            }
            run = &run[n..];
        }
    }
}
fn transliterate(text: &str, mut ends: Option<&mut Vec<usize>>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut run = Vec::new();
    for c in text.chars() {
        if single(c) != 0 {
            run.push(c);
            continue;
        }
        han(&run, &mut out, ends.as_deref_mut());
        run.clear();
        if let Some(ends) = ends.as_deref_mut() {
            folded(&mut out, c);
            ends.push(out.len());
        } else {
            out.push(c)
        }
    }
    han(&run, &mut out, ends);
    out
}

pub fn pinyin(text: &str) -> String {
    transliterate(text, None)
}

/// Non-ASCII characters in a mixed filename query are literal anchors.
/// Read syllables from the full filename, so 重qing can match 重庆 even
/// though the standalone reading of 重 would produce zhong.
pub(crate) fn mixed_match(text: &str, query: &str) -> bool {
    let Some(first) = query.find(|c: char| !c.is_ascii()) else {
        return false;
    };
    let (prefix, rest) = query.split_at(first);
    let Some(anchor) = rest.chars().next() else {
        return false;
    };
    if !text.contains(anchor) {
        return false;
    }
    let mut ends = Vec::new();
    let py = transliterate(text, Some(&mut ends));
    let chars: Vec<_> = text.chars().collect();
    let start = |i: usize| if i == 0 { 0 } else { ends[i - 1] };
    chars.iter().enumerate().any(|(mut i, &c)| {
        if c != anchor || !py[..start(i)].ends_with(prefix) {
            return false;
        }
        let mut q = rest;
        while let Some(literal) = q.chars().next() {
            if chars.get(i) != Some(&literal) {
                return false;
            }
            q = &q[literal.len_utf8()..];
            let offset = ends[i];
            let len = q.find(|c: char| !c.is_ascii()).unwrap_or(q.len());
            let (latin, remaining) = q.split_at(len);
            if !py[offset..].starts_with(latin) {
                return false;
            }
            if remaining.is_empty() {
                return true;
            }
            let Ok(last) = ends.binary_search(&(offset + len)) else {
                return false;
            };
            i = last + 1;
            q = remaining;
        }
        true
    })
}

// UI consumes Unicode scalar offsets, never UTF-8 byte positions.
fn hits(s: &str, needle: &str, ends: &[usize], out: &mut Vec<(usize, usize)>) {
    if needle.is_empty() {
        return;
    }
    for (start, part) in s.match_indices(needle) {
        let lo = ends.partition_point(|&e| e <= start);
        let hi = ends.partition_point(|&e| e < start + part.len());
        out.push((lo, hi + 1));
    }
}
pub fn highlight_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    Highlighter::new(query, &pinyin(query)).ranges(text)
}
pub(super) struct Highlighter {
    literal: String,
    phonetic: String,
}
impl Highlighter {
    pub fn new(query: &str, py: &str) -> Self {
        Self {
            literal: fold(query),
            phonetic: fold(py),
        }
    }
    pub fn ranges(&self, text: &str) -> Vec<(usize, usize)> {
        if text.is_empty() || self.literal.is_empty() {
            return vec![];
        }
        let mut ends = Vec::with_capacity(text.chars().count());
        let mut spans = Vec::new();
        if self.literal != self.phonetic {
            let mut raw = String::with_capacity(text.len());
            for c in text.chars() {
                folded(&mut raw, c);
                ends.push(raw.len())
            }
            hits(&raw, &self.literal, &ends, &mut spans);
            ends.clear();
        }
        let py = transliterate(text, Some(&mut ends));
        hits(&py, &self.phonetic, &ends, &mut spans);
        spans.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::new();
        for (start, end) in spans {
            if let Some(last) = merged.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end)
            } else {
                merged.push((start, end))
            }
        }
        merged
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn mixed_and_polyphonic() {
        assert_eq!(pinyin("NWU重庆银行音乐"), "NWUchongqingyinhangyinyue");
        for (text, q, want) in [
            ("音乐节", "yue", vec![(1, 2)]),
            ("📚重庆银行", "Qing银", vec![(2, 4)]),
            ("📚重庆银行", "hang", vec![(4, 5)]),
            ("ß重庆ß", "ss", vec![(0, 1), (3, 4)]),
            ("ß重庆ß", "重庆", vec![(1, 3)]),
            ("重庆和重庆", "chong", vec![(0, 1), (3, 4)]),
            ("ﬃß📚ABC", "abc", vec![(3, 6)]),
        ] {
            assert_eq!(highlight_ranges(text, q), want, "{text} / {q}")
        }
    }
    #[test]
    fn phrase_syllable_boundaries() {
        assert_eq!(pinyin("一了百了参差"), "yiliaobailiaocenci");
        for (text, q, want) in [
            ("一了百了", "bai", vec![(2, 3)]),
            ("一了百了", "liao", vec![(1, 2), (3, 4)]),
            ("参差", "cen", vec![(0, 1)]),
            ("参差", "ci", vec![(1, 2)]),
            ("📚参差不齐", "cibu", vec![(2, 4)]),
            ("亲家", "qing", vec![(0, 1)]),
        ] {
            assert_eq!(highlight_ranges(text, q), want, "{text} / {q}")
        }
    }
    #[test]
    fn dictionary_bounds() {
        let mut depths = vec![0; TREE.len() / 16];
        for (index, record) in TREE.chunks_exact(16).enumerate() {
            let first = word(record, 4);
            let depth = depths[index];
            depths[first..first + short(record, 8)].fill(depth + 1);
            let offset = word(record, 12);
            if offset > 0 {
                let start = short(record, 10);
                let lengths = &SYLLABLES[start..start + depth];
                assert!(!lengths.is_empty() && !lengths.contains(&0));
                assert_eq!(
                    lengths.iter().map(|&len| usize::from(len)).sum::<usize>(),
                    reading(offset).len()
                );
            }
        }
        for record in SINGLE
            .chunks_exact(4)
            .chain(FOLD.chunks_exact(8).map(|r| &r[4..]))
        {
            let offset = word(record, 0);
            if offset > 1 {
                assert!(!reading(offset).is_empty())
            }
        }
    }
}

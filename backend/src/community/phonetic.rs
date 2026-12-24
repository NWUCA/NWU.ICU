//! Read-only dictionary. All offsets are into embedded, validated build inputs.
const SINGLE: &[u8] = include_bytes!("readings/single.bin");
const TREE: &[u8] = include_bytes!("readings/tree.bin");
const FOLD: &[u8] = include_bytes!("readings/fold.bin");
const POOL: &[u8] = include_bytes!("readings/pool.bin");

fn word(bytes: &[u8], pos: usize) -> usize {
    u32::from_le_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]) as usize
}
fn reading(off: usize) -> &'static str {
    let len = usize::from(u16::from_le_bytes([POOL[off], POOL[off + 1]]));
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

// Phrases are stored without syllable separators. Match the known syllables
// from both ends. Treat unresolved adjacent ambiguous characters as one span.
fn boundaries(mut chars: &[char], mut phrase: &str, mut off: usize, ends: &mut Vec<usize>) {
    let base = ends.len();
    ends.resize(base + chars.len(), off + phrase.len());
    let mut dst = &mut ends[base..];
    while chars.len() > 1 {
        let last = chars.len() - 1;
        let front = single(chars[0]);
        let back = single(chars[last]);
        if front > 1
            && let Some(rest) = phrase.strip_prefix(reading(front))
        {
            off += phrase.len() - rest.len();
            dst[0] = off;
            dst = &mut dst[1..];
            chars = &chars[1..];
            phrase = rest;
        } else if back > 1
            && let Some(rest) = phrase.strip_suffix(reading(back))
        {
            dst[last] = off + phrase.len();
            dst = &mut dst[..last];
            chars = &chars[..last];
            phrase = rest;
        } else {
            break;
        }
    }
    dst.fill(off + phrase.len());
}

fn han(mut run: &[char], out: &mut String, mut ends: Option<&mut Vec<usize>>) {
    while !run.is_empty() {
        let mut node = &TREE[..16];
        let mut used = 0;
        for &c in run {
            let first = word(node, 4) * 16;
            let len = word(node, 8) * 16;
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
                boundaries(&run[..used], phrase, out.len(), ends)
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

// UI consumes Unicode scalar offsets, never UTF-8 byte positions.
fn hits(s: &str, needle: &str, ends: &[usize], out: &mut Vec<(usize, usize)>) {
    if needle.is_empty() {
        return;
    }
    for (start, part) in s.match_indices(needle) {
        let lo = ends.partition_point(|&e| e <= start);
        let hi = ends.partition_point(|&e| e < start + part.len());
        if let Some(end) = ends.get(hi) {
            out.push((lo, ends.partition_point(|e| e <= end)));
        }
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
    fn dictionary_bounds() {
        for record in TREE.chunks_exact(16) {
            assert!((word(record, 4) + word(record, 8)) * 16 <= TREE.len());
            let offset = word(record, 12);
            if offset > 0 {
                assert!(!reading(offset).is_empty())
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

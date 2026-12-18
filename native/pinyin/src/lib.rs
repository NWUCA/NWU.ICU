//! NWU.ICU's joined, untoned pinyin and search-result spans.
//! Tables are generated at build time by make_tables.py, shared read-only after fork.
use pyo3::prelude::*;

const SINGLE: &[u8] = include_bytes!("../tables/single.bin");
const TREE: &[u8] = include_bytes!("../tables/tree.bin");
const FOLD: &[u8] = include_bytes!("../tables/fold.bin");
const POOL: &[u8] = include_bytes!("../tables/pool.bin");

#[inline]
fn u32_at(data: &[u8], at: usize) -> usize {
    u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) as usize
}

#[inline]
fn text_at(offset: usize) -> &'static str {
    let len = u16::from_le_bytes(POOL[offset..offset + 2].try_into().unwrap()) as usize;
    std::str::from_utf8(&POOL[offset + 2..offset + 2 + len]).unwrap()
}

// Return the byte offset of a matching fixed-size record, sorted by scalar value.
#[inline]
fn lookup<const STRIDE: usize>(data: &[u8], start: usize, count: usize, c: char) -> Option<usize> {
    let (mut low, mut high) = (start, start + count);
    while low < high {
        let mid = low + (high - low) / 2;
        let at = mid * STRIDE;
        match u32_at(data, at).cmp(&(c as usize)) {
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
            std::cmp::Ordering::Equal => return Some(at),
        }
    }
    None
}

#[inline]
fn single(c: char) -> usize {
    let at = c as usize * 4;
    if at < SINGLE.len() {
        u32_at(SINGLE, at)
    } else {
        0
    }
}

fn push_single(s: &mut String, c: char) {
    match single(c) {
        0 | 1 => s.push(c),
        offset => s.push_str(text_at(offset)),
    }
}

fn push_han_run(mut run: &[char], out: &mut String) {
    while !run.is_empty() {
        if run.len() == 1 {
            push_single(out, run[0]);
            break;
        }
        let (mut node, mut used) = (0, 0);
        for &c in run {
            let first = u32_at(TREE, node + 4);
            let n = u32_at(TREE, node + 8);
            let Some(child) = lookup::<16>(TREE, first, n, c) else {
                break;
            };
            node = child;
            used += 1;
        }
        let value = u32_at(TREE, node + 12);
        // pypinyin 0.52's strict segmentation uses the longest *prefix*. If
        // incomplete at the end of the Han run, emit all remaining singles.
        // If incomplete in the middle, advance one character and retry.
        if value != 0 {
            out.push_str(text_at(value));
            run = &run[used..];
        } else if used == run.len() {
            for &c in run {
                push_single(out, c);
            }
            break;
        } else {
            push_single(out, run[0]);
            run = &run[1..];
        }
    }
}

#[pyfunction]
fn to_pinyin(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 2);
    let mut run = Vec::new();
    for c in text.chars() {
        if single(c) != 0 {
            run.push(c);
        } else {
            push_han_run(&run, &mut out);
            run.clear();
            out.push(c);
        }
    }
    push_han_run(&run, &mut out);
    out
}

fn push_folded(out: &mut String, c: char) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
    } else if let Some(pos) = lookup::<8>(FOLD, 0, FOLD.len() / 8, c) {
        out.push_str(text_at(u32_at(FOLD, pos + 4)));
    } else {
        out.push(c);
    }
}

fn folded(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        push_folded(&mut out, c);
    }
    out
}

#[pyfunction]
fn get_search_highlight_ranges(content: &str, query: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    if query.is_empty() || content.is_empty() {
        return spans;
    }

    // Preserve the existing Python casefolded code-point offsets for direct hits.
    let raw = folded(content);
    let needle = folded(query);
    let size = needle.chars().count();
    let (mut cursor, mut idx) = (0, 0);
    for (start, _) in raw.match_indices(&needle) {
        idx += raw[cursor..start].chars().count();
        spans.push((idx, idx + size));
        cursor = start;
    }

    // Search uses word readings in the query but isolated characters in the body.
    // Byte-end offsets avoid rescanning every character for each pinyin hit.
    let mut py = String::with_capacity(content.len() + content.len() / 2);
    let mut ends = Vec::with_capacity(content.chars().count());
    for c in content.chars() {
        match single(c) {
            0 | 1 => push_folded(&mut py, c),
            offset => py.push_str(text_at(offset)),
        }
        ends.push(py.len());
    }
    let py_query = folded(&to_pinyin(query));
    if !py_query.is_empty() {
        for (start, hit) in py.match_indices(&py_query) {
            let lo = ends.partition_point(|&e| e <= start);
            let hi = ends.partition_point(|&e| e < start + hit.len()) + 1;
            spans.push((lo, hi));
        }
    }
    spans.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
    for (start, end) in spans {
        if let Some(last) = merged.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

#[pymodule]
fn nwu_pinyin(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(to_pinyin, m)?)?;
    m.add_function(wrap_pyfunction!(get_search_highlight_ranges, m)?)?;
    Ok(())
}

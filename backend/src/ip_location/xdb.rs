//! Read the official ip2region XDB v3 snapshots. See https://ip2region.net/doc/xdb/structure.
//! The header points at the last record, but vector ends are exclusive.
use super::Location;
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    net::IpAddr,
    path::Path,
    sync::Mutex,
};

const HEADER: usize = 256;
const VECTORS: usize = 65536 * 8;
const DATA: u32 = (HEADER + VECTORS) as u32;
const MAX_TEXT: usize = 1024;

pub(super) struct Database {
    file: Mutex<File>,
    vectors: Vec<u8>,
    index: u32,
    v6: bool,
}

fn short(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

struct Segment {
    first: u128,
    last: u128,
    offset: u32,
    len: u16,
}

impl Segment {
    fn read(reader: &mut impl Read, v6: bool, index: u32) -> Result<Self> {
        let mut buf = [0; 38];
        let size = if v6 { 38 } else { 14 };
        reader.read_exact(&mut buf[..size])?;
        // IPv4 is little-endian for compatibility with XDB v2. IPv6 is in network order.
        let (first, last) = if v6 {
            (
                u128::from_be_bytes(buf[..16].try_into()?),
                u128::from_be_bytes(buf[16..32].try_into()?),
            )
        } else {
            (u128::from(word(&buf)), u128::from(word(&buf[4..])))
        };
        let len = short(&buf[size - 6..]);
        let offset = word(&buf[size - 4..]);
        ensure!(
            first <= last
                && (1..=MAX_TEXT).contains(&usize::from(len))
                && offset >= DATA
                && offset <= index - u32::from(len),
            "invalid XDB segment"
        );
        Ok(Self {
            first,
            last,
            offset,
            len,
        })
    }
}

impl Database {
    pub(super) fn open(path: &Path, v6: bool) -> Result<Self> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= super::LIMIT,
            "invalid XDB file"
        );
        let mut header = [0; HEADER];
        file.read_exact(&mut header)?;
        ensure!(
            short(&header) == 3
                && short(&header[2..]) == 1
                && short(&header[16..]) == if v6 { 6 } else { 4 }
                && short(&header[18..]) == 4,
            "unsupported XDB header"
        );
        let index = word(&header[8..]);
        let last = word(&header[12..]);
        let size = if v6 { 38 } else { 14 };
        let eof = meta.len() as u32;
        ensure!(
            index > DATA && index <= last && last.checked_add(size) == Some(eof),
            "invalid XDB index"
        );

        let mut vectors = vec![0; VECTORS];
        file.read_exact(&mut vectors)?;
        let mut reader = BufReader::with_capacity(65536, &mut file);
        reader.seek(SeekFrom::Start(index.into()))?;
        let mut cursor = index;
        let mut next_text = DATA;
        let mut boundaries = vec![DATA];
        let shift = if v6 { 112 } else { 16 };
        for (prefix, vector) in vectors.chunks_exact(8).enumerate() {
            let (start, end) = (word(vector), word(&vector[4..]));
            if start == 0 && end == 0 {
                continue;
            }
            ensure!(
                start == cursor && start < end && end <= eof && (end - start).is_multiple_of(size),
                "invalid XDB vector"
            );
            let mut previous = None;
            while cursor < end {
                let row = Segment::read(&mut reader, v6, index)?;
                ensure!(
                    row.first >> shift == prefix as u128
                        && row.last >> shift == prefix as u128
                        && previous.is_none_or(|last: u128| last.checked_add(1) == Some(row.first)),
                    "invalid XDB address range"
                );
                previous = Some(row.last);
                // The generator writes each unique location in first-use order.
                // Verify that every reused record has exactly the original span.
                if row.offset == next_text {
                    next_text += u32::from(row.len);
                    boundaries.push(next_text);
                } else {
                    let end = boundaries
                        .binary_search(&row.offset)
                        .ok()
                        .and_then(|i| boundaries.get(i + 1));
                    ensure!(
                        end.copied() == Some(row.offset + u32::from(row.len)),
                        "invalid XDB reference"
                    );
                }
                cursor += size;
            }
        }
        ensure!(cursor == eof && next_text == index, "incomplete XDB");
        reader.seek(SeekFrom::Start(DATA.into()))?;
        let mut buf = [0; MAX_TEXT];
        for span in boundaries.windows(2) {
            let text = &mut buf[..(span[1] - span[0]) as usize];
            reader.read_exact(text)?;
            fields(text)?;
        }
        Ok(Self {
            file: Mutex::new(file),
            vectors,
            index,
            v6,
        })
    }

    pub(super) fn lookup(&self, ip: IpAddr) -> Result<Option<Location>> {
        let (key, shift, size) = match ip.to_canonical() {
            IpAddr::V4(ip) if !self.v6 => (u128::from(ip.to_bits()), 16, 14),
            IpAddr::V6(ip) if self.v6 => (ip.to_bits(), 112, 38),
            _ => return Ok(None),
        };
        let vector = &self.vectors[((key >> shift) as usize * 8)..];
        let mut low = word(vector);
        let mut high = word(&vector[4..]);
        let mut file = self.file.lock().unwrap_or_else(|e| e.into_inner());
        while low < high {
            let mid = low + ((high - low) / size / 2) * size;
            file.seek(SeekFrom::Start(mid.into()))?;
            let row = Segment::read(&mut *file, self.v6, self.index)?;
            if key < row.first {
                high = mid;
            } else if key > row.last {
                low = mid + size;
            } else {
                file.seek(SeekFrom::Start(row.offset.into()))?;
                let mut buf = [0; MAX_TEXT];
                let text = &mut buf[..usize::from(row.len)];
                file.read_exact(text)?;
                return location(text);
            }
        }
        Ok(None)
    }
}

// Official records contain country, province, city, ISP and ISO alpha-2.
fn fields(bytes: &[u8]) -> Result<[&str; 4]> {
    let text = std::str::from_utf8(bytes)?;
    ensure!(!text.chars().any(char::is_control), "invalid XDB text");
    let mut parts = text.split('|');
    let values = std::array::from_fn(|_| match parts.next().unwrap_or_default().trim() {
        "0" | "Reserved" | "内网IP" => "",
        value => value,
    });
    ensure!(
        parts.next().is_some() && parts.next().is_none(),
        "invalid XDB fields"
    );
    Ok(values)
}

fn location(bytes: &[u8]) -> Result<Option<Location>> {
    let [country, province, city, isp] = fields(bytes)?;
    let mut names = Vec::new();
    for name in [country, province, city] {
        if name.is_empty() || names.contains(&name) {
            continue;
        }
        if let Some(base) = name.strip_suffix('市')
            && names.last() == Some(&base)
        {
            names.pop();
        }
        names.push(name);
    }
    Ok((!names.is_empty() || !isp.is_empty()).then(|| Location {
        region: names.join(" "),
        isp: isp.to_owned(),
    }))
}

#[cfg(test)]
pub(super) fn fixture(v6: bool) -> Vec<u8> {
    let text = "中国|浙江省|杭州市|阿里|CN";
    let second = "Japan|Tokyo|Tokyo|0|JP";
    let mut data = vec![0; DATA as usize];
    data.extend_from_slice(text.as_bytes());
    data.extend_from_slice(second.as_bytes());
    let index = data.len() as u32;
    let (prefix, size) = if v6 { (0x2400, 38) } else { (0xdf05, 14) };
    data[..4].copy_from_slice(&[3, 0, 1, 0]);
    data[8..12].copy_from_slice(&index.to_le_bytes());
    data[12..16].copy_from_slice(&(index + size).to_le_bytes());
    data[16..20].copy_from_slice(&[if v6 { 6 } else { 4 }, 0, 4, 0]);
    let vector = HEADER + prefix * 8;
    data[vector..vector + 4].copy_from_slice(&index.to_le_bytes());
    data[vector + 4..vector + 8].copy_from_slice(&(index + 2 * size).to_le_bytes());
    let mut offset = DATA;
    for (i, record) in [text, second].into_iter().enumerate() {
        if v6 {
            let start = (prefix as u128) << 112 | (i as u128) << 111;
            data.extend_from_slice(&start.to_be_bytes());
            data.extend_from_slice(&(start + (1 << 111) - 1).to_be_bytes());
        } else {
            let start = (prefix as u32) << 16 | (i as u32) << 15;
            data.extend_from_slice(&start.to_le_bytes());
            data.extend_from_slice(&(start + 32767).to_le_bytes());
        }
        data.extend_from_slice(&(record.len() as u16).to_le_bytes());
        data.extend_from_slice(&offset.to_le_bytes());
        offset += record.len() as u32;
    }
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_address_families_and_inclusive_boundaries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.xdb");
        for (v6, start, left, right, end, absent) in [
            (
                false,
                "223.5.0.0",
                "::ffff:223.5.127.255",
                "223.5.128.0",
                "223.5.255.255",
                "223.6.0.0",
            ),
            (
                true,
                "2400::",
                "2400:7fff:ffff:ffff:ffff:ffff:ffff:ffff",
                "2400:8000::",
                "2400:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
                "2401::",
            ),
        ] {
            std::fs::write(&path, fixture(v6))?;
            assert!(Database::open(&path, !v6).is_err());
            let db = Database::open(&path, v6)?;
            for ip in [start, left] {
                let hit = db.lookup(ip.parse()?)?.unwrap();
                assert_eq!(hit.region, "中国 浙江省 杭州市");
                assert_eq!(hit.isp, "阿里");
            }
            for ip in [right, end] {
                let hit = db.lookup(ip.parse()?)?.unwrap();
                assert_eq!(hit.region, "Japan Tokyo");
                assert!(hit.isp.is_empty());
            }
            assert_eq!(db.lookup(absent.parse()?)?, None);
        }
        Ok(())
    }

    #[test]
    fn reject_damaged_snapshots_before_use() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.xdb");
        let bytes = fixture(false);
        let index = word(&bytes[8..]) as usize;
        let vector = HEADER + 0xdf05 * 8;
        for pos in [
            0,
            18,
            12,
            vector,
            vector + 4,
            DATA as usize,
            index + 3,
            index + 10,
        ] {
            let mut damaged = bytes.clone();
            damaged[pos] ^= 0xff;
            std::fs::write(&path, damaged)?;
            assert!(Database::open(&path, false).is_err(), "offset {pos}");
        }
        std::fs::write(&path, &bytes[..bytes.len() - 1])?;
        assert!(Database::open(&path, false).is_err());
        Ok(())
    }

    #[test]
    fn repeated_records_must_match_the_original_offset_and_length() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.xdb");
        let mut bytes = fixture(false);
        let last = word(&bytes[12..]) as usize;
        let vector = HEADER + 0xdf05 * 8;
        // Split the last range into two adjacent entries that share one record.
        bytes.extend_from_within(last..);
        bytes[last + 4..last + 8].copy_from_slice(&0xdf05_bfffu32.to_le_bytes());
        bytes[last + 14..last + 18].copy_from_slice(&0xdf05_c000u32.to_le_bytes());
        bytes[12..16].copy_from_slice(&(last as u32 + 14).to_le_bytes());
        bytes[vector + 4..vector + 8].copy_from_slice(&(last as u32 + 28).to_le_bytes());
        std::fs::write(&path, &bytes)?;
        Database::open(&path, false)?;
        for pos in [last + 22, last + 24] {
            let mut damaged = bytes.clone();
            damaged[pos] -= 1;
            std::fs::write(&path, damaged)?;
            assert!(Database::open(&path, false).is_err());
        }
        Ok(())
    }

    #[test]
    fn placeholders_municipalities_and_overseas_names() -> Result<()> {
        assert!(location(b"Reserved|Reserved|Reserved|0|0")?.is_none());
        assert!(location(b"0||0|0|0")?.is_none());
        assert!(location(b"country|region|city|ISP").is_err());
        assert!(location(b"a|b|c|d|e|f").is_err());
        assert!(location(b"country|region|city|ISP\n|XX").is_err());
        for province in ["北京", "北京市"] {
            let row = format!("中国|{province}|北京市|腾讯|CN");
            assert_eq!(location(row.as_bytes())?.unwrap().region, "中国 北京市");
        }
        let row = location(b"United States|0|Mountain View|Google LLC|US")?.unwrap();
        assert_eq!(row.region, "United States Mountain View");
        assert_eq!(row.isp, "Google LLC");
        Ok(())
    }
}

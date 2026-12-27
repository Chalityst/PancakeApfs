use crate::{bytes, u16_at, u32_at, u64_at, u8_at, utf16_at, Error, Result};

pub const STANDARD_INFORMATION: u32 = 0x10;
pub const ATTRIBUTE_LIST: u32 = 0x20;
pub const FILE_NAME: u32 = 0x30;
pub const VOLUME_NAME: u32 = 0x60;
pub const VOLUME_INFORMATION: u32 = 0x70;
pub const DATA: u32 = 0x80;
pub const INDEX_ROOT: u32 = 0x90;
pub const INDEX_ALLOCATION: u32 = 0xa0;
pub const BITMAP: u32 = 0xb0;
pub const REPARSE_POINT: u32 = 0xc0;
pub const OBJECT_ID: u32 = 0x40;
pub const SECURITY_DESCRIPTOR: u32 = 0x50;

const STRIDE: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run {
    /// None is a hole, which reads as zeros.
    pub lcn: Option<u64>,
    pub clusters: u64,
}

#[derive(Debug, Clone)]
pub enum Content {
    Resident(Vec<u8>),
    Mapped { runs: Vec<Run>, size: u64, initialized: u64, unit_shift: u8 },
}

#[derive(Debug, Clone)]
pub struct Attribute {
    pub kind: u32,
    pub name: String,
    pub flags: u16,
    pub first_vcn: u64,
    pub content: Content,
}

pub struct Record {
    pub sequence: u16,
    pub flags: u16,
    pub base: u64,
    pub attributes: Vec<Attribute>,
}

impl Record {
    pub fn in_use(&self) -> bool {
        self.flags & 1 != 0
    }
    pub fn is_directory(&self) -> bool {
        self.flags & 2 != 0
    }

    pub fn parse(mut raw: Vec<u8>) -> Result<Record> {
        fix_up(&mut raw, b"FILE")?;
        let used = u32_at(&raw, 24)? as usize;
        let body = bytes(&raw, 0, used)?;
        let mut attributes = Vec::new();
        let mut pos = u16_at(body, 20)? as usize;
        loop {
            let kind = u32_at(body, pos)?;
            if kind == u32::MAX {
                break;
            }
            let length = u32_at(body, pos + 4)? as usize;
            if length < 24 || length % 8 != 0 {
                return Err(Error::Corrupt("bad attribute length"));
            }
            attributes.push(parse_attribute(kind, bytes(body, pos, length)?)?);
            pos += length;
        }
        Ok(Record {
            sequence: u16_at(body, 16)?,
            flags: u16_at(body, 22)?,
            base: u64_at(body, 32)?,
            attributes,
        })
    }
}

fn parse_attribute(kind: u32, a: &[u8]) -> Result<Attribute> {
    let name = utf16_at(a, u16_at(a, 10)? as usize, u8_at(a, 9)? as usize)?;
    let flags = u16_at(a, 12)?;
    if u8_at(a, 8)? == 0 {
        let value = bytes(a, u16_at(a, 20)? as usize, u32_at(a, 16)? as usize)?.to_vec();
        return Ok(Attribute { kind, name, flags, first_vcn: 0, content: Content::Resident(value) });
    }
    let first_vcn = u64_at(a, 16)?;
    let last_vcn = u64_at(a, 24)?;
    let runs = decode_runs(a.get(u16_at(a, 32)? as usize..).ok_or(Error::Corrupt("bad run list"))?)?;
    let covered = runs.iter().try_fold(0u64, |sum, r| sum.checked_add(r.clusters));
    // An empty attribute has a last VCN of -1.
    if covered != Some(last_vcn.wrapping_add(1).wrapping_sub(first_vcn)) {
        return Err(Error::Corrupt("run list has the wrong length"));
    }
    // Sizes are only stored with the first part of an attribute.
    let (size, initialized) = if first_vcn == 0 { (u64_at(a, 48)?, u64_at(a, 56)?) } else { (0, 0) };
    Ok(Attribute {
        kind,
        name,
        flags,
        first_vcn,
        content: Content::Mapped { runs, size, initialized, unit_shift: u8_at(a, 34)? },
    })
}

pub fn decode_runs(b: &[u8]) -> Result<Vec<Run>> {
    let mut runs = Vec::new();
    let mut pos = 0;
    let mut lcn = 0i64;
    loop {
        let header = u8_at(b, pos)?;
        if header == 0 {
            return Ok(runs);
        }
        let (n, m) = ((header & 15) as usize, (header >> 4) as usize);
        if n == 0 || n > 8 || m > 8 {
            return Err(Error::Corrupt("bad run header"));
        }
        let clusters = signed(bytes(b, pos + 1, n)?);
        if clusters <= 0 {
            return Err(Error::Corrupt("bad run length"));
        }
        let lcn_or_hole = if m == 0 {
            None
        } else {
            lcn = lcn
                .checked_add(signed(bytes(b, pos + 1 + n, m)?))
                .filter(|l| *l >= 0)
                .ok_or(Error::Corrupt("bad run position"))?;
            Some(lcn as u64)
        };
        runs.push(Run { lcn: lcn_or_hole, clusters: clusters as u64 });
        pos += 1 + n + m;
    }
}

fn signed(b: &[u8]) -> i64 {
    let mut full = [if b[b.len() - 1] & 0x80 != 0 { 0xff } else { 0 }; 8];
    full[..b.len()].copy_from_slice(b);
    i64::from_le_bytes(full)
}

/// Puts the per-sector markers back, with a new number so that a half-finished write is noticed.
pub fn protect(raw: &mut [u8]) -> Result<()> {
    let table = u16_at(raw, 4)? as usize;
    let count = u16_at(raw, 6)? as usize;
    if raw.len() % STRIDE != 0 || count != raw.len() / STRIDE + 1 || table + count * 2 > STRIDE - 2 {
        return Err(Error::Corrupt("bad update sequence"));
    }
    let next = match u16_at(raw, table)?.wrapping_add(1) {
        0 | u16::MAX => 1,
        n => n,
    };
    raw[table..table + 2].copy_from_slice(&next.to_le_bytes());
    for i in 1..count {
        let end = i * STRIDE - 2;
        raw.copy_within(end..end + 2, table + i * 2);
        raw[end..end + 2].copy_from_slice(&next.to_le_bytes());
    }
    Ok(())
}

/// The stored form of a run list.
pub fn encode_runs(runs: &[Run]) -> Vec<u8> {
    fn number(n: i64) -> Vec<u8> {
        let all = n.to_le_bytes();
        // As few bytes as keep the value, including its sign.
        let length = (1..8).find(|l| signed(&all[..*l]) == n).unwrap_or(8);
        all[..length].to_vec()
    }
    let mut out = Vec::new();
    let mut last = 0i64;
    for run in runs {
        let clusters = number(run.clusters as i64);
        let step = run.lcn.map_or(Vec::new(), |lcn| number(lcn as i64 - last));
        last = run.lcn.map_or(last, |lcn| lcn as i64);
        out.push((step.len() << 4 | clusters.len()) as u8);
        out.extend(clusters);
        out.extend(step);
    }
    out.push(0);
    out
}

/// The stored form of an attribute whose value is in its record.
pub fn resident(kind: u32, name: &str, id: u16, value: &[u8]) -> Vec<u8> {
    let (mut out, start) = head(kind, name, id, 24, value.len());
    out[16..20].copy_from_slice(&(value.len() as u32).to_le_bytes());
    out[20..22].copy_from_slice(&(start as u16).to_le_bytes());
    out[22] = (kind == FILE_NAME) as u8; // it is also in a folder's index
    out[start..start + value.len()].copy_from_slice(value);
    out
}

/// The stored form of an attribute whose value is in clusters. `sizes` in bytes: allocated, used, initialized.
pub fn mapped(kind: u32, name: &str, id: u16, runs: &[Run], sizes: [u64; 3]) -> Vec<u8> {
    let coded = encode_runs(runs);
    let clusters: u64 = runs.iter().map(|r| r.clusters).sum();
    let (mut out, start) = head(kind, name, id, 64, coded.len());
    out[8] = 1;
    out[24..32].copy_from_slice(&clusters.wrapping_sub(1).to_le_bytes());
    out[32..34].copy_from_slice(&(start as u16).to_le_bytes());
    for (i, size) in sizes.iter().enumerate() {
        out[40 + i * 8..48 + i * 8].copy_from_slice(&size.to_le_bytes());
    }
    out[start..start + coded.len()].copy_from_slice(&coded);
    out
}

/// What both forms have in common, and where the value goes.
fn head(kind: u32, name: &str, id: u16, size: usize, value: usize) -> (Vec<u8>, usize) {
    let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let start = (size + name.len()).div_ceil(8) * 8;
    let mut out = vec![0; (start + value).div_ceil(8) * 8];
    let length = out.len() as u32;
    out[..4].copy_from_slice(&kind.to_le_bytes());
    out[4..8].copy_from_slice(&length.to_le_bytes());
    out[9] = (name.len() / 2) as u8;
    out[10..12].copy_from_slice(&(size as u16).to_le_bytes());
    out[14..16].copy_from_slice(&id.to_le_bytes());
    out[size..size + name.len()].copy_from_slice(&name);
    (out, start)
}

/// An unused record without its sector markers. `mark` is their last number.
pub fn blank(size: usize, number: u64, sequence: u16, mark: u16) -> Vec<u8> {
    let mut raw = vec![0; size];
    let count = size / STRIDE + 1;
    let start = (48 + count * 2).div_ceil(8) * 8;
    raw[..4].copy_from_slice(b"FILE");
    raw[4] = 48;
    raw[6..8].copy_from_slice(&(count as u16).to_le_bytes());
    raw[16..18].copy_from_slice(&sequence.to_le_bytes());
    raw[20..22].copy_from_slice(&(start as u16).to_le_bytes());
    raw[24..28].copy_from_slice(&(start as u32 + 8).to_le_bytes());
    raw[28..32].copy_from_slice(&(size as u32).to_le_bytes());
    raw[44..48].copy_from_slice(&(number as u32).to_le_bytes());
    raw[48..50].copy_from_slice(&mark.to_le_bytes());
    raw[start..start + 4].fill(0xff);
    raw
}

/// Replaces an attribute or adds it in the right place. `build` gets the attribute's number.
pub fn set_attribute(raw: &mut [u8], kind: u32, name: &str, build: impl Fn(u16) -> Vec<u8>) -> Result<()> {
    if let Some(place) = locate_named(raw, kind, name)? {
        let id = u16_at(raw, place.0 + 14)?;
        return replace(raw, place, &build(id));
    }
    let id = u16_at(raw, 40)?;
    // Sorted by kind. Nothing here adds a second one of the same kind with a different name.
    let at = positions(raw)?.into_iter().find(|p| p.0 > kind).map_or(u32_at(raw, 24)? as usize - 8, |p| p.1);
    replace(raw, (at, 0), &build(id))?;
    raw[40..42].copy_from_slice(&id.wrapping_add(1).to_le_bytes());
    Ok(())
}

/// The kind, start and length of every attribute in a record.
pub fn positions(raw: &[u8]) -> Result<Vec<(u32, usize, usize)>> {
    let mut all = Vec::new();
    let mut at = u16_at(raw, 20)? as usize;
    loop {
        let kind = u32_at(raw, at)?;
        if kind == u32::MAX {
            return Ok(all);
        }
        let length = u32_at(raw, at + 4)? as usize;
        if length < 24 {
            return Err(Error::Corrupt("bad attribute length"));
        }
        all.push((kind, at, length));
        at += length;
    }
}

/// Replaces an attribute, given its place in a record whose sector markers are undone.
pub fn replace(raw: &mut [u8], (start, length): (usize, usize), new: &[u8]) -> Result<()> {
    let used = u32_at(raw, 24)? as usize;
    let rest = bytes(raw, 0, used)?.get(start + length..).ok_or(Error::Corrupt("bad attribute length"))?.to_vec();
    let end = start + new.len() + rest.len();
    if end > raw.len() {
        return Err(Error::Unsupported("files that need more than one record"));
    }
    raw[start..start + new.len()].copy_from_slice(new);
    raw[start + new.len()..end].copy_from_slice(&rest);
    raw[end..].fill(0);
    raw[24..28].copy_from_slice(&(end as u32).to_le_bytes());
    Ok(())
}

/// Where the first part of an unnamed attribute is in a record: its start and length.
pub fn locate(raw: &[u8], kind: u32) -> Result<Option<(usize, usize)>> {
    locate_named(raw, kind, "")
}

pub fn locate_named(raw: &[u8], kind: u32, name: &str) -> Result<Option<(usize, usize)>> {
    let mut pos = u16_at(raw, 20)? as usize;
    loop {
        let found = u32_at(raw, pos)?;
        if found == u32::MAX {
            return Ok(None);
        }
        let length = u32_at(raw, pos + 4)? as usize;
        if length < 24 {
            return Err(Error::Corrupt("bad attribute length"));
        }
        let first = u8_at(raw, pos + 8)? == 0 || u64_at(raw, pos + 16)? == 0;
        let units = u8_at(raw, pos + 9)? as usize;
        if found == kind && first && utf16_at(raw, pos + u16_at(raw, pos + 10)? as usize, units)? == name {
            return Ok(Some((pos, length)));
        }
        pos += length;
    }
}

/// Checks and undoes the per-sector markers that reveal half-written records.
pub fn fix_up(raw: &mut [u8], magic: &[u8; 4]) -> Result<()> {
    if bytes(raw, 0, 4)? != magic {
        return Err(Error::Corrupt("bad record signature"));
    }
    let table = u16_at(raw, 4)? as usize;
    let count = u16_at(raw, 6)? as usize;
    if raw.len() % STRIDE != 0 || count != raw.len() / STRIDE + 1 {
        return Err(Error::Corrupt("bad update sequence"));
    }
    let saved = bytes(raw, table, count * 2)?.to_vec();
    for i in 1..count {
        let end = i * STRIDE - 2;
        if raw[end..end + 2] != saved[..2] {
            return Err(Error::Corrupt("record was only partly written"));
        }
        raw[end..end + 2].copy_from_slice(&saved[i * 2..i * 2 + 2]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_with_hole_and_negative_step() {
        let runs = decode_runs(&[0x21, 0x18, 0x34, 0x56, 0x01, 0x08, 0x11, 0x04, 0xf0, 0]).unwrap();
        assert_eq!(runs, vec![
            Run { lcn: Some(0x5634), clusters: 0x18 },
            Run { lcn: None, clusters: 8 },
            Run { lcn: Some(0x5624), clusters: 4 },
        ]);
    }

    #[test]
    fn encoded_runs_decode_to_the_same() {
        let run = |lcn, clusters| Run { lcn, clusters };
        let runs = [run(Some(127), 127), run(Some(255), 128), run(None, 32768), run(Some(1), 1), run(Some(1 << 40), 1 << 33)];
        assert_eq!(decode_runs(&encode_runs(&runs)).unwrap(), runs);
        assert_eq!(encode_runs(&[]), [0]);
    }

    #[test]
    fn bad_runs_are_errors() {
        for bad in [&[0x11u8, 1][..], &[0x11, 1, 0xff, 0], &[0x10, 0], &[0x01, 0x80, 0], &[0x99], &[]] {
            assert!(decode_runs(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn torn_record_is_an_error() {
        let mut raw = vec![0u8; 1024];
        raw[..8].copy_from_slice(&[b'F', b'I', b'L', b'E', 48, 0, 3, 0]);
        raw[48] = 7;
        raw[510] = 7;
        assert!(fix_up(&mut raw.clone(), b"FILE").is_err());
        raw[1022] = 7;
        assert!(fix_up(&mut raw, b"FILE").is_ok());
        assert_eq!((raw[510], raw[1022]), (0, 0));
    }

    #[test]
    fn garbage_never_panics() {
        let mut seed = 1u32;
        for _ in 0..20_000 {
            let mut raw = vec![0u8; 1024];
            for b in raw.iter_mut() {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                *b = seed as u8 & if seed & 0x300 == 0 { 0xff } else { 0x0f };
            }
            raw[..8].copy_from_slice(&[b'F', b'I', b'L', b'E', 48, 0, 3, 0]);
            let mark = [raw[48], raw[49]];
            raw[510..512].copy_from_slice(&mark);
            raw[1022..].copy_from_slice(&mark);
            raw[20..22].copy_from_slice(&56u16.to_le_bytes());
            raw[24..28].copy_from_slice(&1024u32.to_le_bytes());
            raw[60..64].copy_from_slice(&((seed % 60 + 3) * 8).to_le_bytes());
            let _ = Record::parse(raw);
        }
    }
}

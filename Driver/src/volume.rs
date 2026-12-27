use crate::device::Device;
use crate::record::*;
use crate::{bytes, lznt1, u16_at, u32_at, u64_at, u8_at, utf16_at, Error, Result};

pub const ROOT: u64 = 5;
pub(crate) const MFT_REF_MASK: u64 = (1 << 48) - 1;
const COMPRESSED: u16 = 0x0001;
const ENCRYPTED: u16 = 0x4000;
const UPPERCASE: u64 = 10;
const FIRST_USER_RECORD: u64 = 16;
/// The cluster bitmap's record.
pub(crate) const VOLUME_BITMAP: u64 = 6;
/// Volume flags: needs a check, resize the journal, upgrade, delete the change journal, repair object ids,
/// a check is running, changed by a check.
const NEEDS_WINDOWS: u16 = 0x0001 | 0x0002 | 0x0004 | 0x0010 | 0x0020 | 0x4000 | 0x8000;
/// Set in the tag of links, whose contents are somewhere else.
const LINK_TAG: u32 = 0x2000_0000;
/// Files that Windows stores in its CompactOS format look like holes.
const WOF_TAG: u32 = 0x8000_0017;

pub struct Volume {
    pub(crate) device: Device,
    /// Tells volumes apart.
    pub serial: u64,
    pub(crate) cluster: u64,
    pub(crate) clusters: u64,
    pub(crate) record_size: usize,
    pub(crate) mft: Attribute,
    /// The capital form of every UTF-16 unit.
    uppercase: Vec<u16>,
}

pub struct File {
    pub is_directory: bool,
    pub reparse_tag: Option<u32>,
    /// Windows times: 100 ns steps since 1601.
    pub modified: u64,
    pub changed: u64,
    pub accessed: u64,
    pub(crate) attributes: Vec<Attribute>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub reference: u64,
    pub is_directory: bool,
}

pub struct Info {
    pub label: String,
    pub version: (u8, u8),
    /// The volume was not closed cleanly, or Windows still has work to do on it.
    pub dirty: bool,
    pub hibernated: bool,
    pub size: u64,
}

impl Volume {
    pub fn open(device: Device) -> Result<Volume> {
        let boot = device.read(0, 512)?;
        if &boot[3..11] != b"NTFS    " || boot[510..] != [0x55, 0xaa] {
            return Err(Error::NotNtfs);
        }
        let sector = u16_at(&boot, 11)? as u64;
        let per_cluster = match boot[13] {
            n @ 0..=0x80 => n as u64,
            n if n >= 0xf4 => 1 << (256 - n as u32),
            _ => 0,
        };
        let cluster = sector * per_cluster;
        if !(512..=4096).contains(&sector) || !sector.is_power_of_two()
            || !cluster.is_power_of_two() || cluster > 2 << 20
        {
            return Err(Error::Corrupt("bad cluster size"));
        }
        let record_size = match boot[64] as i8 {
            n if n > 0 => n as u64 * cluster,
            n if (-16..=-9).contains(&n) => 1 << -n,
            _ => 0,
        };
        if !(512..=65536).contains(&record_size) || !record_size.is_power_of_two() {
            return Err(Error::Corrupt("bad record size"));
        }
        let start = u64_at(&boot, 48)?
            .checked_mul(cluster)
            .ok_or(Error::Corrupt("bad MFT position"))?;
        let first = Record::parse(device.read(start, record_size as usize)?)?;
        let list = first.attributes.iter().find(|a| a.kind == ATTRIBUTE_LIST).cloned();
        let mft = first
            .attributes
            .into_iter()
            .find(|a| a.kind == DATA && a.name.is_empty() && a.first_vcn == 0)
            .ok_or(Error::Corrupt("the MFT has no data"))?;
        let mut volume = Volume {
            device,
            serial: u64_at(&boot, 72)?,
            cluster,
            clusters: u64_at(&boot, 40)? / per_cluster,
            record_size: record_size as usize,
            mft,
            uppercase: Vec::new(),
        };
        if let Some(list) = list {
            // Each later part of a fragmented MFT is described inside an earlier part.
            let mut parts: Vec<(u64, u64)> = parse_list(&volume.read_all(&list, 1 << 20)?)?
                .into_iter()
                .filter(|e| e.kind == DATA && e.first_vcn > 0)
                .map(|e| (e.first_vcn, e.reference))
                .collect();
            parts.sort_unstable();
            for (vcn, reference) in parts {
                let part = volume
                    .record(reference & MFT_REF_MASK)?
                    .attributes
                    .into_iter()
                    .find(|a| a.kind == DATA && a.name.is_empty() && a.first_vcn == vcn)
                    .ok_or(Error::Corrupt("part of the MFT is missing"))?;
                append(&mut volume.mft, part)?;
            }
        }
        volume.uppercase = volume.read_uppercase().unwrap_or_else(simple_uppercase);
        Ok(volume)
    }

    fn read_uppercase(&self) -> Option<Vec<u16>> {
        let table = self.read_file(&self.file(UPPERCASE).ok()?, 0, 1 << 17).ok()?;
        (table.len() == 1 << 17).then(|| table.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect())
    }

    /// A name in the form that Windows compares: names are the same if these are equal.
    pub fn fold(&self, name: &str) -> Vec<u16> {
        self.fold_units(&name.encode_utf16().collect::<Vec<_>>())
    }

    pub(crate) fn fold_units(&self, name: &[u16]) -> Vec<u16> {
        name.iter().map(|unit| self.uppercase[*unit as usize]).collect()
    }

    fn record(&self, number: u64) -> Result<Record> {
        let at = number
            .checked_mul(self.record_size as u64)
            .ok_or(Error::Corrupt("bad record number"))?;
        let raw = self.read(&self.mft, at, self.record_size)?;
        if raw.len() != self.record_size {
            return Err(Error::Corrupt("record is outside the MFT"));
        }
        Record::parse(raw)
    }

    /// A record with its sector markers undone.
    pub(crate) fn raw_record(&self, number: u64) -> Result<Vec<u8>> {
        let at = number.checked_mul(self.record_size as u64).ok_or(Error::Corrupt("bad record number"))?;
        let mut raw = self.read(&self.mft, at, self.record_size)?;
        if raw.len() != self.record_size {
            return Err(Error::Corrupt("record is outside the MFT"));
        }
        fix_up(&mut raw, b"FILE")?;
        Ok(raw)
    }

    /// The numbers of all records that a file uses, the main one first.
    pub(crate) fn records_of(&self, reference: u64) -> Result<Vec<u64>> {
        let number = reference & MFT_REF_MASK;
        let mut all = vec![number];
        if let Some(list) = self.record(number)?.attributes.iter().find(|a| a.kind == ATTRIBUTE_LIST) {
            for entry in parse_list(&self.read_all(list, 1 << 20)?)? {
                let other = entry.reference & MFT_REF_MASK;
                if !all.contains(&other) {
                    all.push(other);
                }
            }
        }
        Ok(all)
    }

    /// Opens a file by its reference. A plain record number skips the reuse check.
    pub fn file(&self, reference: u64) -> Result<File> {
        let number = reference & MFT_REF_MASK;
        let base = self.record(number)?;
        let sequence = (reference >> 48) as u16;
        if !base.in_use() || base.base & MFT_REF_MASK != 0
            || (sequence != 0 && sequence != base.sequence)
        {
            return Err(Error::Corrupt("reference to a deleted file"));
        }
        let is_directory = base.is_directory();
        let list = base.attributes.iter().find(|a| a.kind == ATTRIBUTE_LIST).cloned();
        let mut parts = base.attributes;
        if let Some(list) = list {
            let mut others: Vec<u64> = parse_list(&self.read_all(&list, 1 << 20)?)?
                .iter()
                .map(|e| e.reference & MFT_REF_MASK)
                .filter(|n| *n != number)
                .collect();
            others.sort_unstable();
            others.dedup();
            for other in others {
                let extra = self.record(other)?;
                if !extra.in_use() || extra.base & MFT_REF_MASK != number {
                    return Err(Error::Corrupt("file record belongs to another file"));
                }
                parts.extend(extra.attributes);
            }
        }
        parts.sort_by(|a, b| (a.kind, &a.name, a.first_vcn).cmp(&(b.kind, &b.name, b.first_vcn)));
        let mut attributes: Vec<Attribute> = Vec::new();
        for part in parts {
            if part.first_vcn == 0 {
                attributes.push(part);
            } else {
                match attributes.last_mut() {
                    Some(last) if last.kind == part.kind && last.name == part.name => append(last, part)?,
                    _ => return Err(Error::Corrupt("start of an attribute is missing")),
                }
            }
        }
        let mut file = File { is_directory, reparse_tag: None, modified: 0, changed: 0, accessed: 0, attributes };
        if let Some(times) = file.attribute(STANDARD_INFORMATION, "") {
            let times = self.read(times, 0, 32)?;
            file.modified = u64_at(&times, 8)?;
            file.changed = u64_at(&times, 16)?;
            file.accessed = u64_at(&times, 24)?;
        }
        if let Some(reparse) = file.attribute(REPARSE_POINT, "") {
            file.reparse_tag = Some(u32_at(&self.read(reparse, 0, 4)?, 0)?);
        }
        Ok(file)
    }

    pub fn read_file(&self, file: &File, at: u64, len: usize) -> Result<Vec<u8>> {
        if file.is_directory {
            return Err(Error::Unsupported("reading a folder as a file"));
        }
        if file.reparse_tag == Some(WOF_TAG) {
            return Err(Error::Unsupported("files compressed with CompactOS"));
        }
        if file.reparse_tag.is_some() {
            return Err(Error::Unsupported("links and other special files"));
        }
        match file.attribute(DATA, "") {
            Some(data) => self.read(data, at, len),
            None => Ok(Vec::new()),
        }
    }

    /// The folder that holds this one. The root folder holds itself.
    pub fn parent(&self, directory: &File) -> Result<u64> {
        let name = directory.attribute(FILE_NAME, "").ok_or(Error::Corrupt("folder has no name"))?;
        u64_at(&self.read(name, 0, 8)?, 0)
    }

    pub fn size(&self) -> u64 {
        self.clusters.saturating_mul(self.cluster)
    }

    pub(crate) fn attribute_size(&self, a: &Attribute) -> u64 {
        a.size()
    }

    /// Free space in bytes. Reads the whole cluster bitmap.
    pub fn free(&self) -> Result<u64> {
        let file = self.file(VOLUME_BITMAP)?;
        if file.size() < self.clusters.div_ceil(8) {
            return Err(Error::Corrupt("cluster bitmap is too short"));
        }
        let (mut at, mut free, mut left) = (0u64, 0u64, self.clusters);
        while left > 0 {
            let data = self.read_file(&file, at, left.div_ceil(8).min(1 << 20) as usize)?;
            for byte in &data {
                let bits = left.min(8) as u32;
                free += ((!*byte) & (0xffu16 >> (8 - bits)) as u8).count_ones() as u64;
                left -= bits as u64;
            }
            at += data.len() as u64;
        }
        Ok(free.saturating_mul(self.cluster))
    }

    fn read_all(&self, a: &Attribute, limit: u64) -> Result<Vec<u8>> {
        if a.size() > limit {
            return Err(Error::Corrupt("metadata is too large"));
        }
        self.read(a, 0, a.size() as usize)
    }

    /// Reads up to `len` bytes. The result is shorter only at the end of the data.
    pub(crate) fn read(&self, a: &Attribute, at: u64, len: usize) -> Result<Vec<u8>> {
        let len = (len as u64).min(a.size().saturating_sub(at)) as usize;
        if len == 0 {
            return Ok(Vec::new());
        }
        if a.flags & ENCRYPTED != 0 {
            return Err(Error::Unsupported("encrypted files"));
        }
        let (runs, initialized, unit_shift) = match &a.content {
            Content::Resident(v) => return Ok(v[at as usize..at as usize + len].to_vec()),
            Content::Mapped { runs, initialized, unit_shift, .. } => (runs, *initialized, *unit_shift),
        };
        let mut out = if a.flags & COMPRESSED != 0 {
            if unit_shift != 4 || self.cluster > 4096 {
                return Err(Error::Unsupported("this kind of compression"));
            }
            let unit = self.cluster << unit_shift;
            let mut out = Vec::with_capacity(len);
            while out.len() < len {
                let pos = at + out.len() as u64;
                let data = self.read_unit(runs, pos / unit, unit)?;
                let skip = (pos % unit) as usize;
                let take = (data.len() - skip).min(len - out.len());
                out.extend_from_slice(&data[skip..skip + take]);
            }
            out
        } else {
            self.read_runs(runs, at, len)?
        };
        // Space past the initialized size holds old disk contents.
        let valid = initialized.saturating_sub(at).min(len as u64) as usize;
        out[valid..].fill(0);
        Ok(out)
    }

    fn read_runs(&self, runs: &[Run], at: u64, len: usize) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(len);
        let mut run_start = 0u64;
        for run in runs {
            let pos = at + out.len() as u64;
            let run_size = run.clusters.checked_mul(self.cluster).ok_or(Error::Corrupt("run is too long"))?;
            let run_end = run_start.checked_add(run_size).ok_or(Error::Corrupt("run is too long"))?;
            if pos < run_end {
                let take = (run_end - pos).min((len - out.len()) as u64) as usize;
                match run.lcn {
                    None => out.resize(out.len() + take, 0),
                    Some(lcn) => {
                        if lcn.checked_add(run.clusters).map_or(true, |end| end > self.clusters) {
                            return Err(Error::Corrupt("data is outside the volume"));
                        }
                        out.extend(self.device.read(lcn * self.cluster + (pos - run_start), take)?);
                    }
                }
                if out.len() == len {
                    return Ok(out);
                }
            }
            run_start = run_end;
        }
        Err(Error::Corrupt("data is missing"))
    }

    fn read_unit(&self, runs: &[Run], index: u64, unit: u64) -> Result<Vec<u8>> {
        let per_unit = unit / self.cluster;
        let (first, last) = (index * per_unit, (index + 1) * per_unit);
        let (mut vcn, mut stored) = (0u64, 0u64);
        for run in runs {
            let end = vcn + run.clusters;
            if run.lcn.is_some() {
                stored += end.min(last).saturating_sub(vcn.max(first));
            }
            vcn = end;
        }
        if stored == 0 {
            return Ok(vec![0; unit as usize]);
        }
        // The stored clusters always come first, followed by a hole.
        let data = self.read_runs(runs, index * unit, (stored * self.cluster) as usize)?;
        if stored == per_unit { Ok(data) } else { lznt1::decompress(&data, unit as usize) }
    }

    pub fn list(&self, directory: &File) -> Result<Vec<Entry>> {
        if !directory.is_directory {
            return Err(Error::Unsupported("listing something that is not a folder"));
        }
        if directory.reparse_tag.map_or(false, |tag| tag & LINK_TAG != 0) {
            return Err(Error::Unsupported("links to other folders"));
        }
        let root = directory
            .attribute(INDEX_ROOT, "$I30")
            .ok_or(Error::Corrupt("folder has no index"))?;
        let root = self.read_all(root, 1 << 16)?;
        let block = u32_at(&root, 8)? as usize;
        let mut entries = Vec::new();
        parse_index(bytes(&root, 16, root.len().saturating_sub(16))?, &mut entries)?;
        if let Some(blocks) = directory.attribute(INDEX_ALLOCATION, "$I30") {
            if !(512..=65536).contains(&block) || !block.is_power_of_two() {
                return Err(Error::Corrupt("bad index block size"));
            }
            let bitmap = directory
                .attribute(BITMAP, "$I30")
                .ok_or(Error::Corrupt("folder index has no bitmap"))?;
            let bitmap = self.read_all(bitmap, 1 << 24)?;
            for number in 0..blocks.size() / block as u64 {
                let used = bitmap.get((number / 8) as usize).map_or(false, |b| b >> (number % 8) & 1 != 0);
                if used {
                    let mut raw = self.read(blocks, number * block as u64, block)?;
                    fix_up(&mut raw, b"INDX")?;
                    parse_index(&raw[24..], &mut entries)?;
                }
            }
        }
        entries.retain(|e| e.reference & MFT_REF_MASK >= FIRST_USER_RECORD);
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(entries)
    }

    /// Finds a path such as "Users/me/file.txt". An exact match wins over a match that ignores case.
    pub fn find(&self, path: &str) -> Result<File> {
        self.file(self.find_reference(path)?)
    }

    pub fn find_reference(&self, path: &str) -> Result<u64> {
        let mut reference = ROOT;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            let entries = self.list(&self.file(reference)?)?;
            let mut same = entries.iter().filter(|e| self.fold(&e.name) == self.fold(part));
            let entry = match entries.iter().find(|e| e.name == part) {
                Some(exact) => exact,
                None => {
                    let entry = same.next().ok_or(Error::NotFound)?;
                    if same.next().is_some() {
                        return Err(Error::Refused("several names differ only in upper and lower case"));
                    }
                    entry
                }
            };
            reference = entry.reference;
        }
        Ok(reference)
    }

    pub fn info(&self) -> Result<Info> {
        let file = self.file(3)?;
        let label = match file.attribute(VOLUME_NAME, "") {
            Some(a) => self.read_all(a, 1024)?,
            None => Vec::new(),
        };
        let details = file
            .attribute(VOLUME_INFORMATION, "")
            .ok_or(Error::Corrupt("volume information is missing"))?;
        let details = self.read_all(details, 1024)?;
        let hibernated = match self.find("hiberfil.sys") {
            Ok(f) => {
                // A drive without Windows on it has only a short file.
                let start = self.read_file(&f, 0, 4096)?;
                start.len() < 4096 || start[..4].eq_ignore_ascii_case(b"hibr")
            }
            Err(Error::NotFound) => false,
            Err(e) => return Err(e),
        };
        Ok(Info {
            label: utf16_at(&label, 0, label.len() / 2)?,
            version: (u8_at(&details, 8)?, u8_at(&details, 9)?),
            dirty: u16_at(&details, 10)? & NEEDS_WINDOWS != 0,
            hibernated,
            size: self.size(),
        })
    }
}

impl File {
    pub(crate) fn attribute(&self, kind: u32, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| a.kind == kind && a.name == name)
    }
    pub fn size(&self) -> u64 {
        self.attribute(DATA, "").map_or(0, Attribute::size)
    }
}

impl Attribute {
    fn size(&self) -> u64 {
        match &self.content {
            Content::Resident(v) => v.len() as u64,
            Content::Mapped { size, .. } => *size,
        }
    }
}

fn simple_uppercase() -> Vec<u16> {
    let upper = |unit: u16| {
        let mut all = char::from_u32(unit as u32)?.to_uppercase();
        let first = u16::try_from(all.next()? as u32).ok()?;
        all.next().is_none().then_some(first)
    };
    (0..=u16::MAX).map(|unit| upper(unit).unwrap_or(unit)).collect()
}

fn append(first: &mut Attribute, part: Attribute) -> Result<()> {
    if let (Content::Mapped { runs, .. }, Content::Mapped { runs: more, .. }) =
        (&mut first.content, part.content)
    {
        if runs.iter().map(|r| r.clusters).sum::<u64>() == part.first_vcn {
            runs.extend(more);
            return Ok(());
        }
    }
    Err(Error::Corrupt("parts of an attribute do not fit together"))
}

struct ListEntry {
    kind: u32,
    first_vcn: u64,
    reference: u64,
}

fn parse_list(b: &[u8]) -> Result<Vec<ListEntry>> {
    let mut entries = Vec::new();
    let mut pos = 0;
    while pos < b.len() {
        let length = u16_at(b, pos + 4)? as usize;
        if length < 26 {
            return Err(Error::Corrupt("bad attribute list"));
        }
        entries.push(ListEntry {
            kind: u32_at(b, pos)?,
            first_vcn: u64_at(b, pos + 8)?,
            reference: u64_at(b, pos + 16)?,
        });
        pos += length;
    }
    Ok(entries)
}

/// `b` starts at an index header.
fn parse_index(b: &[u8], entries: &mut Vec<Entry>) -> Result<()> {
    let end = u32_at(b, 4)? as usize;
    let b = bytes(b, 0, end)?;
    let mut pos = u32_at(b, 0)? as usize;
    loop {
        let length = u16_at(b, pos + 8)? as usize;
        if u16_at(b, pos + 12)? & 2 != 0 {
            return Ok(());
        }
        if length < 16 {
            return Err(Error::Corrupt("bad index entry"));
        }
        let key = bytes(bytes(b, pos, length)?, 16, u16_at(b, pos + 10)? as usize)?;
        // Namespace 2 is the short DOS copy of a long name.
        if u8_at(key, 65)? != 2 {
            entries.push(Entry {
                name: utf16_at(key, 66, u8_at(key, 64)? as usize)?,
                reference: u64_at(b, pos)?,
                is_directory: u32_at(key, 56)? & 0x1000_0000 != 0,
            });
        }
        pos += length;
    }
}

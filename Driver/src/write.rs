//! Changes files on a volume. For now only the contents of existing files, which can also grow.
//!
//! The volume is marked as in need of a check before the first change, and the mark is removed only when
//! everything has reached the disk. If anything goes wrong in between, the mark stays and Windows checks
//! the volume. Nothing is written to a volume that was not closed cleanly.

use crate::device::Device;
use crate::record::*;
use crate::volume::{File, Info, Volume, MFT_REF_MASK, ROOT, VOLUME_BITMAP};
use crate::{bytes, u16_at, u32_at, u64_at, Error, Result};

const MFT_MIRROR: u64 = 1;
const LOG_FILE: u64 = 2;
const VOLUME: u64 = 3;
/// Lower records belong to the file system itself.
const FIRST_FILE: u64 = 24;
/// The folder of the change journal and other parts of the file system.
const EXTEND: u64 = 11;
const DIRTY: u16 = 1;
const DEEPEST: usize = 1 << 15;
const READ_ONLY_FILE: u32 = 1;

pub struct Writer {
    volume: Volume,
    /// How many of the first records have a second copy.
    mirrored: u64,
    /// Where the file system keeps its own data: first cluster and the one after the last, sorted.
    system: Vec<(u64, u64)>,
    marked: bool,
    broken: bool,
}

impl Writer {
    pub fn open(device: Device) -> Result<Writer> {
        let volume = Volume::open(device)?;
        let Info { version, dirty, hibernated, .. } = volume.info()?;
        if version != (3, 1) {
            return Err(Error::Refused("unknown NTFS version"));
        }
        if dirty {
            return Err(Error::Refused("the volume needs to be checked by Windows"));
        }
        if hibernated {
            return Err(Error::Refused("Windows is hibernated"));
        }
        if !log_is_clean(&volume)? {
            return Err(Error::Refused("Windows did not close the volume cleanly"));
        }
        let mirror = volume.file(MFT_MIRROR)?;
        let mirrored = mirror.size() / volume.record_size as u64;
        if mirrored < 4 {
            return Err(Error::Corrupt("the copy of the file table's start is too short"));
        }
        let system = system_clusters(&volume)?;
        let writer = Writer { volume, mirrored, system, marked: false, broken: false };
        for (first, end) in &writer.system {
            if !writer.is_used(*first, end - first)? {
                return Err(Error::Refused("space that the file system uses is marked as free"));
            }
        }
        // Windows does not keep later records up to date in the copy.
        let size = mirrored.min(FIRST_FILE) as usize * writer.volume.record_size;
        if writer.volume.read(&writer.volume.mft, 0, size)? != writer.volume.read_file(&mirror, 0, size)? {
            return Err(Error::Refused("the two copies of the file table's start differ"));
        }
        Ok(writer)
    }

    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// Checks everything that could make a change to this file unsafe.
    fn changeable(&self, reference: u64) -> Result<File> {
        if self.broken {
            return Err(Error::Refused("an earlier change failed"));
        }
        if reference & MFT_REF_MASK < FIRST_FILE {
            return Err(Error::Refused("this file belongs to the file system"));
        }
        let file = self.volume.file(reference)?;
        if file.is_directory {
            return Err(Error::Refused("this is a folder"));
        }
        if file.reparse_tag.is_some() {
            return Err(Error::Unsupported("writing to links and other special files"));
        }
        let information = file.attribute(STANDARD_INFORMATION, "").ok_or(Error::Corrupt("file has no dates"))?;
        if u32_at(&self.volume.read(information, 0, 36)?, 32)? & READ_ONLY_FILE != 0 {
            return Err(Error::Refused("the file is marked read-only"));
        }
        if file.attribute(DATA, "").ok_or(Error::Corrupt("file has no data"))?.flags != 0 {
            return Err(Error::Unsupported("writing to compressed, encrypted or sparse files"));
        }
        if let Some(Attribute { content: Content::Mapped { runs, size, initialized, .. }, .. }) = file.attribute(DATA, "") {
            let clusters = runs.iter().try_fold(0u64, |sum, r| sum.checked_add(r.clusters));
            let space = clusters.and_then(|c| c.checked_mul(self.volume.cluster));
            if initialized > size || space.map_or(true, |space| *size > space) {
                return Err(Error::Corrupt("the sizes of the file do not fit together"));
            }
            for run in runs {
                let Some(first) = run.lcn else { continue };
                let end = first.checked_add(run.clusters).ok_or(Error::Corrupt("run is too long"))?;
                let next = self.system.partition_point(|(_, stop)| *stop <= first);
                if self.system.get(next).map_or(false, |(start, _)| *start < end) {
                    return Err(Error::Corrupt("the file overlaps the file system's own data"));
                }
            }
        }
        // Files in this folder belong to the file system too, although their numbers are not low.
        let mut folder = self.volume.parent(&file)? & MFT_REF_MASK;
        for _ in 0..DEEPEST {
            match folder {
                ROOT => return Ok(file),
                EXTEND => return Err(Error::Refused("this file belongs to the file system")),
                _ => folder = self.volume.parent(&self.volume.file(folder)?)? & MFT_REF_MASK,
            }
        }
        Err(Error::Corrupt("folders are inside each other"))
    }

    /// Whether all of these clusters are marked as used.
    fn is_used(&self, first: u64, count: u64) -> Result<bool> {
        let file = self.volume.file(VOLUME_BITMAP)?;
        let map = file.attribute(DATA, "").ok_or(Error::Corrupt("the cluster bitmap has no data"))?;
        let end = first.checked_add(count).ok_or(Error::Corrupt("run is too long"))?;
        let mut at = first;
        while at < end {
            let from = at / 8;
            let stop = end.min((from + (1 << 20)) * 8);
            let part = self.volume.read(map, from, (stop.div_ceil(8) - from) as usize)?;
            let used = |n: u64| part.get((n / 8 - from) as usize).map_or(false, |b| b >> (n % 8) & 1 != 0);
            if !(at..stop).all(used) {
                return Ok(false);
            }
            at = stop;
        }
        Ok(true)
    }

    /// Makes a file larger. The new part reads as zeros.
    pub fn grow(&mut self, reference: u64, size: u64) -> Result<()> {
        let file = self.changeable(reference)?;
        if size <= file.size() {
            return Ok(());
        }
        if file.attribute(ATTRIBUTE_LIST, "").is_some() {
            return Err(Error::Unsupported("files that need more than one record"));
        }
        let number = reference & MFT_REF_MASK;
        let cluster = self.volume.cluster;
        let record = self.load(number)?;
        let place = locate(&record, DATA)?.ok_or(Error::Corrupt("file has no data"))?;
        let id = u16_at(&record, place.0 + 14)?;
        let content = file.attribute(DATA, "").ok_or(Error::Corrupt("file has no data"))?;
        let now = windows_time();
        let indexed = self.index_places(&file, number)?;

        if let Content::Resident(old) = &content.content {
            if size <= self.volume.record_size as u64 {
                let mut value = old.clone();
                value.resize(size as usize, 0);
                match edit(record.clone(), now, |raw| replace(raw, place, &resident(id, &value))) {
                    Ok(edited) => {
                        let allocated = size.div_ceil(8) * 8;
                        return self.change(|w| {
                            w.store(number, edited)?;
                            w.update_index(&indexed, now, allocated, size)
                        });
                    }
                    Err(Error::Unsupported(_)) => {} // no longer fits in the record
                    Err(e) => return Err(e),
                }
            }
        }
        let (mut runs, initialized, old) = match &content.content {
            Content::Resident(old) => (Vec::new(), old.len() as u64, old.as_slice()),
            Content::Mapped { runs, initialized, .. } => (runs.clone(), *initialized, &[][..]),
        };
        let have: u64 = runs.iter().map(|r| r.clusters).sum();
        let added = self.find_free(size.div_ceil(cluster).saturating_sub(have), runs.last())?;
        for run in &added {
            match runs.last_mut() {
                Some(last) if last.lcn.map(|lcn| lcn + last.clusters) == run.lcn => last.clusters += run.clusters,
                _ => runs.push(*run),
            }
        }
        let allocated = runs.iter().map(|r| r.clusters).sum::<u64>() * cluster;
        let edited =
            edit(record, now, |raw| replace(raw, place, &mapped(id, &runs, allocated, size, initialized)))?;
        self.change(|w| {
            w.claim(&added)?;
            if !old.is_empty() {
                // The rest of the cluster is cleared, so that it holds nothing from other files.
                let mut first = old.to_vec();
                first.resize(old.len().div_ceil(cluster as usize) * cluster as usize, 0);
                w.put_runs(&runs, 0, &first)?;
            }
            // The record may only point at space that is really its own.
            w.volume.device.sync()?;
            w.store(number, edited)?;
            w.update_index(&indexed, now, allocated, size)
        })
    }

    /// Replaces part of a file, and makes it larger if the data goes past its end.
    pub fn write(&mut self, reference: u64, at: u64, data: &[u8]) -> Result<()> {
        let mut file = self.changeable(reference)?;
        let end = at.checked_add(data.len() as u64).ok_or(Error::Refused("position is too large"))?;
        if data.is_empty() {
            return Ok(());
        }
        if end > file.size() {
            self.grow(reference, end)?;
            file = self.volume.file(reference)?;
        }
        let number = reference & MFT_REF_MASK;
        let content = file.attribute(DATA, "").ok_or(Error::Corrupt("file has no data"))?;
        let record = self.load(number)?;
        let now = windows_time();
        match &content.content {
            Content::Resident(_) => {
                let (start, _) = locate(&record, DATA)?.ok_or(Error::Unsupported("data outside the main record"))?;
                let edited = edit(record, now, |raw| {
                    let value = start + u16_at(raw, start + 20)? as usize + at as usize;
                    put(raw, value, data)
                })?;
                self.change(|w| w.store(number, edited))
            }
            Content::Mapped { runs, initialized, .. } => {
                // Space past the initialized size holds old disk contents, so it is cleared on the way.
                let from = at.min(*initialized);
                let edited = if end > *initialized {
                    let (start, _) =
                        locate(&record, DATA)?.ok_or(Error::Unsupported("data outside the main record"))?;
                    edit(record, now, |raw| put(raw, start + 56, &end.to_le_bytes()))?
                } else {
                    edit(record, now, |_| Ok(()))?
                };
                let zeros = Pieces { volume: &self.volume, runs }.find(from, at - from)?;
                let places = Pieces { volume: &self.volume, runs }.find(at, data.len() as u64)?;
                for (position, length) in zeros.iter().chain(&places) {
                    let first = position / self.volume.cluster;
                    if !self.is_used(first, (position + length).div_ceil(self.volume.cluster) - first)? {
                        return Err(Error::Corrupt("the file's space is marked as free"));
                    }
                }
                self.change(|w| {
                    for (position, length) in zeros {
                        let blank = vec![0; length.min(1 << 20) as usize];
                        let mut done = 0;
                        while done < length {
                            let step = (length - done).min(blank.len() as u64);
                            w.volume.device.write(position + done, &blank[..step as usize])?;
                            done += step;
                        }
                    }
                    let mut rest = data;
                    for (position, length) in places {
                        let (part, next) = rest.split_at(length as usize);
                        w.volume.device.write(position, part)?;
                        rest = next;
                    }
                    // The record may only point at contents that are really there.
                    w.volume.device.sync()?;
                    w.store(number, edited)
                })
            }
        }
    }

    /// Finds free clusters, right after `last` if possible, otherwise in as few pieces as is simple.
    fn find_free(&self, count: u64, last: Option<&Run>) -> Result<Vec<Run>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        let file = self.volume.file(VOLUME_BITMAP)?;
        let length = self.volume.clusters.div_ceil(8);
        if count > self.volume.clusters {
            return Err(Error::Refused("the volume is full"));
        }
        let map = self.volume.read_file(&file, 0, length as usize)?;
        if map.len() as u64 != length {
            return Err(Error::Corrupt("cluster bitmap is too short"));
        }
        let free = |n: u64| n < self.volume.clusters && map[(n / 8) as usize] >> (n % 8) & 1 == 0;
        if let Some((lcn, clusters)) = last.and_then(|r| r.lcn.map(|lcn| (lcn, r.clusters))) {
            let next = lcn + clusters;
            if (next..next.saturating_add(count)).all(free) {
                return Ok(vec![Run { lcn: Some(next), clusters: count }]);
            }
        }
        let mut pieces: Vec<Run> = Vec::new();
        let mut at = 1; // cluster 0 holds the boot sector
        while at < self.volume.clusters {
            if at % 8 == 0 && map[(at / 8) as usize] == 0xff {
                at += 8;
                continue;
            }
            let start = at;
            while at - start < count && free(at) {
                at += 1;
            }
            if at - start == count {
                return Ok(vec![Run { lcn: Some(start), clusters: count }]);
            }
            if at > start {
                pieces.push(Run { lcn: Some(start), clusters: at - start });
            }
            at += 1;
        }
        // No single gap is large enough, so use the largest ones.
        pieces.sort_by_key(|r| std::cmp::Reverse(r.clusters));
        let mut left = count;
        let mut chosen = Vec::new();
        for piece in pieces {
            let clusters = piece.clusters.min(left);
            chosen.push(Run { clusters, ..piece });
            left -= clusters;
            if left == 0 {
                return Ok(chosen);
            }
        }
        Err(Error::Refused("the volume is full"))
    }

    /// Marks clusters as used.
    fn claim(&self, runs: &[Run]) -> Result<()> {
        let file = self.volume.file(VOLUME_BITMAP)?;
        let map = file.attribute(DATA, "").ok_or(Error::Corrupt("the cluster bitmap has no data"))?;
        for run in runs {
            let first = run.lcn.ok_or(Error::Corrupt("free space without a place"))?;
            let from = first / 8;
            let mut part = self.volume.read(map, from, ((first + run.clusters).div_ceil(8) - from) as usize)?;
            for n in first..first + run.clusters {
                let byte = part.get_mut((n / 8 - from) as usize).ok_or(Error::Corrupt("cluster bitmap is too short"))?;
                if *byte >> (n % 8) & 1 != 0 {
                    return Err(Error::Corrupt("free space is in use"));
                }
                *byte |= 1 << (n % 8);
            }
            self.overwrite(map, from, &part)?;
        }
        Ok(())
    }

    /// Folders keep a copy of each file's dates and size. Finds all of them, one for each name.
    fn index_places(&self, file: &File, number: u64) -> Result<Vec<IndexPlace>> {
        let mut places = Vec::new();
        for name in file.attributes.iter().filter(|a| a.kind == FILE_NAME) {
            let Content::Resident(key) = &name.content else {
                return Err(Error::Corrupt("file name is outside its record"));
            };
            let parent = u64_at(key, 0)? & MFT_REF_MASK;
            let folder = self.volume.file(parent)?;
            let is_same = |entry: &[u8]| -> Result<bool> {
                Ok(u64_at(entry, 0)? & MFT_REF_MASK == number
                    && entry.get(16 + 64..16 + key.len()) == key.get(64..))
            };
            let raw = self.load(parent)?;
            let (start, _) = locate_named(&raw, INDEX_ROOT, "$I30")?
                .ok_or(Error::Unsupported("folders that need more than one record"))?;
            let value = start + u16_at(&raw, start + 20)? as usize;
            if let Some(at) = find_entry(&raw, value + 16, is_same)? {
                places.push(IndexPlace { folder: parent, block: None, at });
                continue;
            }
            let size = u32_at(&raw, value + 8)? as usize;
            let blocks = folder.attribute(INDEX_ALLOCATION, "$I30").ok_or(Error::Corrupt("file is not in its folder"))?;
            let bits = folder.attribute(BITMAP, "$I30").ok_or(Error::Corrupt("folder index has no bitmap"))?;
            let mut found = None;
            for block in 0..self.volume.attribute_size(blocks) / size.max(512) as u64 {
                if self.volume.read(bits, block / 8, 1)?.first().map_or(true, |b| b >> (block % 8) & 1 == 0) {
                    continue;
                }
                let mut raw = self.volume.read(blocks, block * size as u64, size)?;
                fix_up(&mut raw, b"INDX")?;
                if let Some(at) = find_entry(&raw, 24, is_same)? {
                    found = Some(IndexPlace { folder: parent, block: Some((block * size as u64, size)), at });
                    break;
                }
            }
            places.push(found.ok_or(Error::Corrupt("file is not in its folder"))?);
        }
        Ok(places)
    }

    fn update_index(&self, places: &[IndexPlace], now: u64, allocated: u64, size: u64) -> Result<()> {
        for place in places {
            let set = |raw: &mut [u8]| -> Result<()> {
                let key = place.at + 16;
                put(raw, key + 16, &now.to_le_bytes())?;
                put(raw, key + 24, &now.to_le_bytes())?;
                put(raw, key + 40, &allocated.to_le_bytes())?;
                put(raw, key + 48, &size.to_le_bytes())
            };
            match place.block {
                None => {
                    let mut raw = self.load(place.folder)?;
                    set(&mut raw)?;
                    self.store(place.folder, raw)?;
                }
                Some((at, length)) => {
                    let folder = self.volume.file(place.folder)?;
                    let blocks =
                        folder.attribute(INDEX_ALLOCATION, "$I30").ok_or(Error::Corrupt("folder has no index"))?;
                    let mut raw = self.volume.read(blocks, at, length)?;
                    fix_up(&mut raw, b"INDX")?;
                    set(&mut raw)?;
                    protect(&mut raw)?;
                    self.overwrite(blocks, at, &raw)?;
                }
            }
        }
        Ok(())
    }

    /// Removes the mark. Without this call Windows checks the volume.
    pub fn finish(self) -> Result<()> {
        if self.broken {
            return Err(Error::Refused("an earlier change failed"));
        }
        self.volume.device.sync()?;
        if self.marked {
            self.mark(false)?;
            self.volume.device.sync()?;
        }
        Ok(())
    }

    fn change(&mut self, work: impl FnOnce(&Writer) -> Result<()>) -> Result<()> {
        // Stays set if anything below fails.
        self.broken = true;
        if !self.marked {
            self.mark(true)?;
            self.volume.device.sync()?;
            self.marked = true;
        }
        work(self)?;
        self.broken = false;
        Ok(())
    }

    fn mark(&self, dirty: bool) -> Result<()> {
        let mut raw = self.load(VOLUME)?;
        let (start, _) = locate(&raw, VOLUME_INFORMATION)?.ok_or(Error::Corrupt("volume information is missing"))?;
        let flags = start + u16_at(&raw, start + 20)? as usize + 10;
        let old = u16_at(&raw, flags)?;
        put(&mut raw, flags, &(if dirty { old | DIRTY } else { old & !DIRTY }).to_le_bytes())?;
        self.store(VOLUME, raw)
    }

    /// A record with its sector markers undone.
    fn load(&self, number: u64) -> Result<Vec<u8>> {
        let size = self.volume.record_size;
        let mut raw = self.volume.read(&self.volume.mft, number * size as u64, size)?;
        if raw.len() != size {
            return Err(Error::Corrupt("record is outside the MFT"));
        }
        fix_up(&mut raw, b"FILE")?;
        Ok(raw)
    }

    fn store(&self, number: u64, mut raw: Vec<u8>) -> Result<()> {
        protect(&mut raw)?;
        Record::parse(raw.clone())?;
        let at = number * self.volume.record_size as u64;
        self.overwrite(&self.volume.mft, at, &raw)?;
        if number < self.mirrored {
            let mirror = self.volume.file(MFT_MIRROR)?;
            let data = mirror.attribute(DATA, "").ok_or(Error::Corrupt("the MFT copy has no data"))?;
            self.overwrite(data, at, &raw)?;
        }
        Ok(())
    }

    fn overwrite(&self, attribute: &Attribute, at: u64, data: &[u8]) -> Result<()> {
        match &attribute.content {
            Content::Mapped { runs, .. } if attribute.flags == 0 => self.put_runs(runs, at, data),
            _ => Err(Error::Corrupt("file system data is stored in an unexpected way")),
        }
    }

    fn put_runs(&self, runs: &[Run], at: u64, mut data: &[u8]) -> Result<()> {
        for (position, length) in (Pieces { volume: &self.volume, runs }).find(at, data.len() as u64)? {
            let (part, next) = data.split_at(length as usize);
            self.volume.device.write(position, part)?;
            data = next;
        }
        Ok(())
    }
}

/// Where a folder keeps its copy of a file's details: in its record, or in a block (position, length).
struct IndexPlace {
    folder: u64,
    block: Option<(u64, usize)>,
    at: usize,
}

struct Pieces<'a> {
    volume: &'a Volume,
    runs: &'a [Run],
}

impl Pieces<'_> {
    /// The places on the volume that hold a range, as (position, length). Fails if any part has no place.
    fn find(&self, at: u64, length: u64) -> Result<Vec<(u64, u64)>> {
        let mut places = Vec::new();
        let end = at.checked_add(length).ok_or(Error::Corrupt("run is too long"))?;
        let (mut at, mut start) = (at, 0u64);
        for run in self.runs {
            if at == end {
                break;
            }
            let size = run.clusters.checked_mul(self.volume.cluster).ok_or(Error::Corrupt("run is too long"))?;
            let stop = start.checked_add(size).ok_or(Error::Corrupt("run is too long"))?;
            if at < stop {
                let lcn = run.lcn.ok_or(Error::Unsupported("writing to holes in files"))?;
                if lcn == 0 || lcn.checked_add(run.clusters).map_or(true, |last| last > self.volume.clusters) {
                    return Err(Error::Corrupt("data is outside the volume"));
                }
                let take = (stop - at).min(end - at);
                places.push((lcn * self.volume.cluster + (at - start), take));
                at += take;
            }
            start = stop;
        }
        if at == end { Ok(places) } else { Err(Error::Corrupt("data is missing")) }
    }
}

/// Looks through the index entries after the header at `header`.
fn find_entry(raw: &[u8], header: usize, matches: impl Fn(&[u8]) -> Result<bool>) -> Result<Option<usize>> {
    let end = header + u32_at(raw, header + 4)? as usize;
    let mut at = header + u32_at(raw, header)? as usize;
    loop {
        let length = u16_at(raw, at + 8)? as usize;
        if u16_at(raw, at + 12)? & 2 != 0 {
            return Ok(None);
        }
        if length < 16 + 66 || at + length > end {
            return Err(Error::Corrupt("bad index entry"));
        }
        let key = u16_at(raw, at + 10)? as usize;
        if matches(bytes(raw, at, 16 + key)?)? {
            return Ok(Some(at));
        }
        at += length;
    }
}

fn resident(id: u16, value: &[u8]) -> Vec<u8> {
    let mut out = vec![0; (24 + value.len()).div_ceil(8) * 8];
    let length = out.len() as u32;
    out[..4].copy_from_slice(&DATA.to_le_bytes());
    out[4..8].copy_from_slice(&length.to_le_bytes());
    out[10] = 24;
    out[14..16].copy_from_slice(&id.to_le_bytes());
    out[16..20].copy_from_slice(&(value.len() as u32).to_le_bytes());
    out[20] = 24;
    out[24..24 + value.len()].copy_from_slice(value);
    out
}

fn mapped(id: u16, runs: &[Run], allocated: u64, size: u64, initialized: u64) -> Vec<u8> {
    let coded = encode_runs(runs);
    let clusters: u64 = runs.iter().map(|r| r.clusters).sum();
    let mut out = vec![0; (64 + coded.len()).div_ceil(8) * 8];
    let length = out.len() as u32;
    out[..4].copy_from_slice(&DATA.to_le_bytes());
    out[4..8].copy_from_slice(&length.to_le_bytes());
    out[8] = 1;
    out[10] = 64;
    out[14..16].copy_from_slice(&id.to_le_bytes());
    out[24..32].copy_from_slice(&clusters.wrapping_sub(1).to_le_bytes());
    out[32] = 64;
    out[40..48].copy_from_slice(&allocated.to_le_bytes());
    out[48..56].copy_from_slice(&size.to_le_bytes());
    out[56..64].copy_from_slice(&initialized.to_le_bytes());
    out[64..64 + coded.len()].copy_from_slice(&coded);
    out
}

/// Makes a change to a record and updates its dates.
fn edit(mut raw: Vec<u8>, now: u64, change: impl FnOnce(&mut [u8]) -> Result<()>) -> Result<Vec<u8>> {
    let (start, _) = locate(&raw, STANDARD_INFORMATION)?.ok_or(Error::Corrupt("file has no dates"))?;
    let times = start + u16_at(&raw, start + 20)? as usize;
    put(&mut raw, times + 8, &now.to_le_bytes())?;
    put(&mut raw, times + 16, &now.to_le_bytes())?;
    change(&mut raw)?;
    Ok(raw)
}

fn put(raw: &mut [u8], at: usize, data: &[u8]) -> Result<()> {
    bytes(raw, at, data.len())?;
    raw[at..at + data.len()].copy_from_slice(data);
    Ok(())
}

fn windows_time() -> u64 {
    let since_1970 = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    116_444_736_000_000_000 + (since_1970.as_nanos() / 100) as u64
}

/// Whether the journal has nothing left to replay.
/// Everything that the file system's own files use, sorted.
fn system_clusters(volume: &Volume) -> Result<Vec<(u64, u64)>> {
    let mut all = vec![(0, 1)]; // the boot sector
    for number in 0..FIRST_FILE {
        let size = volume.record_size;
        let raw = volume.read(&volume.mft, number * size as u64, size)?;
        let blank = raw.iter().all(|b| *b == 0);
        // Some of these numbers are not used, but the first ones always are.
        if number > VOLUME_BITMAP && (blank || !Record::parse(raw)?.in_use()) || number == 4 && blank {
            continue;
        }
        for attribute in volume.file(number)?.attributes {
            if let Content::Mapped { runs, .. } = attribute.content {
                for run in runs {
                    let Some(first) = run.lcn else { continue };
                    let end = first.checked_add(run.clusters).filter(|end| *end <= volume.clusters);
                    all.push((first, end.ok_or(Error::Corrupt("data is outside the volume"))?));
                }
            }
        }
    }
    all.sort_unstable();
    Ok(all)
}

fn log_is_clean(volume: &Volume) -> Result<bool> {
    let log = volume.file(LOG_FILE)?;
    let first = volume.read_file(&log, 0, 4096)?;
    if first.len() < 4096 {
        return Err(Error::Corrupt("the journal is too short"));
    }
    if first.iter().all(|b| *b == 0xff) {
        // Empty, but only if there is nothing further on either.
        let mut at = first.len() as u64;
        while at < log.size() {
            let part = volume.read_file(&log, at, 1 << 20)?;
            if part.iter().any(|b| *b != 0xff) {
                return Ok(false);
            }
            at += part.len() as u64;
        }
        return Ok(true);
    }
    // There are two copies of the journal's state. The newer one counts.
    let page = u32_at(&first, 16)? as usize;
    if !(4096..=65536).contains(&page) || !page.is_power_of_two() {
        return Ok(false);
    }
    let mut newest: Option<(u64, bool)> = None;
    for copy in 0..2 {
        let mut raw = volume.read_file(&log, copy * page as u64, page)?;
        if fix_up(&mut raw, b"RSTR").is_err() {
            return Ok(false);
        }
        let area = u16_at(&raw, 24)? as usize;
        let sequence = u64_at(&raw, area)?;
        // Windows uses version 2 while it still keeps changes in memory, such as during Fast Startup.
        let clean = u16_at(&raw, 28)? == 1
            && (u16_at(&raw, area + 12)? == u16::MAX || u16_at(&raw, area + 14)? & 2 != 0);
        if newest.map_or(true, |(last, _)| sequence > last) {
            newest = Some((sequence, clean));
        }
    }
    Ok(newest.map_or(false, |(_, clean)| clean))
}

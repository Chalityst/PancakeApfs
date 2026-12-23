//! Changes files on a volume. For now only the contents of existing files, without changing their size.
//!
//! The volume is marked as in need of a check before the first change, and the mark is removed only when
//! everything has reached the disk. If anything goes wrong in between, the mark stays and Windows checks
//! the volume. Nothing is written to a volume that was not closed cleanly.

use crate::device::Device;
use crate::record::*;
use crate::volume::{Info, Volume, MFT_REF_MASK};
use crate::{bytes, u16_at, u32_at, u64_at, Error, Result};

const MFT_MIRROR: u64 = 1;
const LOG_FILE: u64 = 2;
const VOLUME: u64 = 3;
const MIRRORED: u64 = 4;
/// Lower records belong to the file system itself.
const FIRST_FILE: u64 = 24;
const DIRTY: u16 = 1;
const READ_ONLY_FILE: u32 = 1;

pub struct Writer {
    volume: Volume,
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
        let writer = Writer { volume, marked: false, broken: false };
        let size = MIRRORED as usize * writer.volume.record_size;
        let mirror = writer.volume.file(MFT_MIRROR)?;
        if writer.volume.read(&writer.volume.mft, 0, size)? != writer.volume.read_file(&mirror, 0, size)? {
            return Err(Error::Refused("the two copies of the file table's start differ"));
        }
        Ok(writer)
    }

    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// Replaces part of a file. The file must already reach the end of the new data.
    pub fn write(&mut self, reference: u64, at: u64, data: &[u8]) -> Result<()> {
        if self.broken {
            return Err(Error::Refused("an earlier change failed"));
        }
        let number = reference & MFT_REF_MASK;
        if number < FIRST_FILE {
            return Err(Error::Refused("this file belongs to the file system"));
        }
        // Everything is checked before anything is changed.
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
        let end = at.checked_add(data.len() as u64).ok_or(Error::Refused("position is too large"))?;
        if end > file.size() {
            return Err(Error::Unsupported("making files larger"));
        }
        if data.is_empty() {
            return Ok(());
        }
        let content = file.attribute(DATA, "").ok_or(Error::Corrupt("file has no data"))?;
        if content.flags != 0 {
            return Err(Error::Unsupported("writing to compressed, encrypted or sparse files"));
        }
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
        if number < MIRRORED {
            let mirror = self.volume.file(MFT_MIRROR)?;
            let data = mirror.attribute(DATA, "").ok_or(Error::Corrupt("the MFT copy has no data"))?;
            self.overwrite(data, at, &raw)?;
        }
        Ok(())
    }

    fn overwrite(&self, attribute: &Attribute, at: u64, mut data: &[u8]) -> Result<()> {
        let Content::Mapped { runs, .. } = &attribute.content else {
            return Err(Error::Corrupt("the MFT is stored inside itself"));
        };
        for (position, length) in (Pieces { volume: &self.volume, runs }).find(at, data.len() as u64)? {
            let (part, next) = data.split_at(length as usize);
            self.volume.device.write(position, part)?;
            data = next;
        }
        Ok(())
    }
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
fn log_is_clean(volume: &Volume) -> Result<bool> {
    let log = volume.file(LOG_FILE)?;
    let first = volume.read_file(&log, 0, 4096)?;
    if first.len() < 4096 {
        return Err(Error::Corrupt("the journal is too short"));
    }
    if first.iter().all(|b| *b == 0xff) {
        return Ok(true); // empty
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
        let clean = u16_at(&raw, area + 12)? == u16::MAX || u16_at(&raw, area + 14)? & 2 != 0;
        if newest.map_or(true, |(last, _)| sequence > last) {
            newest = Some((sequence, clean));
        }
    }
    Ok(newest.map_or(false, |(_, clean)| clean))
}

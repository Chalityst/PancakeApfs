//! Creates, deletes and shortens files.

use crate::index::{capacity, split, Item, Node};
use crate::record::*;
use crate::volume::{File, MFT_REF_MASK, ROOT};
use crate::write::{DEEPEST, edit, put, system_clusters, windows_time, Writer, FIRST_FILE, READ_ONLY_FILE};
use crate::{bytes, u16_at, u32_at, u64_at, Error, Result};
use std::cmp::Ordering;
use std::collections::HashSet;

const INDEX: &str = "$I30";
const MFT: u64 = 0;
const FOLDER: u32 = 0x1000_0000;
const ARCHIVE: u32 = 0x20;
/// A folder goes back to being stored in its record only when it is well below the limit.
const SMALL_FOLDER: usize = 400;
/// How many records are added when all are in use.
const MORE_RECORDS: u64 = 64;

struct Folder {
    number: u64,
    raw: Vec<u8>,
    /// The first 16 bytes of the index: what it is sorted by, and the size of blocks.
    top: Vec<u8>,
    root: Node,
    block: usize,
    /// What block numbers count, in bytes.
    unit: u64,
    blocks: Option<Attribute>,
    bits: Option<Attribute>,
}

/// Where a name is, or belongs: a node, its block number (None in the record), and the position in it.
struct Place {
    block: Option<u64>,
    node: Node,
    at: usize,
}

/// Everything that has to be written to change a folder.
struct IndexChange {
    claims: Vec<Run>,
    runs: Vec<Run>,
    blocks: Vec<(u64, Vec<u8>)>,
    bits: Option<(Attribute, Vec<u8>)>,
    record: Vec<u8>,
    frees: Vec<Run>,
}

impl Writer {
    /// Creates an empty file or folder and returns its reference.
    pub fn create(&mut self, folder: u64, name: &str, is_folder: bool) -> Result<u64> {
        let units: Vec<u16> = name.encode_utf16().collect();
        check_name(name, units.len())?;
        let folder = self.folder(folder)?;
        let place = match self.search(&folder, &units, false)? {
            Ok(_) => return Err(Error::Refused("there is already something with this name")),
            Err(place) => place,
        };
        let (number, old) = self.free_record()?;
        let now = windows_time();
        let parent = folder.number | (u16_at(&folder.raw, 16)? as u64) << 48;
        let mut raw = blank(self.volume.record_size, number, u16_at(&old, 16)?.max(1), u16_at(&old, 48)?);
        let kind = if is_folder { FOLDER } else { ARCHIVE };

        // Files get the permissions of their folder.
        let (at, _) = locate(&folder.raw, STANDARD_INFORMATION)?.ok_or(Error::Corrupt("folder has no dates"))?;
        let length = u32_at(&folder.raw, at + 16)? as usize;
        let inherited = bytes(&folder.raw, at + u16_at(&folder.raw, at + 20)? as usize, length)?;
        let security = if length >= 72 { u32_at(inherited, 52)? } else { 0 };
        let mut information = vec![0; if security != 0 { 72 } else { 48 }];
        (0..4).for_each(|i| information[i * 8..i * 8 + 8].copy_from_slice(&now.to_le_bytes()));
        information[32..36].copy_from_slice(&(kind & ARCHIVE).to_le_bytes());
        if security != 0 {
            information[52..56].copy_from_slice(&security.to_le_bytes());
        }

        let mut key = parent.to_le_bytes().to_vec();
        (0..4).for_each(|_| key.extend(now.to_le_bytes()));
        key.extend([0; 16]);
        key.extend(kind.to_le_bytes());
        key.extend([0, 0, 0, 0, units.len() as u8, 0]); // 0: a name without a short copy
        key.extend(units.iter().flat_map(|u| u.to_le_bytes()));

        set_attribute(&mut raw, STANDARD_INFORMATION, "", |id| resident(STANDARD_INFORMATION, "", id, &information))?;
        set_attribute(&mut raw, FILE_NAME, "", |id| resident(FILE_NAME, "", id, &key))?;
        if security == 0 {
            set_attribute(&mut raw, SECURITY_DESCRIPTOR, "", |id| resident(SECURITY_DESCRIPTOR, "", id, &everyone()))?;
        }
        if is_folder {
            let value = Node { items: Vec::new(), end: None }.root(&folder.top);
            set_attribute(&mut raw, INDEX_ROOT, INDEX, |id| resident(INDEX_ROOT, INDEX, id, &value))?;
        } else {
            set_attribute(&mut raw, DATA, "", |id| resident(DATA, "", id, &[]))?;
        }
        raw[18] = 1; // one name
        raw[22] = if is_folder { 3 } else { 1 };

        let reference = number | (u16_at(&raw, 16)? as u64) << 48;
        let index = self.insert(&folder, place, Item::new(reference, &key))?;
        self.change_folder(folder.number, index, |w| {
            w.mark_record(number, true)?;
            w.store(number, raw)?;
            // The folder may only point at a record that is really there.
            w.volume.device.order()
        })?;
        Ok(reference)
    }

    /// Deletes a file or an empty folder. If the file has other names, only this one is removed.
    pub fn delete(&mut self, folder: u64, name: &str) -> Result<()> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let folder = self.folder(folder)?;
        let place = match self.search(&folder, &units, true)? {
            Ok(place) => place,
            Err(_) => self.search(&folder, &units, false)?.map_err(|_| Error::NotFound)?,
        };
        let item = &place.node.items[place.at];
        let (reference, units) = (item.reference(), item.name());
        let number = reference & MFT_REF_MASK;
        if number < FIRST_FILE {
            return Err(Error::Refused("this belongs to the file system"));
        }
        let file = self.volume.file(reference)?;
        if file.attribute(ATTRIBUTE_LIST, "").is_some() {
            return Err(Error::Unsupported("files that need more than one record"));
        }
        if file.reparse_tag.is_some() || file.attribute(OBJECT_ID, "").is_some() {
            // These are also listed in other places.
            return Err(Error::Unsupported("deleting links and other special files"));
        }
        if self.is_read_only(&file)? {
            return Err(Error::Refused("the file is marked read-only"));
        }
        if file.is_directory {
            let inside = self.folder(number)?;
            if !self.all_items(&inside)?.is_empty() {
                return Err(Error::Refused("the folder is not empty"));
            }
        }

        let raw = self.load(number)?;
        let names = names(&raw, reference)?;
        let gone = self.with_short(&folder, &names, &units, reference)?;
        let last = gone.len() == names.len();
        let mut space = Vec::new();
        if last {
            for attribute in &file.attributes {
                if let Content::Mapped { runs, .. } = &attribute.content {
                    space.extend(runs.iter().filter(|r| r.lcn.is_some()).copied());
                }
            }
            self.check_owned(&space)?;
        }
        let edited = if last {
            let mut raw = raw.clone();
            raw[22] &= !1;
            let sequence = u16_at(&raw, 16)?.wrapping_add(1).max(1);
            put(&mut raw, 16, &sequence.to_le_bytes())?;
            put(&mut raw, 18, &[0, 0])?;
            raw
        } else {
            edit(raw.clone(), windows_time(), |raw| {
                for name in gone.iter().rev() {
                    let length = u32_at(raw, name.at + 4)? as usize;
                    replace(raw, (name.at, length), &[])?;
                }
                put(raw, 18, &((names.len() - gone.len()) as u16).to_le_bytes())
            })?
        };

        for (i, name) in gone.iter().enumerate() {
            let result = self.remove_name(folder.number, &name.units);
            if result.is_err() && i > 0 {
                self.broken = true; // only half done
            }
            result?;
        }
        self.change(|w| {
            // Nothing points at the record any more, so it can go.
            w.volume.device.order()?;
            w.store(number, edited)?;
            if last {
                w.volume.device.order()?;
                w.mark_record(number, false)?;
                w.release(&space)?;
            }
            Ok(())
        })
        .map_err(|e| {
            self.broken = true;
            e
        })
    }

    /// Renames or moves a file or folder. Replaces a file or empty folder that already has the new name.
    pub fn rename(&mut self, from: u64, name: &str, to: u64, new: &str) -> Result<()> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let new_units: Vec<u16> = new.encode_utf16().collect();
        check_name(new, new_units.len())?;
        let source = self.folder(from)?;
        let target = self.folder(to)?;
        let place = match self.search(&source, &units, true)? {
            Ok(place) => place,
            Err(_) => self.search(&source, &units, false)?.map_err(|_| Error::NotFound)?,
        };
        let item = &place.node.items[place.at];
        let (reference, units) = (item.reference(), item.name());
        let number = reference & MFT_REF_MASK;
        if number < FIRST_FILE {
            return Err(Error::Refused("this belongs to the file system"));
        }
        let file = self.volume.file(reference)?;
        if file.attribute(ATTRIBUTE_LIST, "").is_some() {
            return Err(Error::Unsupported("files that need more than one record"));
        }
        if file.is_directory {
            let mut above = target.number;
            for _ in 0..DEEPEST {
                if above == number {
                    return Err(Error::Refused("a folder cannot be moved into itself"));
                }
                if above == ROOT {
                    break;
                }
                above = self.volume.parent(&self.volume.file(above)?)? & MFT_REF_MASK;
            }
        }
        let raw = self.load(number)?;
        let names = names(&raw, reference)?;
        let gone = self.with_short(&source, &names, &units, reference)?;

        let mut own = false; // only upper and lower case change
        let mut replaced = None;
        if let Ok(place) = self.search(&target, &new_units, false)? {
            let other = &place.node.items[place.at];
            own = source.number == target.number && gone.iter().any(|n| n.units == other.name());
            if other.reference() == reference && !own || own && gone.len() == 1 && units == new_units {
                return Ok(()); // it already has this name
            }
            if !own {
                if self.volume.file(other.reference())?.is_directory != file.is_directory {
                    return Err(Error::Refused("a file and a folder cannot replace each other"));
                }
                replaced = Some(String::from_utf16(&other.name()).map_err(|_| Error::Unsupported("this name"))?);
            }
        }

        let now = windows_time();
        let mut key = item.key()[..64].to_vec();
        key[..8].copy_from_slice(&(target.number | (u16_at(&target.raw, 16)? as u64) << 48).to_le_bytes());
        key[24..32].copy_from_slice(&now.to_le_bytes());
        key.extend([new_units.len() as u8, 0]);
        key.extend(new_units.iter().flat_map(|u| u.to_le_bytes()));
        let mut edited = raw;
        let (at, _) = locate(&edited, STANDARD_INFORMATION)?.ok_or(Error::Corrupt("file has no dates"))?;
        let times = at + u16_at(&edited, at + 20)? as usize;
        put(&mut edited, times + 16, &now.to_le_bytes())?;
        for (i, name) in gone.iter().enumerate().rev() {
            let place = (name.at, u32_at(&edited, name.at + 4)? as usize);
            let id = u16_at(&edited, name.at + 14)?;
            let attribute = if i == 0 { resident(FILE_NAME, "", id, &key) } else { Vec::new() };
            replace(&mut edited, place, &attribute)?;
        }
        put(&mut edited, 18, &((names.len() - gone.len() + 1) as u16).to_le_bytes())?;

        if let Some(name) = replaced {
            self.delete(to, &name)?;
        }
        let gone: Vec<_> = gone.iter().map(|n| n.units.clone()).collect();
        let mut started = false;
        let steps = |w: &mut Writer| -> Result<()> {
            if own {
                for name in &gone {
                    w.remove_name(from, name)?;
                    started = true;
                }
            }
            let folder = w.folder(to)?;
            let place = match w.search(&folder, &new_units, false)? {
                Err(place) => place,
                Ok(_) => return Err(Error::Corrupt("the name is still in use")),
            };
            let index = w.insert(&folder, place, Item::new(reference, &key))?;
            w.change_folder(folder.number, index, |_| Ok(()))?;
            started = true;
            w.change(|w| w.store(number, edited))?;
            if !own {
                for name in &gone {
                    w.remove_name(from, name)?;
                }
            }
            Ok(())
        };
        let result = steps(self);
        if result.is_err() && started {
            self.broken = true; // only half done
        }
        result
    }

    /// Changes when a file or folder was changed and opened, in Windows time.
    pub fn set_times(&mut self, reference: u64, modified: Option<u64>, accessed: Option<u64>) -> Result<()> {
        if self.broken {
            return Err(Error::Refused("an earlier change failed"));
        }
        let number = reference & MFT_REF_MASK;
        if number < FIRST_FILE {
            return Err(Error::Refused("this belongs to the file system"));
        }
        let file = self.volume.file(reference)?;
        self.check_folder(self.volume.parent(&file)? & MFT_REF_MASK)?;
        let mut raw = self.load(number)?;
        let (at, _) = locate(&raw, STANDARD_INFORMATION)?.ok_or(Error::Corrupt("file has no dates"))?;
        let times = at + u16_at(&raw, at + 20)? as usize;
        let mut index = Vec::new();
        // The copy in the folder has the same order, after the folder's number.
        for (place, value) in [(8, modified), (16, Some(windows_time())), (24, accessed)] {
            if let Some(value) = value {
                put(&mut raw, times + place, &value.to_le_bytes())?;
                index.push((place + 8, value));
            }
        }
        let places = self.index_places(&file, number)?;
        self.change(|w| {
            w.store(number, raw)?;
            w.set_index(&places, &index)
        })
    }

    fn remove_name(&mut self, folder: u64, name: &[u16]) -> Result<()> {
        let folder = self.folder(folder)?;
        let place = self.search(&folder, name, true)?.map_err(|_| Error::Corrupt("file is not in its folder"))?;
        let index = self.remove(&folder, place)?;
        self.change_folder(folder.number, index, |_| Ok(()))
    }

    /// The name and its short copy, if there is one, in the order of the record.
    fn with_short<'a>(&self, folder: &Folder, names: &'a [Name], units: &[u16], reference: u64) -> Result<Vec<&'a Name>> {
        let here: Vec<&Name> = names.iter().filter(|n| n.folder == folder.number).collect();
        let chosen = here.iter().find(|n| n.units == units).ok_or(Error::Corrupt("the file has a different name"))?;
        let paired = |n: &Name| matches!(chosen.space, 1 | 2) && n.space == 3 - chosen.space;
        let gone: Vec<&Name> = here.iter().filter(|n| n.units == units || paired(n)).copied().collect();
        if gone.len() > 2 {
            return Err(Error::Unsupported("several names in one folder"));
        }
        for name in &gone {
            match self.search(folder, &name.units, true)? {
                Ok(place) if place.node.items[place.at].reference() == reference => {}
                _ => return Err(Error::Corrupt("file is not in its folder")),
            }
        }
        Ok(gone)
    }

    /// Changes the size of a file. A new part at the end reads as zeros.
    pub fn resize(&mut self, reference: u64, size: u64) -> Result<()> {
        let file = self.changeable(reference)?;
        if size >= file.size() {
            return self.grow(reference, size);
        }
        if file.attribute(ATTRIBUTE_LIST, "").is_some() {
            return Err(Error::Unsupported("files that need more than one record"));
        }
        let number = reference & MFT_REF_MASK;
        let content = &file.attribute(DATA, "").ok_or(Error::Corrupt("file has no data"))?.content;
        let mut frees = Vec::new();
        let (build, allocated): (Box<dyn Fn(u16) -> Vec<u8>>, u64) = match content {
            Content::Resident(old) => {
                let value = old[..size as usize].to_vec();
                (Box::new(move |id| resident(DATA, "", id, &value)), size.div_ceil(8) * 8)
            }
            Content::Mapped { runs, .. } if size == 0 => {
                frees = runs.clone();
                (Box::new(|id| resident(DATA, "", id, &[])), 0)
            }
            Content::Mapped { runs, initialized, .. } => {
                let mut left = size.div_ceil(self.volume.cluster);
                let allocated = left * self.volume.cluster;
                let mut kept = Vec::new();
                for run in runs {
                    let keep = run.clusters.min(left);
                    left -= keep;
                    if keep > 0 {
                        kept.push(Run { clusters: keep, ..*run });
                    }
                    if keep < run.clusters {
                        frees.push(Run { lcn: run.lcn.map(|lcn| lcn + keep), clusters: run.clusters - keep });
                    }
                }
                let sizes = [allocated, size, size.min(*initialized)];
                (Box::new(move |id| mapped(DATA, "", id, &kept, sizes)), allocated)
            }
        };
        self.check_owned(&frees)?;
        let now = windows_time();
        let edited = edit(self.load(number)?, now, |raw| set_attribute(raw, DATA, "", build))?;
        let indexed = self.index_places(&file, number)?;
        self.change(|w| {
            w.store(number, edited)?;
            w.update_index(&indexed, now, allocated, size)?;
            // Only now does nothing use the space.
            w.volume.device.order()?;
            w.release(&frees)
        })
    }

    pub(crate) fn is_read_only(&self, file: &File) -> Result<bool> {
        let information = file.attribute(STANDARD_INFORMATION, "").ok_or(Error::Corrupt("file has no dates"))?;
        Ok(u32_at(&self.volume.read(information, 0, 36)?, 32)? & READ_ONLY_FILE != 0)
    }

    /// Fails unless this space can belong to a file.
    fn check_owned(&self, runs: &[Run]) -> Result<()> {
        self.check_runs(runs)?;
        self.check_used(runs)
    }

    fn check_used(&self, runs: &[Run]) -> Result<()> {
        for run in runs {
            if let Some(first) = run.lcn {
                if !self.is_used(first, run.clusters)? {
                    return Err(Error::Corrupt("the file's space is marked as free"));
                }
            }
        }
        Ok(())
    }

    // Records

    fn record_map(&self) -> Result<Attribute> {
        let file = self.volume.file(MFT)?;
        let map = file.attribute(BITMAP, "").ok_or(Error::Corrupt("the file table has no bitmap"))?;
        match map.content {
            Content::Mapped { size, initialized, .. } if size == initialized && map.flags == 0 => Ok(map.clone()),
            _ => Err(Error::Unsupported("this kind of file table bitmap")),
        }
    }

    fn mark_record(&self, number: u64, used: bool) -> Result<()> {
        self.set_bits(&self.record_map()?, number, 1, used)
    }

    /// Finds an unused record, and makes the table larger if there is none. Returns what is in it now.
    fn free_record(&mut self) -> Result<(u64, Vec<u8>)> {
        for _ in 0..2 {
            let map = self.record_map()?;
            let bits = self.volume.read(&map, 0, self.volume.attribute_size(&map) as usize)?;
            let count = self.table()?.1 / self.volume.record_size as u64;
            let free = |n: &u64| bits.get((n / 8) as usize).map_or(false, |b| b >> (n % 8) & 1 == 0);
            if let Some(number) = (FIRST_FILE..count).find(free) {
                let size = self.volume.record_size;
                let mut raw = self.volume.read(&self.volume.mft, number * size as u64, size)?;
                if raw.iter().all(|b| *b == 0) {
                    return Ok((number, blank(size, number, 1, 0)));
                }
                fix_up(&mut raw, b"FILE")?;
                if u16_at(&raw, 22)? & 1 != 0 {
                    return Err(Error::Corrupt("a file's record is marked as free"));
                }
                // The place of the marks can differ in records made by old versions.
                let mark = u16_at(&raw, u16_at(&raw, 4)? as usize)?;
                return Ok((number, blank(size, number, u16_at(&raw, 16)?, mark)));
            }
            self.grow_table()?;
        }
        Err(Error::Corrupt("the file table did not grow"))
    }

    /// Where the file table is, and its size.
    fn table(&self) -> Result<(Vec<Run>, u64)> {
        match &self.volume.mft.content {
            Content::Mapped { runs, size, initialized, .. } if size == initialized => Ok((runs.clone(), *size)),
            _ => Err(Error::Unsupported("a file table that is not filled")),
        }
    }

    fn grow_table(&mut self) -> Result<()> {
        if self.volume.file(MFT)?.attribute(ATTRIBUTE_LIST, "").is_some() {
            return Err(Error::Unsupported("a file table in many pieces"));
        }
        let (cluster, record) = (self.volume.cluster, self.volume.record_size as u64);
        let (runs, size) = self.table()?;
        let end = size + (MORE_RECORDS * record).div_ceil(cluster) * cluster;

        // First the bitmap, so that it always covers the table.
        let map = self.record_map()?;
        let Content::Mapped { runs: map_runs, size: map_size, .. } = &map.content else { unreachable!() };
        let bits = (end / record).div_ceil(64) * 8;
        if bits > *map_size {
            self.extend(BITMAP, map_runs, *map_size, bits, vec![0; (bits - map_size) as usize])?;
        }
        let mut more = Vec::new();
        for number in size / record..end / record {
            let mut raw = blank(record as usize, number, 1, 0);
            protect(&mut raw)?;
            more.extend(raw);
        }
        self.extend(DATA, &runs, size, end, more)?;
        self.volume.mft = self.volume.file(MFT)?.attribute(DATA, "").ok_or(Error::Corrupt("the MFT has no data"))?.clone();
        self.system = system_clusters(&self.volume)?;
        Ok(())
    }

    /// Adds data to the end of a part of the file table's own record.
    fn extend(&mut self, kind: u32, runs: &[Run], size: u64, end: u64, data: Vec<u8>) -> Result<()> {
        let (runs, claims) = self.more_space(runs, end)?;
        let allocated = runs.iter().map(|r| r.clusters).sum::<u64>() * self.volume.cluster;
        let mut raw = self.load(MFT)?;
        set_attribute(&mut raw, kind, "", |id| mapped(kind, "", id, &runs, [allocated, end, end]))?;
        self.change(|w| {
            w.claim(&claims)?;
            w.put_runs(&runs, size, &data)?;
            w.volume.device.order()?;
            w.store(MFT, raw)?;
            w.volume.device.order()
        })
    }

    /// Finds space so that `runs` can hold `size` bytes. Returns all runs, and the ones to claim.
    fn more_space(&self, runs: &[Run], size: u64) -> Result<(Vec<Run>, Vec<Run>)> {
        let have: u64 = runs.iter().map(|r| r.clusters).sum();
        let added = self.find_free(size.div_ceil(self.volume.cluster).saturating_sub(have), runs.last())?;
        let mut runs = runs.to_vec();
        for run in &added {
            match runs.last_mut() {
                Some(last) if last.lcn.map(|lcn| lcn + last.clusters) == run.lcn => last.clusters += run.clusters,
                _ => runs.push(*run),
            }
        }
        Ok((runs, added))
    }

    // Folders

    fn folder(&self, reference: u64) -> Result<Folder> {
        if self.broken {
            return Err(Error::Refused("an earlier change failed"));
        }
        let number = reference & MFT_REF_MASK;
        self.check_folder(number)?;
        let file = self.volume.file(reference)?;
        if !file.is_directory {
            return Err(Error::Refused("this is not a folder"));
        }
        if file.reparse_tag.is_some() || file.attribute(ATTRIBUTE_LIST, "").is_some() {
            return Err(Error::Unsupported("changing this kind of folder"));
        }
        let Some(Attribute { content: Content::Resident(root), .. }) = file.attribute(INDEX_ROOT, INDEX) else {
            return Err(Error::Corrupt("folder has no index"));
        };
        let block = u32_at(root, 8)? as usize;
        if (u32_at(root, 0)?, u32_at(root, 4)?) != (FILE_NAME, 1) {
            return Err(Error::Corrupt("folder is not sorted by name"));
        }
        if !(4096..=65536 / 2).contains(&block) || !block.is_power_of_two() {
            return Err(Error::Unsupported("this size of index blocks"));
        }
        let cluster = self.volume.cluster;
        let blocks = file.attribute(INDEX_ALLOCATION, INDEX).cloned();
        if let Some(Attribute { content: Content::Mapped { runs, .. }, .. }) = &blocks {
            // The root folder's index is part of the file system, but may of course change here.
            if number != ROOT {
                self.check_runs(runs)?;
            }
            self.check_used(runs)?;
        }
        Ok(Folder {
            number,
            raw: self.load(number)?,
            top: bytes(root, 0, 16)?.to_vec(),
            root: Node::parse(&root[16..])?,
            block,
            unit: if cluster <= block as u64 { cluster } else { 512 },
            blocks,
            bits: file.attribute(BITMAP, INDEX).cloned(),
        })
    }

    fn node(&self, folder: &Folder, number: u64) -> Result<Node> {
        let raw = self.block(folder, number)?;
        Node::parse(&raw[24..])
    }

    fn block(&self, folder: &Folder, number: u64) -> Result<Vec<u8>> {
        let blocks = folder.blocks.as_ref().ok_or(Error::Corrupt("folder has no index blocks"))?;
        let at = number.checked_mul(folder.unit).ok_or(Error::Corrupt("bad index block number"))?;
        let mut raw = self.volume.read(blocks, at, folder.block)?;
        fix_up(&mut raw, b"INDX")?;
        if raw.len() != folder.block || u64_at(&raw, 16)? != number {
            return Err(Error::Corrupt("wrong index block"));
        }
        Ok(raw)
    }

    /// How names are sorted: without case first.
    fn compare(&self, a: &[u16], b: &[u16]) -> Ordering {
        self.volume.fold_units(a).cmp(&self.volume.fold_units(b)).then_with(|| a.cmp(b))
    }

    /// Finds a name, or the place in the lowest level where it belongs.
    fn search(&self, folder: &Folder, name: &[u16], exact: bool) -> Result<std::result::Result<Place, Place>> {
        let folded = self.volume.fold_units(name);
        let (mut block, mut node) = (None, folder.root.clone());
        for _ in 0..32 {
            let mut at = node.items.len();
            for (i, item) in node.items.iter().enumerate() {
                let other = item.name();
                if other == name || !exact && self.volume.fold_units(&other) == folded {
                    return Ok(Ok(Place { block, node, at: i }));
                }
                if self.compare(name, &other) == Ordering::Less {
                    at = i;
                    break;
                }
            }
            match node.items.get(at).map_or(node.end, |item| item.child) {
                None => return Ok(Err(Place { block, node, at })),
                Some(child) => {
                    block = Some(child);
                    node = self.node(folder, child)?;
                }
            }
        }
        Err(Error::Corrupt("folder index is too deep"))
    }

    /// Every name in a folder, sorted.
    fn all_items(&self, folder: &Folder) -> Result<Vec<Item>> {
        fn walk(w: &Writer, folder: &Folder, node: Node, seen: &mut HashSet<u64>, all: &mut Vec<Item>) -> Result<()> {
            for mut item in node.items {
                if let Some(child) = item.child.take() {
                    below(w, folder, child, seen, all)?;
                }
                all.push(item);
            }
            node.end.map_or(Ok(()), |child| below(w, folder, child, seen, all))
        }
        fn below(w: &Writer, folder: &Folder, child: u64, seen: &mut HashSet<u64>, all: &mut Vec<Item>) -> Result<()> {
            // The limit is on blocks above each other. They are read in order, so it cannot be told from `seen`.
            if !seen.insert(child) {
                return Err(Error::Corrupt("an index block is used twice"));
            }
            walk(w, folder, w.node(folder, child)?, seen, all)
        }
        self.search(folder, &[0xffff; 255], true)?.ok(); // also checks how deep the index is
        let mut all = Vec::new();
        walk(self, folder, folder.root.clone(), &mut HashSet::new(), &mut all)?;
        let names: Vec<_> = all.iter().map(|item| (self.volume.fold_units(&item.name()), item.name())).collect();
        if names.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(Error::Corrupt("folder is not sorted"));
        }
        Ok(all)
    }

    fn insert(&self, folder: &Folder, mut place: Place, item: Item) -> Result<IndexChange> {
        place.node.items.insert(place.at, item.clone());
        if let Some(change) = self.replace_node(folder, &place)? {
            return Ok(change);
        }
        let mut all = self.all_items(folder)?;
        let at = all.partition_point(|other| self.compare(&other.name(), &item.name()) == Ordering::Less);
        all.insert(at, item);
        self.rebuild(folder, all)
    }

    fn remove(&self, folder: &Folder, mut place: Place) -> Result<IndexChange> {
        let item = place.node.items.remove(place.at);
        // A block may not be empty, and in a higher level the name also separates two blocks.
        if place.node.is_leaf() && (place.block.is_none() || !place.node.items.is_empty()) {
            if let Some(change) = self.replace_node(folder, &place)? {
                return Ok(change);
            }
        }
        let mut all = self.all_items(folder)?;
        all.retain(|other| other.name() != item.name());
        self.rebuild(folder, all)
    }

    /// Changes one node, or returns None if it does not fit.
    fn replace_node(&self, folder: &Folder, place: &Place) -> Result<Option<IndexChange>> {
        let mut change = IndexChange {
            claims: Vec::new(), runs: Vec::new(), blocks: Vec::new(), bits: None, record: Vec::new(), frees: Vec::new(),
        };
        let mut root = None;
        match place.block {
            None => root = Some(place.node.root(&folder.top)),
            Some(_) if place.node.stored() > capacity(folder.block) => return Ok(None),
            Some(number) => {
                let old = self.block(folder, number)?;
                let mark = u16_at(&old, u16_at(&old, 4)? as usize)?;
                let Some(Attribute { content: Content::Mapped { runs, .. }, .. }) = &folder.blocks else {
                    return Err(Error::Corrupt("folder has no index blocks"));
                };
                change.runs = runs.clone();
                change.blocks.push((number * folder.unit, place.node.block(folder.block, number, mark)?));
            }
        }
        let edited = edit(folder.raw.clone(), windows_time(), |raw| match &root {
            Some(value) => set_attribute(raw, INDEX_ROOT, INDEX, |id| resident(INDEX_ROOT, INDEX, id, value)),
            None => Ok(()),
        });
        match edited {
            Ok(record) => Ok(Some(IndexChange { record, ..change })),
            Err(Error::Unsupported(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Writes the whole index again, with some room in every block. It goes to free space, and the record then
    /// switches to it in one step, so that the folder stays readable if the power fails.
    fn rebuild(&self, folder: &Folder, items: Vec<Item>) -> Result<IndexChange> {
        let now = windows_time();
        let mut level = Node { items, end: None };
        let (old_runs, old_size) = match &folder.blocks {
            None => (Vec::new(), 0),
            Some(Attribute { content: Content::Mapped { runs, size, initialized, .. }, flags: 0, .. })
                if size == initialized => (runs.clone(), *size),
            _ => return Err(Error::Unsupported("this kind of folder index")),
        };
        if level.stored() <= SMALL_FOLDER {
            let record = edit(folder.raw.clone(), now, |raw| {
                for kind in [INDEX_ALLOCATION, BITMAP] {
                    if let Some(place) = locate_named(raw, kind, INDEX)? {
                        replace(raw, place, &[])?;
                    }
                }
                let value = level.root(&folder.top);
                set_attribute(raw, INDEX_ROOT, INDEX, |id| resident(INDEX_ROOT, INDEX, id, &value))
            });
            match record {
                Err(Error::Unsupported(_)) => {}
                record => {
                    let (claims, runs, blocks) = Default::default();
                    return Ok(IndexChange { claims, runs, blocks, bits: None, record: record?, frees: old_runs });
                }
            }
        }

        let step = folder.block as u64 / folder.unit;
        let mut nodes: Vec<Node> = Vec::new();
        loop {
            level = split(level, folder.block, |node| {
                nodes.push(node);
                (nodes.len() as u64 - 1) * step
            });
            let mut size = (nodes.len() * folder.block) as u64;
            let (runs, claims, frees) = match self.more_space(&[], size) {
                Ok((runs, claims)) => (runs, claims, old_runs.clone()),
                // On a full volume the old place has to do.
                Err(Error::Refused(_)) => {
                    size = size.max(old_size);
                    let (runs, claims) = self.more_space(&old_runs, size)?;
                    (runs, claims, Vec::new())
                }
                Err(e) => return Err(e),
            };
            let allocated = runs.iter().map(|r| r.clusters).sum::<u64>() * self.volume.cluster;
            let mut bits = vec![0u8; (size / folder.block as u64).div_ceil(64) as usize * 8];
            (0..nodes.len()).for_each(|n| bits[n / 8] |= 1 << (n % 8));
            let mut large = None;
            if let Some(map @ Attribute { content: Content::Mapped { size, initialized, .. }, .. }) = &folder.bits {
                if size != initialized || *size < bits.len() as u64 {
                    return Err(Error::Unsupported("very large folders"));
                }
                bits.resize(*size as usize, 0);
                large = Some((map.clone(), bits.clone()));
            }
            let value = level.root(&folder.top);
            let record = edit(folder.raw.clone(), now, |raw| {
                set_attribute(raw, INDEX_ROOT, INDEX, |id| resident(INDEX_ROOT, INDEX, id, &value))?;
                set_attribute(raw, INDEX_ALLOCATION, INDEX, |id| {
                    mapped(INDEX_ALLOCATION, INDEX, id, &runs, [allocated, size, size])
                })?;
                if large.is_none() {
                    set_attribute(raw, BITMAP, INDEX, |id| resident(BITMAP, INDEX, id, &bits))?;
                }
                Ok(())
            });
            match record {
                Err(Error::Unsupported(_)) if !level.items.is_empty() => continue,
                Err(Error::Unsupported(_)) => return Err(Error::Unsupported("very large folders")),
                Err(e) => return Err(e),
                Ok(record) => {
                    let blocks = nodes.iter().enumerate().map(|(i, node)| {
                        let number = i as u64 * step;
                        // The markers must differ from the ones that are there now.
                        let old = self.block(folder, number).and_then(|raw| u16_at(&raw, u16_at(&raw, 4)? as usize));
                        Ok(((i * folder.block) as u64, node.block(folder.block, number, old.unwrap_or(0))?))
                    });
                    let blocks = blocks.collect::<Result<Vec<_>>>()?;
                    return Ok(IndexChange { claims, runs, blocks, bits: large, record, frees });
                }
            }
        }
    }

    fn apply(&self, number: u64, change: IndexChange) -> Result<()> {
        self.claim(&change.claims)?;
        for (at, block) in &change.blocks {
            self.put_runs(&change.runs, *at, block)?;
        }
        if let Some((map, bits)) = &change.bits {
            self.overwrite(map, 0, bits)?;
        }
        // One changed block does not depend on the record. A new tree has to be there before the record uses it.
        if change.blocks.len() > 1 || !change.claims.is_empty() {
            self.volume.device.order()?;
        }
        self.store(number, change.record)?;
        if !change.frees.is_empty() {
            self.volume.device.order()?;
            if number == ROOT {
                self.mark_clusters(&change.frees, false)?;
            } else {
                self.release(&change.frees)?;
            }
        }
        Ok(())
    }

    /// Changes a folder, after `before` has been done.
    fn change_folder(&mut self, number: u64, index: IndexChange, before: impl FnOnce(&Writer) -> Result<()>) -> Result<()> {
        let moved = !index.claims.is_empty() || !index.frees.is_empty();
        self.change(|w| {
            before(w)?;
            w.apply(number, index)
        })?;
        if number == ROOT && moved {
            self.broken = true;
            self.system = system_clusters(&self.volume)?;
            self.broken = false;
        }
        Ok(())
    }
}

/// A FILE_NAME attribute, and where it is in the record.
struct Name {
    at: usize,
    folder: u64,
    space: u8,
    units: Vec<u16>,
}

fn names(raw: &[u8], reference: u64) -> Result<Vec<Name>> {
    let mut names = Vec::new();
    for (kind, at, _) in positions(raw)? {
        if kind == FILE_NAME {
            let value = at + u16_at(raw, at + 20)? as usize;
            let key = bytes(raw, value, u32_at(raw, at + 16)? as usize)?;
            let length = 66 + *key.get(64).ok_or(Error::Corrupt("bad file name"))? as usize * 2;
            let units = Item::new(reference, bytes(key, 0, length)?).name();
            names.push(Name { at, folder: u64_at(key, 0)? & MFT_REF_MASK, space: key[65], units });
        }
    }
    if names.len() != u16_at(raw, 18)? as usize {
        return Err(Error::Corrupt("wrong number of names"));
    }
    Ok(names)
}

/// The names that Windows allows.
fn check_name(name: &str, units: usize) -> Result<()> {
    let bad = |c: char| c < ' ' || "\"*/:<>?\\|".contains(c);
    if units == 0 || units > 255 || name.contains(bad) || name.ends_with([' ', '.']) {
        return Err(Error::Refused("Windows does not allow this name"));
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let numbered = |s: &str| stem.strip_prefix(s).map_or(false, |n| matches!(n.as_bytes(), [b'1'..=b'9']));
    if ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT") {
        return Err(Error::Refused("Windows does not allow this name"));
    }
    Ok(())
}

/// Permissions that let everyone do everything, for volumes that do not have a shared list of permissions.
fn everyone() -> Vec<u8> {
    let administrators = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    let mut out = vec![1, 0, 4, 0x80, 48, 0, 0, 0, 64, 0, 0, 0, 0, 0, 0, 0, 20, 0, 0, 0];
    out.extend([2, 0, 28, 0, 1, 0, 0, 0]); // one entry:
    out.extend([0, 3, 20, 0, 0xff, 1, 0x1f, 0, 1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0]); // full access, S-1-1-0
    out.extend(administrators); // owner
    out.extend(administrators); // group
    out
}

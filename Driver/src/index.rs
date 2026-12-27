//! The sorted index of a folder: a tree of names, stored in the folder's record and in blocks.

use crate::record::protect;
use crate::{bytes, u16_at, u32_at, u64_at, Error, Result};

const HAS_CHILD: u16 = 1;
const LAST: u16 = 2;
/// Blocks are filled to this part when an index is rebuilt, in percent, so that names can be added.
const FILL: usize = 70;

/// A name in a folder. `child` holds the names that are sorted before it.
#[derive(Clone)]
pub struct Item {
    /// The stored entry, without the child.
    data: Vec<u8>,
    pub child: Option<u64>,
}

impl Item {
    /// `key` is the value of a FILE_NAME attribute.
    pub fn new(reference: u64, key: &[u8]) -> Item {
        let mut data = vec![0; (16 + key.len()).div_ceil(8) * 8];
        data[..8].copy_from_slice(&reference.to_le_bytes());
        data[10..12].copy_from_slice(&(key.len() as u16).to_le_bytes());
        data[16..16 + key.len()].copy_from_slice(key);
        Item { data, child: None }
    }
    pub fn reference(&self) -> u64 {
        u64::from_le_bytes(self.data[..8].try_into().unwrap())
    }
    /// The copy of the FILE_NAME attribute.
    pub fn key(&self) -> &[u8] {
        &self.data[16..16 + 66 + self.data[16 + 64] as usize * 2]
    }
    pub fn name(&self) -> Vec<u16> {
        let units = self.data[16 + 64] as usize;
        self.data[16 + 66..][..units * 2].chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect()
    }
    fn stored(&self) -> usize {
        self.data.len() + if self.child.is_some() { 8 } else { 0 }
    }
}

/// One block of the tree, or the part in the folder's record. `end` holds the names after all items.
#[derive(Clone)]
pub struct Node {
    pub items: Vec<Item>,
    pub end: Option<u64>,
}

impl Node {
    /// `b` starts at an index header.
    pub fn parse(b: &[u8]) -> Result<Node> {
        let b = bytes(b, 0, u32_at(b, 4)? as usize)?;
        let mut at = u32_at(b, 0)? as usize;
        let mut items = Vec::new();
        loop {
            let length = u16_at(b, at + 8)? as usize;
            let entry = bytes(b, at, length)?;
            let flags = u16_at(entry, 12)?;
            let child = if flags & HAS_CHILD != 0 {
                Some(u64_at(entry, length.checked_sub(8).ok_or(Error::Corrupt("bad index entry"))?)?)
            } else {
                None
            };
            if flags & LAST != 0 {
                let node = Node { items, end: child };
                if node.items.iter().any(|i: &Item| i.child.is_some() != node.end.is_some()) {
                    return Err(Error::Corrupt("the levels of a folder index are mixed up"));
                }
                return Ok(node);
            }
            let key = bytes(entry, 16, u16_at(entry, 10)? as usize)?;
            if key.len() < 66 || key.len() != 66 + key[64] as usize * 2 {
                return Err(Error::Corrupt("bad index entry"));
            }
            items.push(Item { child, ..Item::new(u64_at(entry, 0)?, key) });
            at += length;
        }
    }

    pub fn is_leaf(&self) -> bool {
        self.end.is_none()
    }

    /// The size of all entries when stored.
    pub fn stored(&self) -> usize {
        self.items.iter().map(Item::stored).sum::<usize>() + 16 + if self.end.is_some() { 8 } else { 0 }
    }

    /// The index header and entries. `room` is the space for both, or None in a record, where it always fits.
    fn encode(&self, start: usize, room: Option<usize>) -> Vec<u8> {
        let used = start + self.stored();
        let mut out = vec![0; start];
        out[..4].copy_from_slice(&(start as u32).to_le_bytes());
        out[4..8].copy_from_slice(&(used as u32).to_le_bytes());
        out[8..12].copy_from_slice(&(room.unwrap_or(used) as u32).to_le_bytes());
        out[12] = self.end.is_some() as u8;
        let mut entry = |data: &[u8], child: Option<u64>, flags: u16| {
            let at = out.len();
            out.extend(data);
            out.extend(child.iter().flat_map(|c| c.to_le_bytes()));
            let length = (out.len() - at) as u16;
            out[at + 8..at + 10].copy_from_slice(&length.to_le_bytes());
            let flags = flags | if child.is_some() { HAS_CHILD } else { 0 };
            out[at + 12..at + 14].copy_from_slice(&flags.to_le_bytes());
        };
        for item in &self.items {
            entry(&item.data, item.child, 0);
        }
        entry(&[0; 16], self.end, LAST);
        out
    }

    /// The value of an INDEX_ROOT attribute. `top` is its first 16 bytes.
    pub fn root(&self, top: &[u8]) -> Vec<u8> {
        [top, &self.encode(16, None)].concat()
    }

    /// A whole block, ready to be written. `mark` is the last number of its sector markers.
    pub fn block(&self, size: usize, number: u64, mark: u16) -> Result<Vec<u8>> {
        if self.stored() > capacity(size) {
            return Err(Error::Corrupt("index block is too full"));
        }
        let mut out = b"INDX".to_vec();
        out.extend(40u16.to_le_bytes());
        out.extend((size as u16 / 512 + 1).to_le_bytes());
        out.extend([0; 8]);
        out.extend(number.to_le_bytes());
        out.extend(self.encode(start(size), Some(size - 24)));
        out.resize(size, 0);
        out[40..42].copy_from_slice(&mark.to_le_bytes());
        protect(&mut out)?;
        Ok(out)
    }
}

/// Where entries start in a block, counted from its index header.
fn start(size: usize) -> usize {
    (40 + (size / 512 + 1) * 2).div_ceil(8) * 8 - 24
}

/// The space for entries in a block.
pub fn capacity(size: usize) -> usize {
    size - 24 - start(size)
}

/// Moves a level of the tree into new blocks and returns the level above it. `add` stores a block and returns its number.
pub fn split(level: Node, size: usize, mut add: impl FnMut(Node) -> u64) -> Node {
    let limit = capacity(size) * FILL / 100;
    let count = level.items.len();
    let (mut above, mut items, mut used) = (Vec::new(), Vec::new(), 24);
    for (i, mut item) in level.items.into_iter().enumerate() {
        // No block may be empty, so the last item always stays. There is room, because no entry is that long.
        if used + item.stored() > limit && !items.is_empty() && i + 1 < count {
            let block = add(Node { items: std::mem::take(&mut items), end: item.child });
            item.child = Some(block);
            above.push(item);
            used = 24;
        } else {
            used += item.stored();
            items.push(item);
        }
    }
    Node { items: above, end: Some(add(Node { items, end: level.end })) }
}

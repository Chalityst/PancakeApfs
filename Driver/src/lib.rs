//! An NTFS engine. It reads volumes, and can change files in test images. Everything on disk is treated as untrusted:
//! damaged structures give an error, never a panic or made-up data.

pub mod device;
mod files;
mod index;
pub mod lznt1;
pub mod nfs;
pub mod record;
pub mod volume;
pub mod write;

use std::fmt;

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    NotNtfs,
    Corrupt(&'static str),
    Unsupported(&'static str),
    NotFound,
    /// Writing would not be safe.
    Refused(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::NotNtfs => write!(f, "not an NTFS volume"),
            Error::Corrupt(what) => write!(f, "damaged file system: {what}"),
            Error::Unsupported(what) => write!(f, "not supported: {what}"),
            Error::Refused(why) => write!(f, "refused to write: {why}"),
            Error::NotFound => write!(f, "no such file or folder"),
        }
    }
}

impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Bounds-checked little-endian reads.
pub(crate) fn bytes(b: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    at.checked_add(len)
        .and_then(|end| b.get(at..end))
        .ok_or(Error::Corrupt("structure runs past its end"))
}
pub(crate) fn u8_at(b: &[u8], at: usize) -> Result<u8> {
    Ok(bytes(b, at, 1)?[0])
}
pub(crate) fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(bytes(b, at, 2)?.try_into().unwrap()))
}
pub(crate) fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(b, at, 4)?.try_into().unwrap()))
}
pub(crate) fn u64_at(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes(b, at, 8)?.try_into().unwrap()))
}
pub(crate) fn utf16_at(b: &[u8], at: usize, units: usize) -> Result<String> {
    let raw = bytes(b, at, units * 2)?;
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    Ok(String::from_utf16_lossy(&units))
}

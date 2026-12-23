use crate::Result;
use std::fs::File;
use std::io;

/// Raw macOS disks only accept aligned reads, so every read is widened to this.
const ALIGN: u64 = 4096;

pub struct Device {
    file: File,
    offset: u64,
}

impl Device {
    /// Opens a disk or image read-only. `offset` is where the volume starts.
    pub fn open(path: &str, offset: u64) -> Result<Device> {
        Ok(Device { file: File::open(path)?, offset })
    }

    pub fn read(&self, at: u64, len: usize) -> Result<Vec<u8>> {
        let overflow = || io::Error::new(io::ErrorKind::InvalidInput, "offset too large");
        let start = self.offset.checked_add(at).ok_or_else(overflow)?;
        let end = start.checked_add(len as u64).ok_or_else(overflow)?;
        let first = start / ALIGN * ALIGN;
        let last = end.checked_add(ALIGN - 1).ok_or_else(overflow)? / ALIGN * ALIGN;
        let mut buffer = vec![0u8; (last - first) as usize];
        let need = (end - first) as usize;
        let mut done = 0;
        while done < need {
            match read_at(&self.file, &mut buffer[done..], first + done as u64) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        buffer.truncate(need);
        buffer.drain(..(start - first) as usize);
        Ok(buffer)
    }
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, at)
}
#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], at: u64) -> io::Result<usize> {
    match std::os::windows::fs::FileExt::seek_read(file, buffer, at) {
        Err(e) if e.raw_os_error() == Some(38) => Ok(0), // end of file
        other => other,
    }
}

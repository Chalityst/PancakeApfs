use crate::{Error, Result};
use std::fs::{File, TryLockError};
use std::io;

/// Raw macOS disks only accept aligned reads, so every read is widened to this.
const ALIGN: u64 = 4096;

pub struct Device {
    file: File,
    offset: u64,
}

impl Drop for Device {
    fn drop(&mut self) {
        // Closing is not enough: a program started at the wrong moment can hold a copy of the open file.
        let _ = self.file.unlock();
    }
}

impl Device {
    /// Opens a disk or image read-only. `offset` is where the volume starts.
    pub fn open(path: &str, offset: u64) -> Result<Device> {
        let file = File::open(path)?;
        // While an image is being read, nothing else may change it.
        if file.metadata()?.is_file() && matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)) {
            return Err(Error::Refused("the image is in use"));
        }
        Ok(Device { file, offset })
    }

    /// Opens an image for writing. Real disks are refused until writing has been proven on images.
    pub fn open_image_for_writing(path: &str, offset: u64) -> Result<Device> {
        if !std::fs::metadata(path)?.is_file() {
            return Err(Error::Refused("only image files can be written to"));
        }
        let file = File::options().read(true).write(true).open(path)?;
        file.try_lock().map_err(|_| Error::Refused("the image is in use"))?;
        Ok(Device { file, offset })
    }

    pub(crate) fn write(&self, at: u64, data: &[u8]) -> Result<()> {
        let start = self.offset.checked_add(at).ok_or(Error::Corrupt("offset too large"))?;
        #[cfg(feature = "record")]
        record(b'W', start, data);
        let mut done = 0;
        while done < data.len() {
            match write_at(&self.file, &data[done..], start + done as u64) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero).into()),
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    /// Waits until everything written so far is on the disk.
    pub(crate) fn sync(&self) -> Result<()> {
        #[cfg(feature = "record")]
        record(b'S', 0, &[]);
        Ok(self.file.sync_all()?)
    }

    /// Makes sure that everything written so far reaches the disk before anything written later.
    pub(crate) fn order(&self) -> Result<()> {
        #[cfg(feature = "record")]
        record(b'B', 0, &[]);
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            extern "C" {
                fn fcntl(file: i32, command: i32, ...) -> i32;
            }
            const F_BARRIERFSYNC: i32 = 85;
            // Safe: the file is open, and this command takes no pointer.
            if unsafe { fcntl(self.file.as_raw_fd(), F_BARRIERFSYNC, 0) } != -1 {
                return Ok(());
            }
        }
        self.sync()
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

/// For tests only: adds each write to the file named by PANCAKE_RECORD, to replay interruptions and count bytes.
#[cfg(feature = "record")]
fn record(kind: u8, at: u64, data: &[u8]) {
    use std::io::Write;
    static FILE: std::sync::OnceLock<Option<File>> = std::sync::OnceLock::new();
    let file = FILE.get_or_init(|| std::env::var_os("PANCAKE_RECORD").map(|path| File::create(path).unwrap()));
    if let Some(mut file) = file.as_ref() {
        let entry = [&[kind][..], &at.to_le_bytes(), &(data.len() as u64).to_le_bytes(), data].concat();
        file.write_all(&entry).unwrap();
    }
}

#[cfg(unix)]
fn write_at(file: &File, data: &[u8], at: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, data, at)
}
#[cfg(windows)]
fn write_at(file: &File, data: &[u8], at: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, data, at)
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

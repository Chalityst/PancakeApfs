use crate::{Error, Result};
use std::fs::{File, TryLockError};
use std::io;

/// Raw macOS disks only accept aligned reads, so every read is widened to this.
const ALIGN: u64 = 4096;

pub struct Device {
    file: File,
    offset: u64,
    /// Set when writing to a real disk: the size of its sectors. It accepts only whole ones.
    sector: Option<u64>,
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
        Ok(Device { file, offset, sector: None })
    }

    /// Opens an image, or on macOS a disk that is not mounted, for writing. Nothing else can use it meanwhile.
    pub fn open_for_writing(path: &str, offset: u64) -> Result<Device> {
        if !std::fs::metadata(path)?.is_file() {
            #[cfg(target_os = "macos")]
            return Device::open_disk(path, offset);
            #[cfg(not(target_os = "macos"))]
            return Err(Error::Refused("only image files can be written to"));
        }
        let file = File::options().read(true).write(true).open(path)?;
        file.try_lock().map_err(|_| Error::Refused("the image is in use"))?;
        Ok(Device { file, offset, sector: None })
    }

    #[cfg(target_os = "macos")]
    fn open_disk(path: &str, offset: u64) -> Result<Device> {
        use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
        // Only the raw form ("rdisk") writes straight to the disk, in the order that is asked for.
        if !std::fs::metadata(path)?.file_type().is_char_device() || !path.starts_with("/dev/rdisk") {
            return Err(Error::Refused("only image files and raw disks can be written to"));
        }
        // A protected disk may only say "permission denied" when it is opened for writing, so ask first.
        let mut writable = 0u32;
        disk::control(&File::open(path)?, disk::IS_WRITABLE, &mut writable)?;
        if writable == 0 {
            return Err(Error::Refused("the disk is write-protected"));
        }
        // With this lock the disk cannot be opened while it is mounted, nor mounted while it is open.
        const O_EXLOCK: i32 = 0x20;
        const O_NONBLOCK: i32 = 0x4;
        let file = File::options().read(true).write(true).custom_flags(O_EXLOCK | O_NONBLOCK).open(path);
        let file = file.map_err(|e| match e.kind() {
            io::ErrorKind::ResourceBusy | io::ErrorKind::WouldBlock => Error::Refused("the disk is in use"),
            _ => e.into(),
        })?;
        let mut sector = 0u32;
        disk::control(&file, disk::SECTOR_SIZE, &mut sector)?;
        if !(512..=ALIGN as u32).contains(&sector) || !sector.is_power_of_two() {
            return Err(Error::Refused("the disk has an unusual sector size"));
        }
        let device = Device { file, offset, sector: Some(sector as u64) };
        // Without this nothing can be promised after a power cut, so find out before the first change.
        device.sync().map_err(|_| Error::Refused("the disk cannot confirm that data is stored"))?;
        Ok(device)
    }

    /// The size of a real disk that is open for writing.
    pub(crate) fn disk_size(&self) -> Result<Option<u64>> {
        #[cfg(target_os = "macos")]
        if let Some(sector) = self.sector {
            let mut count = 0u64;
            disk::control(&self.file, disk::SECTOR_COUNT, &mut count)?;
            return Ok(Some(count.saturating_mul(sector)));
        }
        Ok(None)
    }

    pub(crate) fn write(&self, at: u64, data: &[u8]) -> Result<()> {
        let start = self.offset.checked_add(at).ok_or(Error::Corrupt("offset too large"))?;
        #[cfg(feature = "record")]
        record(b'W', start, data);
        if let Some(sector) = self.sector {
            let end = start.checked_add(data.len() as u64).ok_or(Error::Corrupt("offset too large"))?;
            let (first, last) = (start / sector * sector, end.div_ceil(sector) * sector);
            if !data.is_empty() && (first, last) != (start, end) {
                // Only the sectors at both ends keep something of what is there now.
                let mut whole = vec![0; (last - first) as usize];
                let size = sector as usize;
                if first < start {
                    whole[..size].copy_from_slice(&self.read_from(first, size)?);
                }
                if last > end {
                    let at = whole.len() - size;
                    whole[at..].copy_from_slice(&self.read_from(last - sector, size)?);
                }
                let at = (start - first) as usize;
                whole[at..at + data.len()].copy_from_slice(data);
                return self.write_to(first, &whole);
            }
        }
        self.write_to(start, data)
    }

    fn write_to(&self, start: u64, data: &[u8]) -> Result<()> {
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
        #[cfg(target_os = "macos")]
        if self.sector.is_some() {
            return Ok(disk::command(&self.file, disk::EMPTY_CACHE)?);
        }
        Ok(self.file.sync_all()?)
    }

    /// Makes sure that everything written so far reaches the disk before anything written later.
    pub(crate) fn order(&self) -> Result<()> {
        #[cfg(feature = "record")]
        record(b'B', 0, &[]);
        #[cfg(target_os = "macos")]
        if self.sector.is_some() {
            let mut barrier = disk::Synchronize { offset: 0, length: 0, options: disk::BARRIER, reserved: 0 };
            if disk::control(&self.file, disk::SYNCHRONIZE, &mut barrier).is_ok() {
                return Ok(());
            }
        } else {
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
        self.read_from(self.offset.checked_add(at).ok_or_else(overflow)?, len)
    }

    fn read_from(&self, start: u64, len: usize) -> Result<Vec<u8>> {
        let overflow = || io::Error::new(io::ErrorKind::InvalidInput, "offset too large");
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

/// Requests that only real disks understand, from <sys/disk.h>.
#[cfg(target_os = "macos")]
mod disk {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    pub const SECTOR_SIZE: u64 = 0x4004_6418;
    pub const SECTOR_COUNT: u64 = 0x4008_6419;
    pub const IS_WRITABLE: u64 = 0x4004_641d;
    pub const SYNCHRONIZE: u64 = 0x8018_6416;
    pub const EMPTY_CACHE: u64 = 0x2000_6416;
    pub const BARRIER: u32 = 2;

    #[repr(C)]
    pub struct Synchronize {
        pub offset: u64,
        pub length: u64,
        pub options: u32,
        pub reserved: u32,
    }

    extern "C" {
        fn ioctl(file: i32, request: u64, ...) -> i32;
    }

    /// `value` must have the type that belongs to the request. Its size is part of the request's number.
    pub fn control<T>(file: &File, request: u64, value: &mut T) -> io::Result<()> {
        assert_eq!((request >> 16 & 0x1fff) as usize, size_of::<T>());
        // Safe: the file is open, and the value has the size that the request reads or writes.
        if unsafe { ioctl(file.as_raw_fd(), request, value as *mut T) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn command(file: &File, request: u64) -> io::Result<()> {
        // Safe: the file is open, and this request takes no pointer.
        if unsafe { ioctl(file.as_raw_fd(), request, 0) } == -1 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
}

/// For tests only: adds each write to the file named by PANCAKE_RECORD, to replay interruptions and count bytes.
/// PANCAKE_SLOW is how many milliseconds a flush takes, like on a slow disk.
#[cfg(feature = "record")]
fn record(kind: u8, at: u64, data: &[u8]) {
    use std::io::Write;
    if kind != b'W' {
        let slow = std::env::var("PANCAKE_SLOW").map_or(0, |time| time.parse().unwrap());
        std::thread::sleep(std::time::Duration::from_millis(slow));
    }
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

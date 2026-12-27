//! Shows a volume to macOS through its built-in NFS client: NFS version 3 (RFC 1813), read-only.
//! Every change is refused. Requests are untrusted, like the disk.

use crate::volume::{Entry, File, Volume, ROOT};
use crate::{Error, Result};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const NFS: u32 = 100_003;
const MOUNT: u32 = 100_005;
const MAX_READ: u32 = 1 << 20;
const MAX_REQUEST: usize = 1 << 17;
const MAX_LISTING: usize = 1 << 17;
const CACHED_FILES: usize = 8192;
const CACHED_FOLDERS: usize = 64;

const OK: u32 = 0;
const NO_ENTRY: u32 = 2;
const IO: u32 = 5;
const NOT_DIRECTORY: u32 = 20;
const IS_DIRECTORY: u32 = 21;
const READ_ONLY: u32 = 30;
const STALE: u32 = 70;
const BAD_HANDLE: u32 = 10001;
const TOO_SMALL: u32 = 10005;
const NOT_SUPPORTED: u32 = 10004;

pub struct Server {
    volume: Volume,
    uid: u32,
    gid: u32,
    free: u64,
    root: u64,
    // The image is locked against changes while it is served, so nothing here can go out of date.
    files: Mutex<HashMap<u64, Arc<File>>>,
    folders: Mutex<HashMap<u64, Arc<Folder>>>,
}

struct Folder {
    parent: u64,
    /// Sorted by name.
    entries: Vec<Entry>,
    folded: HashMap<Vec<u16>, usize>,
}

/// An NFS error code.
struct Status(u32);

impl From<Error> for Status {
    fn from(e: Error) -> Status {
        Status(match e {
            Error::NotFound => NO_ENTRY,
            Error::Unsupported(_) => NOT_SUPPORTED,
            _ => IO,
        })
    }
}

/// The request could not be decoded.
struct Garbage;

type Reply = std::result::Result<Vec<u8>, Garbage>;

impl Server {
    pub fn new(volume: Volume, uid: u32, gid: u32) -> Result<Server> {
        let free = volume.free()?;
        Ok(Server { volume, uid, gid, free, root: ROOT, files: Mutex::default(), folders: Mutex::default() })
    }

    /// Serves until the process ends. The listener must only be reachable from this computer.
    pub fn run(self, listener: TcpListener) -> io::Result<()> {
        let server = Arc::new(self);
        for stream in listener.incoming() {
            let stream = match stream {
                Ok(stream) => stream,
                Err(e) if e.kind() == io::ErrorKind::ConnectionAborted => continue,
                Err(e) => return Err(e),
            };
            let server = server.clone();
            std::thread::Builder::new().spawn(move || {
                // An error here only means that this client went away or sent nonsense.
                let _ = server.connection(stream);
            })?;
        }
        Ok(())
    }

    fn connection(&self, mut stream: TcpStream) -> io::Result<()> {
        stream.set_nodelay(true)?;
        loop {
            let mut request = Vec::new();
            loop {
                let mut mark = [0; 4];
                stream.read_exact(&mut mark)?;
                let mark = u32::from_be_bytes(mark);
                let length = (mark & 0x7fff_ffff) as usize;
                if request.len() + length > MAX_REQUEST {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let start = request.len();
                request.resize(start + length, 0);
                stream.read_exact(&mut request[start..])?;
                if mark & 0x8000_0000 != 0 {
                    break;
                }
            }
            let reply = self.call(&request).ok_or(io::ErrorKind::InvalidData)?;
            let mut out = Vec::with_capacity(reply.len() + 4);
            out.u32(0x8000_0000 | reply.len() as u32);
            out.extend(reply);
            stream.write_all(&out)?;
        }
    }

    /// Answers one request. None means that it was not a request at all.
    fn call(&self, request: &[u8]) -> Option<Vec<u8>> {
        let mut args = Args(request);
        let id = args.u32().ok()?;
        if args.u32().ok()? != 0 {
            return None;
        }
        let version = args.u32().ok()?;
        let mut out = Vec::new();
        out.u32(id);
        out.u32(1);
        if version != 2 {
            // Denied: this only speaks RPC version 2.
            [1, 0, 2, 2].iter().for_each(|n| out.u32(*n));
            return Some(out);
        }
        // Accepted, with no authentication data.
        [0, 0, 0].iter().for_each(|n| out.u32(*n));
        let (program, version, procedure) = (args.u32().ok()?, args.u32().ok()?, args.u32().ok()?);
        for _ in 0..2 {
            args.u32().ok()?;
            args.opaque().ok()?;
        }
        if program != NFS && program != MOUNT {
            out.u32(1);
            return Some(out);
        }
        if version != 3 {
            [2, 3, 3].iter().for_each(|n| out.u32(*n));
            return Some(out);
        }
        let answer = catch_unwind(AssertUnwindSafe(|| match program {
            NFS => self.nfs(procedure, &mut args),
            _ => self.mount(procedure, &mut args),
        }));
        match answer {
            Ok(Some(Ok(body))) => {
                out.u32(0);
                out.extend(body);
            }
            Ok(Some(Err(Garbage))) => out.u32(4),
            Ok(None) => out.u32(3),
            Err(_) => out.u32(5),
        }
        Some(out)
    }

    fn mount(&self, procedure: u32, args: &mut Args) -> Option<Reply> {
        let mut out = Vec::new();
        match procedure {
            0 | 3 | 4 => {}
            1 => {
                if args.opaque().is_err() {
                    return Some(Err(Garbage));
                }
                out.u32(OK);
                out.handle(self.root);
                out.u32(1);
                out.u32(1); // AUTH_UNIX
            }
            2 => out.u32(0),
            5 => {
                out.u32(1);
                out.opaque(b"/");
                out.u32(0);
                out.u32(0);
            }
            _ => return None,
        }
        Some(Ok(out))
    }

    fn nfs(&self, procedure: u32, args: &mut Args) -> Option<Reply> {
        Some(match procedure {
            0 => Ok(Vec::new()),
            1 => self.get_attributes(args),
            3 => self.lookup(args),
            4 => self.access(args),
            5 => Ok(failure(NOT_SUPPORTED, 1)), // READLINK
            6 => self.read(args),
            16 => self.read_directory(args, false),
            17 => self.read_directory(args, true),
            18 => self.fs_stat(args),
            19 => self.fs_info(args),
            20 => self.path_conf(args),
            // Everything that would change the volume. Before-and-after data is two flags per folder.
            2 | 7..=13 | 21 => Ok(failure(READ_ONLY, 2)),
            14 => Ok(failure(READ_ONLY, 4)), // RENAME
            15 => Ok(failure(READ_ONLY, 3)), // LINK
            _ => return None,
        })
    }

    fn file(&self, reference: u64) -> std::result::Result<Arc<File>, Status> {
        if let Some(file) = lock(&self.files).get(&reference) {
            return Ok(file.clone());
        }
        let file = Arc::new(self.volume.file(reference)?);
        remember(&self.files, CACHED_FILES, reference, &file);
        Ok(file)
    }

    fn folder(&self, reference: u64) -> std::result::Result<Arc<Folder>, Status> {
        if let Some(folder) = lock(&self.folders).get(&reference) {
            return Ok(folder.clone());
        }
        let file = self.file(reference)?;
        if !file.is_directory {
            return Err(Status(NOT_DIRECTORY));
        }
        let mut entries = self.volume.list(&file)?;
        // Names that no program could open.
        entries.retain(|e| !matches!(e.name.as_str(), "" | "." | "..") && !e.name.contains(['/', '\0']));
        let mut folded = HashMap::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            folded.entry(self.volume.fold(&compose(&entry.name))).or_insert(i);
        }
        let folder = Arc::new(Folder { parent: self.volume.parent(&file)?, entries, folded });
        remember(&self.folders, CACHED_FOLDERS, reference, &folder);
        Ok(folder)
    }

    fn attributes(&self, out: &mut Vec<u8>, reference: u64, file: &File) {
        let size = if file.is_directory { 4096 } else { file.size() };
        out.u32(if file.is_directory { 2 } else { 1 });
        out.u32(0o555);
        out.u32(1);
        out.u32(self.uid);
        out.u32(self.gid);
        out.u64(size);
        out.u64(size);
        out.u64(0); // device numbers
        out.u64(self.volume.serial);
        out.u64(self.id(reference));
        for time in [file.accessed, file.modified, file.changed] {
            let (seconds, nanoseconds) = unix_time(time);
            out.u32(seconds);
            out.u32(nanoseconds);
        }
    }

    /// The root folder is known both by its number and by its full reference.
    fn id(&self, reference: u64) -> u64 {
        reference & ((1 << 48) - 1)
    }

    fn optional_attributes(&self, out: &mut Vec<u8>, reference: u64) {
        match self.file(reference) {
            Ok(file) => {
                out.u32(1);
                self.attributes(out, reference, &file);
            }
            Err(_) => out.u32(0),
        }
    }

    fn get_attributes(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        Ok(match handle.and_then(|r| self.file(r).map(|f| (r, f)).map_err(|_| Status(STALE))) {
            Ok((reference, file)) => {
                let mut out = Vec::new();
                out.u32(OK);
                self.attributes(&mut out, reference, &file);
                out
            }
            Err(Status(code)) => failure(code, 0),
        })
    }

    fn lookup(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        let name = args.opaque()?;
        let find = || {
            let directory = handle?;
            let folder = self.folder(directory)?;
            let name = std::str::from_utf8(name).map_err(|_| Status(NO_ENTRY))?;
            let found = match name {
                "." => directory,
                ".." => folder.parent,
                _ => folder.find(&self.volume, name).ok_or(Status(NO_ENTRY))?.reference,
            };
            let file = self.file(found)?;
            let mut out = Vec::new();
            out.u32(OK);
            out.handle(found);
            out.u32(1);
            self.attributes(&mut out, found, &file);
            self.optional_attributes(&mut out, directory);
            Ok(out)
        };
        Ok(find().unwrap_or_else(|Status(code)| failure(code, 1)))
    }

    fn access(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        let wanted = args.u32()?;
        self.with_attributes(handle, |out| out.u32(wanted & 0x23)) // read, look up, execute
    }

    /// A reply with the attributes of `handle`, then whatever `rest` adds.
    fn with_attributes(&self, handle: std::result::Result<u64, Status>, rest: impl FnOnce(&mut Vec<u8>)) -> Reply {
        Ok(match handle.and_then(|r| self.file(r).map(|f| (r, f)).map_err(|_| Status(STALE))) {
            Ok((reference, file)) => {
                let mut out = Vec::new();
                out.u32(OK);
                out.u32(1);
                self.attributes(&mut out, reference, &file);
                rest(&mut out);
                out
            }
            Err(Status(code)) => failure(code, 1),
        })
    }

    fn read(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        let at = args.u64()?;
        let count = args.u32()?.min(MAX_READ);
        let read = || {
            let reference = handle?;
            let file = self.file(reference)?;
            if file.is_directory {
                return Err(Status(IS_DIRECTORY));
            }
            let data = self.volume.read_file(&file, at, count as usize)?;
            let mut out = Vec::with_capacity(data.len() + 128);
            out.u32(OK);
            out.u32(1);
            self.attributes(&mut out, reference, &file);
            out.u32(data.len() as u32);
            out.u32((at.saturating_add(data.len() as u64) >= file.size()) as u32);
            out.opaque(&data);
            Ok(out)
        };
        Ok(read().unwrap_or_else(|Status(code)| failure(code, 1)))
    }

    fn read_directory(&self, args: &mut Args, plus: bool) -> Reply {
        let handle = args.handle()?;
        let cookie = args.u64()?;
        args.u64()?; // verifier: listings never change
        let names_limit = args.u32()? as usize;
        let limit = if plus { args.u32()? as usize } else { names_limit }.min(MAX_LISTING);
        let list = || {
            let directory = handle?;
            let folder = self.folder(directory)?;
            let mut out = Vec::new();
            out.u32(OK);
            self.optional_attributes(&mut out, directory);
            out.u64(0);
            let total = folder.entries.len() as u64 + 2;
            let mut next = cookie;
            let (mut names, mut any) = (0, false);
            while next < total {
                let (name, reference) = match next {
                    0 => (".", directory),
                    1 => ("..", folder.parent),
                    n => {
                        let entry = &folder.entries[n as usize - 2];
                        (entry.name.as_str(), entry.reference)
                    }
                };
                next += 1;
                let mut one = Vec::new();
                one.u32(1);
                one.u64(self.id(reference));
                one.opaque(name.as_bytes());
                one.u64(next);
                names += one.len();
                if plus {
                    self.optional_attributes(&mut one, reference);
                    one.u32(1);
                    one.handle(reference);
                }
                // Leave room for the end marks.
                if out.len() + one.len() + 8 > limit || names > names_limit {
                    if !any {
                        return Err(Status(TOO_SMALL));
                    }
                    out.u32(0);
                    out.u32(0);
                    return Ok(out);
                }
                out.extend(one);
                any = true;
            }
            out.u32(0);
            out.u32(1);
            Ok(out)
        };
        Ok(list().unwrap_or_else(|Status(code)| failure(code, 1)))
    }

    fn fs_stat(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        self.with_attributes(handle, |out| {
            [self.volume.size(), self.free, self.free, 0, 0, 0].iter().for_each(|n| out.u64(*n));
            out.u32(u32::MAX); // the volume does not change
        })
    }

    fn fs_info(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        self.with_attributes(handle, |out| {
            // Largest, preferred and multiple sizes for reading, then writing, then listing.
            [MAX_READ, 1 << 17, 4096, MAX_READ, 1 << 17, 4096, 1 << 15].iter().for_each(|n| out.u32(*n));
            out.u64(i64::MAX as u64);
            out.u32(0);
            out.u32(100); // times are in steps of 100 ns
            out.u32(8); // the same limits everywhere
        })
    }

    fn path_conf(&self, args: &mut Args) -> Reply {
        let handle = args.handle()?;
        // Links, name length, long names are errors, chown is restricted, ignores case, keeps case.
        self.with_attributes(handle, |out| [1024, 255, 1, 1, 1, 1].iter().for_each(|n| out.u32(*n)))
    }
}

impl Folder {
    /// An exact match wins over one that ignores case and the way accents are encoded.
    fn find(&self, volume: &Volume, name: &str) -> Option<&Entry> {
        match self.entries.binary_search_by(|e| e.name.as_str().cmp(name)) {
            Ok(i) => Some(&self.entries[i]),
            Err(_) => self.folded.get(&volume.fold(&compose(name))).map(|i| &self.entries[*i]),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn remember<T>(cache: &Mutex<HashMap<u64, Arc<T>>>, limit: usize, key: u64, value: &Arc<T>) {
    let mut cache = lock(cache);
    if cache.len() >= limit {
        cache.clear();
    }
    cache.insert(key, value.clone());
}

/// An error reply. `flags` is how many "not included" marks follow the code.
fn failure(code: u32, flags: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.u32(code);
    (0..flags).for_each(|_| out.u32(0));
    out
}

/// NFS times are unsigned 32-bit seconds since 1970, so others are moved to the nearest one.
fn unix_time(windows: u64) -> (u32, u32) {
    const TO_1970: u64 = 11_644_473_600;
    match (windows / 10_000_000).checked_sub(TO_1970) {
        None => (0, 0),
        Some(seconds) => match u32::try_from(seconds) {
            Ok(seconds) => (seconds, (windows % 10_000_000) as u32 * 100),
            Err(_) => (u32::MAX, 0),
        },
    }
}

/// Finder may ask for "é" as "e" and an accent, while Windows stores one character.
#[cfg(target_os = "macos")]
fn compose(name: &str) -> String {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateMutable(allocator: *const c_void, limit: isize) -> *mut c_void;
        fn CFStringAppendCharacters(string: *mut c_void, characters: *const u16, count: isize);
        fn CFStringNormalize(string: *mut c_void, form: isize);
        fn CFStringGetLength(string: *const c_void) -> isize;
        fn CFStringGetCharacterAtIndex(string: *const c_void, index: isize) -> u16;
        fn CFRelease(object: *const c_void);
    }
    const FORM_C: isize = 2;
    if name.is_ascii() {
        return name.to_owned();
    }
    let units: Vec<u16> = name.encode_utf16().collect();
    // SAFETY: the string is created here, used only here, and released once.
    unsafe {
        let string = CFStringCreateMutable(std::ptr::null(), 0);
        if string.is_null() {
            return name.to_owned();
        }
        CFStringAppendCharacters(string, units.as_ptr(), units.len() as isize);
        CFStringNormalize(string, FORM_C);
        let units: Vec<u16> =
            (0..CFStringGetLength(string)).map(|i| CFStringGetCharacterAtIndex(string, i)).collect();
        CFRelease(string);
        String::from_utf16_lossy(&units)
    }
}
#[cfg(not(target_os = "macos"))]
fn compose(name: &str) -> String {
    name.to_owned()
}

struct Args<'a>(&'a [u8]);

impl<'a> Args<'a> {
    fn take(&mut self, count: usize) -> std::result::Result<&'a [u8], Garbage> {
        if count > self.0.len() {
            return Err(Garbage);
        }
        let (taken, rest) = self.0.split_at(count);
        self.0 = rest;
        Ok(taken)
    }
    fn u32(&mut self) -> std::result::Result<u32, Garbage> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().map_err(|_| Garbage)?))
    }
    fn u64(&mut self) -> std::result::Result<u64, Garbage> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().map_err(|_| Garbage)?))
    }
    fn opaque(&mut self) -> std::result::Result<&'a [u8], Garbage> {
        let length = self.u32()? as usize;
        let data = self.take(length)?;
        self.take((4 - length % 4) % 4)?;
        Ok(data)
    }
    /// The outer error is for a request that makes no sense, the inner one for a bad handle.
    fn handle(&mut self) -> std::result::Result<std::result::Result<u64, Status>, Garbage> {
        let data = self.opaque()?;
        Ok(data.try_into().map(u64::from_be_bytes).map_err(|_| Status(BAD_HANDLE)))
    }
}

trait Put {
    fn u32(&mut self, n: u32);
    fn u64(&mut self, n: u64);
    fn opaque(&mut self, data: &[u8]);
    fn handle(&mut self, reference: u64) {
        self.opaque(&reference.to_be_bytes());
    }
}

impl Put for Vec<u8> {
    fn u32(&mut self, n: u32) {
        self.extend_from_slice(&n.to_be_bytes());
    }
    fn u64(&mut self, n: u64) {
        self.extend_from_slice(&n.to_be_bytes());
    }
    fn opaque(&mut self, data: &[u8]) {
        self.u32(data.len() as u32);
        self.extend_from_slice(data);
        self.resize(self.len() + (4 - data.len() % 4) % 4, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(unix_time(0), (0, 0));
        assert_eq!(unix_time(116_444_736_000_000_000), (0, 0));
        assert_eq!(unix_time(116_444_736_000_000_000 + 15_000_001), (1, 500_000_100));
        assert_eq!(unix_time(u64::MAX), (u32::MAX, 0));
    }

    #[test]
    fn opaque_data_is_padded_and_checked() {
        let mut out = Vec::new();
        out.opaque(b"abcde");
        assert_eq!(out.len(), 12);
        assert!(matches!(Args(&out).opaque(), Ok(b"abcde")));
        assert!(Args(&out[..11]).opaque().is_err());
        assert!(Args(&[0xff; 8]).opaque().is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn accents_match_however_they_are_encoded() {
        assert_eq!(compose("Caf\u{e9}"), compose("Cafe\u{301}"));
    }
}

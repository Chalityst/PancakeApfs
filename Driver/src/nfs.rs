//! Shows a volume to macOS through its built-in NFS client: NFS version 3 (RFC 1813).
//! Requests are untrusted, like the disk. Other people who use this computer can connect too, so every file handle
//! has a secret in it, and only the first program that asks gets the first handle: the mount itself.

use crate::volume::{Entry, File, Volume, MFT_REF_MASK, ROOT};
use crate::write::{windows_time, Writer};
use crate::{Error, Result};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

const NFS: u32 = 100_003;
const MOUNT: u32 = 100_005;
const MAX_READ: u32 = 1 << 20;
const MAX_WRITE: u32 = 1 << 20;
const MAX_REQUEST: usize = MAX_WRITE as usize + 4096;
const MAX_LISTING: usize = 1 << 17;
const CACHED_FILES: usize = 8192;
const CACHED_FOLDERS: usize = 64;
/// After this long without changes, the volume is marked as clean.
const QUIET: Duration = Duration::from_secs(2);

const OK: u32 = 0;
const NO_ENTRY: u32 = 2;
const IO: u32 = 5;
const NO_ACCESS: u32 = 13;
const EXISTS: u32 = 17;
const INVALID: u32 = 22;
const FULL: u32 = 28;
const NOT_EMPTY: u32 = 66;
const NOT_DIRECTORY: u32 = 20;
const IS_DIRECTORY: u32 = 21;
const READ_ONLY: u32 = 30;
const STALE: u32 = 70;
const BAD_HANDLE: u32 = 10001;
const NOT_SYNC: u32 = 10002;
const TOO_SMALL: u32 = 10005;
const NOT_SUPPORTED: u32 = 10004;

pub struct Server {
    // Changes have it to themselves, so nothing in here can be out of date.
    view: RwLock<View>,
    mounted: AtomicBool,
    /// How many more times to look whether the volume is still mounted. Set when a connection ends.
    looks: AtomicU32,
    /// The volume has been used, so it is or was mounted.
    used: AtomicBool,
    /// It was missing the last time.
    missing: AtomicBool,
    /// How the list of mounted volumes names this one, if the server should end once it is not there.
    share: Option<String>,
}

enum Store {
    Fixed(Volume),
    Changing(Box<Writer>),
}

struct View {
    store: Store,
    secret: [u8; 16],
    changed: Option<Instant>,
    uid: u32,
    gid: u32,
    free: Mutex<Option<u64>>,
    root: u64,
    files: Mutex<HashMap<u64, Arc<File>>>,
    folders: Mutex<HashMap<u64, Arc<Folder>>>,
}

struct Folder {
    parent: u64,
    entries: BTreeMap<String, Entry>,
    /// The names by how they compare in Windows.
    folded: HashMap<Vec<u16>, String>,
    /// The names in the order of a listing. The position of a file stays the same when others come and go.
    order: BTreeMap<u64, String>,
}

/// An NFS error code.
struct Status(u32);

impl From<Error> for Status {
    fn from(e: Error) -> Status {
        Status(match e {
            Error::NotFound => NO_ENTRY,
            Error::Unsupported(_) => NOT_SUPPORTED,
            Error::Refused("the volume is full") => FULL,
            Error::Refused("there is already something with this name") => EXISTS,
            Error::Refused("the folder is not empty") => NOT_EMPTY,
            Error::Refused("Windows does not allow this name" | "a folder cannot be moved into itself") => INVALID,
            Error::Refused("an earlier change failed") => IO,
            Error::Refused(_) => NO_ACCESS,
            _ => IO,
        })
    }
}

/// The request could not be decoded.
struct Garbage;

type Reply = std::result::Result<Vec<u8>, Garbage>;

impl Server {
    pub fn new(volume: Volume, uid: u32, gid: u32) -> Result<Server> {
        Server::with(Store::Fixed(volume), uid, gid)
    }

    pub fn new_writable(writer: Writer, uid: u32, gid: u32) -> Result<Server> {
        Server::with(Store::Changing(Box::new(writer)), uid, gid)
    }

    fn with(store: Store, uid: u32, gid: u32) -> Result<Server> {
        let mut secret = [0; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut secret)?;
        let (free, files, folders) = Default::default();
        let view = View { store, secret, changed: None, uid, gid, free, root: ROOT, files, folders };
        view.free()?;
        Ok(Server { view: RwLock::new(view), mounted: AtomicBool::new(false), looks: AtomicU32::new(0), used: AtomicBool::new(false), missing: AtomicBool::new(false), share: None })
    }

    /// Ends the server after an unmount, such as Eject in Finder, so that the disk is free for macOS again.
    pub fn end_after_unmount(&mut self, disk: &str) {
        self.share = Some(format!("localhost:/{disk} on "));
    }

    /// macOS does not say that it unmounts, but its connection ends. That has other reasons too, so this looks.
    fn is_gone(&self) -> bool {
        let Some(share) = &self.share else { return false };
        let looks = self.looks.load(Ordering::Relaxed);
        if looks == 0 {
            return false;
        }
        let list = std::process::Command::new("/sbin/mount").stdin(std::process::Stdio::null()).output();
        match list {
            Ok(list) if list.status.success() => {
                let there = String::from_utf8_lossy(&list.stdout).lines().any(|line| line.starts_with(share.as_str()));
                if there {
                    // A new connection may have ended meanwhile, and that counts from the start.
                    let _ = self.looks.compare_exchange(looks, looks - 1, Ordering::Relaxed, Ordering::Relaxed);
                }
                // macOS already uses the volume just before it is in the list, so look twice.
                let missing = !there && self.used.load(Ordering::Relaxed);
                self.missing.swap(missing, Ordering::Relaxed) && missing
            }
            _ => false,
        }
    }

    /// Marks the volume as clean when nothing has changed for a while, and before the process is stopped.
    fn keep(&self) {
        let mut round = 0u32;
        loop {
            std::thread::sleep(Duration::from_millis(100));
            round = round.wrapping_add(1);
            let stop = STOP.load(Ordering::Relaxed) || round % 10 == 0 && self.is_gone();
            let due = |view: &View| view.changed.map_or(false, |at| stop || at.elapsed() >= QUIET);
            if due(&self.view.read().unwrap_or_else(PoisonError::into_inner)) {
                self.settle();
            }
            if stop {
                std::process::exit(0);
            }
        }
    }

    fn settle(&self) {
        let mut view = self.view.write().unwrap_or_else(PoisonError::into_inner);
        if let (Some(_), Store::Changing(writer)) = (view.changed.take(), &mut view.store) {
            if let Err(e) = writer.settle() {
                eprintln!("the volume stays marked for checking: {e}");
            }
        }
    }

    /// Serves until the process ends. The listener must only be reachable from this computer.
    pub fn run(self, listener: TcpListener) -> io::Result<()> {
        let server = Arc::new(self);
        if matches!(server.view.read().unwrap_or_else(PoisonError::into_inner).store, Store::Changing(_)) {
            stop_gently();
            let server = server.clone();
            std::thread::Builder::new().spawn(move || server.keep())?;
        }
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
                server.looks.store(5, Ordering::Relaxed);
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
            0 => {}
            3 | 4 => self.settle(),
            1 => {
                if args.opaque().is_err() {
                    return Some(Err(Garbage));
                }
                if self.mounted.swap(true, Ordering::SeqCst) {
                    out.u32(NO_ACCESS);
                    return Some(Ok(out));
                }
                let view = self.view.read().unwrap_or_else(PoisonError::into_inner);
                out.u32(OK);
                view.handle(&mut out, view.root);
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
        if procedure != 0 {
            self.used.store(true, Ordering::Relaxed);
        }
        if matches!(procedure, 2 | 7..=15 | 21) {
            return Some(self.view.write().unwrap_or_else(PoisonError::into_inner).change(procedure, args));
        }
        let view = self.view.read().unwrap_or_else(PoisonError::into_inner);
        Some(match procedure {
            0 => Ok(Vec::new()),
            1 => view.get_attributes(args),
            3 => view.lookup(args),
            4 => view.access(args),
            5 => Ok(failure(NOT_SUPPORTED, 1)), // READLINK
            6 => view.read(args),
            16 => view.read_directory(args, false),
            17 => view.read_directory(args, true),
            18 => view.fs_stat(args),
            19 => view.fs_info(args),
            20 => view.path_conf(args),
            _ => return None,
        })
    }
}

type Answer = std::result::Result<Vec<u8>, Status>;

// Changes
impl View {
    fn change(&mut self, procedure: u32, args: &mut Args) -> Reply {
        // How many "not included" marks follow an error: before-and-after data is two for each folder.
        let flags = match procedure {
            14 => 4, // RENAME
            15 => 3, // LINK
            _ => 2,
        };
        if matches!(self.store, Store::Fixed(_)) {
            return Ok(failure(READ_ONLY, flags));
        }
        let answer = match procedure {
            2 => self.set_attributes(args)?,
            7 => self.write(args)?,
            8 => self.create(args, false)?,
            9 => self.create(args, true)?,
            12 => self.remove(args, false)?,
            13 => self.remove(args, true)?,
            14 => self.rename(args)?,
            21 => self.commit(args)?,
            _ => Err(Status(NOT_SUPPORTED)), // links and special files
        };
        Ok(answer.unwrap_or_else(|Status(code)| failure(code, flags)))
    }

    /// Everything that changes the volume goes through here.
    fn writer(&mut self) -> std::result::Result<&mut Writer, Status> {
        self.changed = Some(Instant::now());
        *self.free.get_mut().unwrap_or_else(PoisonError::into_inner) = None;
        match &mut self.store {
            Store::Changing(writer) => Ok(writer),
            Store::Fixed(_) => Err(Status(READ_ONLY)),
        }
    }

    fn forget(&mut self, reference: u64) {
        let files = self.files.get_mut().unwrap_or_else(PoisonError::into_inner);
        files.remove(&reference);
        if reference & MFT_REF_MASK == ROOT {
            files.retain(|other, _| other & MFT_REF_MASK != ROOT);
        }
    }

    /// Updates what is remembered about a folder. If that is not possible it is read again later.
    fn update_folder(&mut self, reference: u64, gone: Option<&str>, new: Option<Entry>) {
        self.forget(reference);
        let folders = self.folders.get_mut().unwrap_or_else(PoisonError::into_inner);
        if reference & MFT_REF_MASK == ROOT {
            folders.retain(|other, _| *other == reference || other & MFT_REF_MASK != ROOT);
        }
        let Some(mut folder) = folders.remove(&reference) else { return };
        let Some(known) = Arc::get_mut(&mut folder) else { return };
        let volume = match &self.store {
            Store::Fixed(volume) => volume,
            Store::Changing(writer) => writer.volume(),
        };
        gone.map(|name| known.remove(volume, name));
        new.map(|entry| known.add(volume, entry));
        folders.insert(reference, folder);
    }

    /// The before-and-after data of a file or folder. Only "after" is included.
    fn after(&self, out: &mut Vec<u8>, reference: u64) {
        out.u32(0);
        self.optional_attributes(out, reference);
    }

    fn apply(&mut self, reference: u64, new: &NewAttributes) -> std::result::Result<(), Status> {
        if let Some(size) = new.size {
            let file = self.file(reference)?;
            if file.is_directory {
                return Err(Status(IS_DIRECTORY));
            }
            if file.size() != size {
                self.writer()?.resize(reference, size)?;
                self.forget(reference);
            }
        }
        // Dates of the root folder are not worth an error. Owners and permissions are Windows' own.
        if (new.modified.is_some() || new.accessed.is_some()) && reference & MFT_REF_MASK != ROOT {
            self.writer()?.set_times(reference, new.modified, new.accessed)?;
            self.forget(reference);
        }
        Ok(())
    }

    fn set_attributes(&mut self, args: &mut Args) -> std::result::Result<Answer, Garbage> {
        let handle = self.reference(args)?;
        let new = args.new_attributes()?;
        let guard = if args.u32()? != 0 { Some((args.u32()?, args.u32()?)) } else { None };
        let run = || {
            let reference = handle?;
            let changed = unix_time(self.file(reference).map_err(|_| Status(STALE))?.changed);
            if guard.map_or(false, |guard| guard != changed) {
                return Err(Status(NOT_SYNC));
            }
            self.apply(reference, &new)?;
            let mut out = Vec::new();
            out.u32(OK);
            self.after(&mut out, reference);
            Ok(out)
        };
        Ok(run())
    }

    fn write(&mut self, args: &mut Args) -> std::result::Result<Answer, Garbage> {
        let handle = self.reference(args)?;
        let at = args.u64()?;
        let count = args.u32()?;
        let stable = args.u32()?;
        let data = args.opaque()?;
        if count as usize != data.len() {
            return Err(Garbage);
        }
        let run = || {
            let reference = handle?;
            if self.file(reference).map_err(|_| Status(STALE))?.is_directory {
                return Err(Status(IS_DIRECTORY));
            }
            let result = self.writer()?.write(reference, at, data);
            self.forget(reference);
            result?;
            if stable != 0 {
                self.volume().device.sync()?;
            }
            let mut out = Vec::new();
            out.u32(OK);
            self.after(&mut out, reference);
            out.u32(count);
            out.u32(if stable != 0 { 2 } else { 0 });
            out.extend(&self.start_mark());
            Ok(out)
        };
        Ok(run())
    }

    /// A number that is different each time the server starts, so that macOS sends lost data again.
    fn start_mark(&self) -> [u8; 8] {
        std::process::id().to_be_bytes().repeat(2).try_into().unwrap()
    }

    fn commit(&mut self, args: &mut Args) -> std::result::Result<Answer, Garbage> {
        let handle = self.reference(args)?;
        args.u64()?;
        args.u32()?;
        let run = || {
            let reference = handle?;
            self.volume().device.sync()?;
            let mut out = Vec::new();
            out.u32(OK);
            self.after(&mut out, reference);
            out.extend(&self.start_mark());
            Ok(out)
        };
        Ok(run())
    }

    fn create(&mut self, args: &mut Args, is_directory: bool) -> std::result::Result<Answer, Garbage> {
        let handle = self.reference(args)?;
        let name = args.opaque()?;
        let how = if is_directory { 1 } else { args.u32()? };
        let new = match how {
            0 | 1 => args.new_attributes()?,
            2 => args.u64().map(|_| NewAttributes::default())?,
            _ => return Err(Garbage),
        };
        let run = || {
            let directory = handle?;
            let name = compose(std::str::from_utf8(name).map_err(|_| Status(INVALID))?);
            let found = self.folder(directory)?.find(self.volume(), &name).map(|e| (e.reference, e.is_directory));
            let reference = match found {
                Some((reference, false)) if how == 0 => reference,
                Some(_) => return Err(Status(EXISTS)),
                None => {
                    let reference = self.writer()?.create(directory, &name, is_directory)?;
                    self.forget(reference);
                    self.update_folder(directory, None, Some(Entry { name, reference, is_directory }));
                    reference
                }
            };
            self.apply(reference, &new)?;
            let mut out = Vec::new();
            out.u32(OK);
            out.u32(1);
            self.handle(&mut out, reference);
            self.optional_attributes(&mut out, reference);
            self.after(&mut out, directory);
            Ok(out)
        };
        Ok(run())
    }

    /// The name as it is on the disk, and what it stands for.
    fn known(&self, directory: u64, name: &[u8]) -> std::result::Result<Entry, Status> {
        let name = std::str::from_utf8(name).map_err(|_| Status(NO_ENTRY))?;
        self.folder(directory)?.find(self.volume(), name).cloned().ok_or(Status(NO_ENTRY))
    }

    fn remove(&mut self, args: &mut Args, is_directory: bool) -> std::result::Result<Answer, Garbage> {
        let handle = self.reference(args)?;
        let name = args.opaque()?;
        let run = || {
            let directory = handle?;
            let entry = self.known(directory, name)?;
            if entry.is_directory != is_directory {
                return Err(Status(if is_directory { NOT_DIRECTORY } else { IS_DIRECTORY }));
            }
            self.writer()?.delete(directory, &entry.name)?;
            self.gone(&entry);
            self.update_folder(directory, Some(&entry.name), None);
            let mut out = Vec::new();
            out.u32(OK);
            self.after(&mut out, directory);
            Ok(out)
        };
        Ok(run())
    }

    /// Forgets something that was deleted or moved.
    fn gone(&mut self, entry: &Entry) {
        self.forget(entry.reference);
        self.folders.get_mut().unwrap_or_else(PoisonError::into_inner).remove(&entry.reference);
    }

    fn rename(&mut self, args: &mut Args) -> std::result::Result<Answer, Garbage> {
        let from = self.reference(args)?;
        let name = args.opaque()?;
        let to = self.reference(args)?;
        let new = args.opaque()?;
        let run = || {
            let (from, to) = (from?, to?);
            let entry = self.known(from, name)?;
            let new = compose(std::str::from_utf8(new).map_err(|_| Status(INVALID))?);
            let replaced = self.folder(to)?.find(self.volume(), &new).cloned();
            let result = self.writer()?.rename(from, &entry.name, to, &new);
            // Even a failed rename may have removed what was there.
            replaced.iter().for_each(|other| self.gone(other));
            self.gone(&entry);
            if from == to && result.is_ok() && replaced.is_none() {
                self.update_folder(from, Some(&entry.name), Some(Entry { name: new, ..entry }));
            } else {
                for folder in [from, to] {
                    self.gone(&Entry { name: String::new(), reference: folder, is_directory: true });
                }
            }
            result?;
            let mut out = Vec::new();
            out.u32(OK);
            self.after(&mut out, from);
            self.after(&mut out, to);
            Ok(out)
        };
        Ok(run())
    }
}

// Reading
impl View {
    fn volume(&self) -> &Volume {
        match &self.store {
            Store::Fixed(volume) => volume,
            Store::Changing(writer) => writer.volume(),
        }
    }

    fn is_writable(&self) -> bool {
        matches!(self.store, Store::Changing(_))
    }

    fn free(&self) -> Result<u64> {
        let mut free = lock(&self.free);
        if free.is_none() {
            *free = Some(self.volume().free()?);
        }
        Ok(free.unwrap_or(0))
    }

    fn handle(&self, out: &mut Vec<u8>, reference: u64) {
        out.opaque(&[&reference.to_be_bytes()[..], &self.secret].concat());
    }

    /// Reads a handle. The outer error is for a request that makes no sense, the inner one for a bad handle.
    fn reference(&self, args: &mut Args) -> std::result::Result<std::result::Result<u64, Status>, Garbage> {
        let data = args.opaque()?;
        // Compares everything, so that the time it takes says nothing about the secret.
        let right = data.len() == 24 && data[8..].iter().zip(&self.secret).fold(0, |all, (a, b)| all | (a ^ b)) == 0;
        Ok(if right { Ok(u64::from_be_bytes(data[..8].try_into().unwrap())) } else { Err(Status(BAD_HANDLE)) })
    }

    fn file(&self, reference: u64) -> std::result::Result<Arc<File>, Status> {
        if let Some(file) = lock(&self.files).get(&reference) {
            return Ok(file.clone());
        }
        let file = Arc::new(self.volume().file(reference)?);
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
        let mut entries = self.volume().list(&file)?;
        // Names that no program could open.
        entries.retain(|e| !matches!(e.name.as_str(), "" | "." | "..") && !e.name.contains(['/', '\0']));
        let (entries_by_name, folded, order) = Default::default();
        let mut folder = Folder { parent: self.volume().parent(&file)?, entries: entries_by_name, folded, order };
        entries.into_iter().for_each(|entry| folder.add(self.volume(), entry));
        let folder = Arc::new(folder);
        remember(&self.folders, CACHED_FOLDERS, reference, &folder);
        Ok(folder)
    }

    fn attributes(&self, out: &mut Vec<u8>, reference: u64, file: &File) {
        let size = if file.is_directory { 4096 } else { file.size() };
        out.u32(if file.is_directory { 2 } else { 1 });
        let is_read_only = match &self.store {
            Store::Fixed(_) => true,
            Store::Changing(writer) => !file.is_directory && writer.is_read_only(file).unwrap_or(true),
        };
        out.u32(if is_read_only { 0o555 } else { 0o755 });
        out.u32(1);
        out.u32(self.uid);
        out.u32(self.gid);
        out.u64(size);
        out.u64(size);
        out.u64(0); // device numbers
        out.u64(self.volume().serial);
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
        let handle = self.reference(args)?;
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
        let handle = self.reference(args)?;
        let name = args.opaque()?;
        let find = || {
            let directory = handle?;
            let folder = self.folder(directory)?;
            let name = std::str::from_utf8(name).map_err(|_| Status(NO_ENTRY))?;
            let found = match name {
                "." => directory,
                ".." => folder.parent,
                _ => folder.find(self.volume(), name).ok_or(Status(NO_ENTRY))?.reference,
            };
            let file = self.file(found)?;
            let mut out = Vec::new();
            out.u32(OK);
            self.handle(&mut out, found);
            out.u32(1);
            self.attributes(&mut out, found, &file);
            self.optional_attributes(&mut out, directory);
            Ok(out)
        };
        Ok(find().unwrap_or_else(|Status(code)| failure(code, 1)))
    }

    fn access(&self, args: &mut Args) -> Reply {
        let handle = self.reference(args)?;
        let wanted = args.u32()?;
        self.with_attributes(handle, |out| {
            // Read, look up and execute, or everything.
            out.u32(wanted & if self.is_writable() { 0x3f } else { 0x23 })
        })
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
        let handle = self.reference(args)?;
        let at = args.u64()?;
        let count = args.u32()?.min(MAX_READ);
        let read = || {
            let reference = handle?;
            let file = self.file(reference)?;
            if file.is_directory {
                return Err(Status(IS_DIRECTORY));
            }
            let data = self.volume().read_file(&file, at, count as usize)?;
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
        let handle = self.reference(args)?;
        let cookie = args.u64()?;
        args.u64()?; // verifier: positions stay valid when the folder changes
        let names_limit = args.u32()? as usize;
        let limit = if plus { args.u32()? as usize } else { names_limit }.min(MAX_LISTING);
        let list = || {
            let directory = handle?;
            let folder = self.folder(directory)?;
            let mut out = Vec::new();
            out.u32(OK);
            self.optional_attributes(&mut out, directory);
            out.u64(0);
            let (mut names, mut any) = (0, false);
            let special = [(1, ".", directory), (2, "..", folder.parent)];
            let files = folder.order.range(cookie.saturating_add(1)..).filter_map(|(position, name)| {
                Some((*position, name.as_str(), folder.entries.get(name)?.reference))
            });
            for (position, name, reference) in special.into_iter().filter(|s| s.0 > cookie).chain(files) {
                let mut one = Vec::new();
                one.u32(1);
                one.u64(self.id(reference));
                one.opaque(name.as_bytes());
                one.u64(position);
                names += one.len();
                if plus {
                    self.optional_attributes(&mut one, reference);
                    one.u32(1);
                    self.handle(&mut one, reference);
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
        let handle = self.reference(args)?;
        let free = self.free().unwrap_or(0);
        self.with_attributes(handle, |out| {
            [self.volume().size(), free, free, 0, 0, 0].iter().for_each(|n| out.u64(*n));
            out.u32(if self.is_writable() { 0 } else { u32::MAX }); // how long this stays right
        })
    }

    fn fs_info(&self, args: &mut Args) -> Reply {
        let handle = self.reference(args)?;
        self.with_attributes(handle, |out| {
            // Largest, preferred and multiple sizes for reading, then writing, then listing.
            [MAX_READ, 1 << 17, 4096, MAX_WRITE, MAX_WRITE, 4096, 1 << 15].iter().for_each(|n| out.u32(*n));
            out.u64(i64::MAX as u64);
            out.u32(0);
            out.u32(100); // times are in steps of 100 ns
            out.u32(0x18); // the same limits everywhere, and dates can be set
        })
    }

    fn path_conf(&self, args: &mut Args) -> Reply {
        let handle = self.reference(args)?;
        // Links, name length, long names are errors, chown is restricted, ignores case, keeps case.
        self.with_attributes(handle, |out| [1024, 255, 1, 1, 1, 1].iter().for_each(|n| out.u32(*n)))
    }
}

impl Folder {
    /// An exact match wins over one that ignores case and the way accents are encoded.
    fn find(&self, volume: &Volume, name: &str) -> Option<&Entry> {
        self.entries.get(name).or_else(|| self.entries.get(self.folded.get(&volume.fold(&compose(name)))?))
    }

    fn add(&mut self, volume: &Volume, entry: Entry) {
        // A file can have up to 1024 names. The first three positions are for "." and "..".
        let mut position = 3 + ((entry.reference & MFT_REF_MASK) << 10);
        while self.order.contains_key(&position) {
            position += 1;
        }
        self.order.insert(position, entry.name.clone());
        self.folded.entry(volume.fold(&compose(&entry.name))).or_insert_with(|| entry.name.clone());
        self.entries.insert(entry.name.clone(), entry);
    }

    fn remove(&mut self, volume: &Volume, name: &str) {
        let Some(entry) = self.entries.remove(name) else { return };
        let first = 3 + ((entry.reference & MFT_REF_MASK) << 10);
        let position = self.order.range(first..).find(|(_, other)| *other == name).map(|(at, _)| *at);
        position.map(|at| self.order.remove(&at));
        let folded = volume.fold(&compose(name));
        if self.folded.get(&folded).map_or(false, |other| other == name) {
            self.folded.remove(&folded);
        }
    }
}

/// What a request wants to change. Permissions and owners are left out.
#[derive(Default)]
struct NewAttributes {
    size: Option<u64>,
    accessed: Option<u64>,
    modified: Option<u64>,
}

static STOP: AtomicBool = AtomicBool::new(false);

/// Lets the server finish its work when it is asked to stop.
#[cfg(unix)]
fn stop_gently() {
    extern "C" fn stop(_: i32) {
        STOP.store(true, Ordering::Relaxed);
    }
    extern "C" {
        fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
    }
    for number in [1, 2, 15] {
        // SAFETY: the handler only sets a flag.
        unsafe { signal(number, stop) };
    }
}
#[cfg(not(unix))]
fn stop_gently() {}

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

fn from_unix(seconds: u32, nanoseconds: u32) -> u64 {
    (seconds as u64 + 11_644_473_600) * 10_000_000 + nanoseconds as u64 / 100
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
    fn new_attributes(&mut self) -> std::result::Result<NewAttributes, Garbage> {
        for _ in 0..3 {
            // Permissions, owner and group
            if self.u32()? != 0 {
                self.u32()?;
            }
        }
        let size = if self.u32()? != 0 { Some(self.u64()?) } else { None };
        let mut time = || {
            Ok(match self.u32()? {
                0 => None,
                1 => Some(windows_time()),
                _ => Some(from_unix(self.u32()?, self.u32()?)),
            })
        };
        Ok(NewAttributes { size, accessed: time()?, modified: time()? })
    }
}

trait Put {
    fn u32(&mut self, n: u32);
    fn u64(&mut self, n: u64);
    fn opaque(&mut self, data: &[u8]);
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

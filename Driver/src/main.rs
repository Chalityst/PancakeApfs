use pancake_ntfs::device::Device;
use pancake_ntfs::nfs;
use pancake_ntfs::volume::{File, Volume, ROOT};
use pancake_ntfs::write::Writer;
use pancake_ntfs::Error;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

type Outcome = Result<(), Box<dyn std::error::Error>>;
const USAGE: &str = "usage: pancake-ntfs info|ls|cat|extract|serve IMAGE[@OFFSET] [PATH | OUTPUT_FOLDER | UID:GID [write]]\n       pancake-ntfs write IMAGE[@OFFSET] PATH POSITION < DATA\n       pancake-ntfs edit IMAGE[@OFFSET] < COMMANDS   (lines: create PATH | folder PATH | delete PATH | rename OLD|NEW | resize SIZE PATH)";
const STEP: usize = 1 << 20;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: &[String]) -> Outcome {
    let (command, image) = match args {
        [command, image, ..] => (command.as_str(), image.as_str()),
        _ => return Err(USAGE.into()),
    };
    let extra = args.get(2).map(String::as_str);
    let (image_path, offset) = match image.rsplit_once('@') {
        Some((path, offset)) => (path, offset.parse()?),
        None => (image, 0),
    };
    let volume = Volume::open(Device::open(image_path, offset)?)?;
    match (command, extra) {
        ("info", _) => {
            let i = volume.info()?;
            println!("label: {}\nversion: {}.{}\nsize: {}\ndirty: {}\nhibernated: {}",
                i.label, i.version.0, i.version.1, i.size, i.dirty, i.hibernated);
        }
        ("ls", path) => {
            for e in volume.list(&volume.find(path.unwrap_or(""))?)? {
                println!("{}{}", e.name, if e.is_directory { "/" } else { "" });
            }
        }
        ("cat", Some(path)) => copy(&volume, &volume.find(path)?, &mut std::io::stdout().lock())?,
        ("extract", Some(out)) => {
            std::fs::create_dir(out)?;
            let failed = extract(&volume, &volume.file(ROOT)?, Path::new(out), 0)?;
            if failed > 0 {
                return Err(format!("{failed} items could not be read").into());
            }
        }
        ("serve", owner) => {
            let (uid, gid) = owner.unwrap_or("0:0").split_once(':').ok_or(USAGE)?;
            let server = if args.get(3).map_or(false, |mode| mode == "write") {
                drop(volume);
                let writer = Writer::open(Device::open_for_writing(image_path, offset)?)?;
                let mut server = nfs::Server::new_writable(writer, uid.parse()?, gid.parse()?)?;
                if let Some(disk) = image_path.strip_prefix("/dev/r") {
                    server.end_after_unmount(disk);
                }
                server
            } else {
                nfs::Server::new(volume, uid.parse()?, gid.parse()?)?
            };
            let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))?;
            become_user(uid.parse()?, gid.parse()?)?;
            println!("port {}", listener.local_addr()?.port());
            std::io::stdout().flush()?;
            server.run(listener)?;
        }
        ("write", Some(path)) => {
            drop(volume);
            let at = args.get(3).ok_or(USAGE)?.parse()?;
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut std::io::stdin().lock(), &mut data)?;
            let mut writer = Writer::open(Device::open_for_writing(image_path, offset)?)?;
            let reference = writer.volume().find_reference(path)?;
            writer.write(reference, at, &data)?;
            writer.finish()?;
        }
        ("edit", None) => {
            drop(volume);
            let mut writer = Writer::open(Device::open_for_writing(image_path, offset)?)?;
            for line in std::io::stdin().lines() {
                let line = line?;
                edit(&mut writer, &line).map_err(|e| format!("{line}: {e}"))?;
            }
            writer.finish()?;
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn edit(writer: &mut Writer, line: &str) -> Outcome {
    let (command, path) = line.split_once(' ').ok_or(USAGE)?;
    if command == "resize" {
        let (size, path) = path.split_once(' ').ok_or(USAGE)?;
        let reference = writer.volume().find_reference(path)?;
        return Ok(writer.resize(reference, size.parse()?)?);
    }
    let split = |path: &str| -> Result<(u64, String), Error> {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        Ok((writer.volume().find_reference(folder)?, name.to_owned()))
    };
    if command == "rename" {
        let (old, new) = path.split_once('|').ok_or(USAGE)?;
        let ((from, name), (to, new)) = (split(old)?, split(new)?);
        return Ok(writer.rename(from, &name, to, &new)?);
    }
    let (folder, name) = split(path)?;
    let name = name.as_str();
    match command {
        "create" => writer.create(folder, name, false).map(drop)?,
        "folder" => writer.create(folder, name, true).map(drop)?,
        "delete" => writer.delete(folder, name)?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

/// Opening a disk needs root, but nothing after that does.
#[cfg(unix)]
fn become_user(uid: u32, gid: u32) -> std::io::Result<()> {
    use std::ffi::c_int;
    extern "C" {
        fn geteuid() -> u32;
        fn setgroups(count: c_int, groups: *const u32) -> c_int;
        fn setgid(gid: u32) -> c_int;
        fn setuid(uid: u32) -> c_int;
    }
    // Safe: these take plain numbers, and one pointer to a number that outlives the call.
    let failed = unsafe { geteuid() == 0 && (setgroups(1, &gid) != 0 || setgid(gid) != 0 || setuid(uid) != 0) };
    if failed { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}
#[cfg(not(unix))]
fn become_user(_: u32, _: u32) -> std::io::Result<()> {
    Ok(())
}

fn copy(volume: &Volume, file: &File, out: &mut impl Write) -> Outcome {
    let mut at = 0;
    loop {
        let data = volume.read_file(file, at, STEP)?;
        if data.is_empty() {
            return Ok(());
        }
        out.write_all(&data)?;
        at += data.len() as u64;
    }
}

fn extract(volume: &Volume, directory: &File, out: &Path, depth: usize) -> Result<usize, Box<dyn std::error::Error>> {
    if depth > 200 {
        return Err(Error::Corrupt("folders are nested too deeply").into());
    }
    let mut failed = 0;
    for entry in volume.list(directory)? {
        if entry.name == "System Volume Information" || entry.name == "$RECYCLE.BIN" {
            continue;
        }
        let one = || -> Result<usize, Box<dyn std::error::Error>> {
            // The name comes from the disk, so it must not lead outside `out`.
            if entry.name == "." || entry.name == ".." || entry.name.contains(['/', '\\', ':', '\0']) {
                return Err("unsafe name".into());
            }
            let target = out.join(&entry.name);
            let file = volume.file(entry.reference)?;
            if file.reparse_tag.is_some() {
                return Err("links are not supported yet".into());
            }
            if file.is_directory {
                std::fs::create_dir(&target)?;
                return extract(volume, &file, &target, depth + 1);
            }
            copy(volume, &file, &mut std::fs::File::create_new(&target)?)?;
            Ok(0)
        };
        failed += one().unwrap_or_else(|e| {
            eprintln!("{}: {e}", out.join(&entry.name).display());
            1
        });
    }
    Ok(failed)
}

//! Changes a generated image and checks every file afterwards. Needs python3.

use pancake_ntfs::device::Device;
use pancake_ntfs::volume::{Volume, ROOT};
use pancake_ntfs::write::Writer;
use pancake_ntfs::Error;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

type Files = BTreeMap<String, Vec<u8>>;

struct Image(PathBuf);

impl Drop for Image {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Image {
    fn new(name: &str) -> Image {
        static ORIGINAL: OnceLock<Vec<u8>> = OnceLock::new();
        let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
        let original = ORIGINAL.get_or_init(|| {
            let (image, sums) = (folder.join("original.img"), folder.join("original.sums"));
            make(&image, &sums, 4096);
            std::fs::read(image).unwrap()
        });
        let path = folder.join(format!("{name}.img"));
        std::fs::write(&path, original).unwrap();
        Image(path)
    }
    fn with_clusters(name: &str, size: u32) -> Image {
        let image = Image(PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.img")));
        make(&image.0, &image.0.with_extension("sums"), size);
        image
    }
    /// Changes the image directly. `at` finds the place.
    fn patch(&self, at: impl FnOnce(&[u8]) -> usize, data: &[u8]) {
        let mut raw = std::fs::read(&self.0).unwrap();
        let at = at(&raw);
        raw[at..at + data.len()].copy_from_slice(data);
        std::fs::write(&self.0, raw).unwrap();
    }
    fn number(&self, name: &str) -> usize {
        (self.volume().find_reference(name).unwrap() & 0xffff_ffff) as usize
    }
    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
    fn volume(&self) -> Volume {
        Volume::open(Device::open(self.path(), 0).unwrap()).unwrap()
    }
    fn writer(&self) -> Result<Writer, Error> {
        Writer::open(Device::open_for_writing(self.path(), 0)?)
    }
    fn files(&self) -> Files {
        fn walk(volume: &Volume, reference: u64, path: &str, files: &mut Files) {
            for entry in volume.list(&volume.file(reference).unwrap()).unwrap() {
                let path = format!("{path}{}", entry.name);
                if entry.is_directory {
                    walk(volume, entry.reference, &format!("{path}/"), files);
                } else {
                    let file = volume.file(entry.reference).unwrap();
                    files.insert(path, volume.read_file(&file, 0, file.size() as usize).unwrap());
                }
            }
        }
        let mut files = Files::new();
        walk(&self.volume(), ROOT, "", &mut files);
        files
    }
    fn refused(&self) -> bool {
        let before = std::fs::read(&self.0).unwrap();
        let refused = matches!(self.writer(), Err(Error::Refused(_)));
        assert!(before == std::fs::read(&self.0).unwrap());
        refused
    }
}

fn make(image: &Path, sums: &Path, cluster: u32) {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-real/make-image.py");
    let mut python = std::process::Command::new("python3");
    assert!(python.arg(script).arg(image).arg(sums).arg(cluster.to_string()).status().unwrap().success());
}

fn number_at(raw: &[u8], at: usize, length: usize) -> usize {
    raw[at..at + length].iter().rev().fold(0, |n, b| n << 8 | *b as usize)
}

fn cluster(raw: &[u8]) -> usize {
    512 * raw[13] as usize
}

fn record(raw: &[u8], number: usize) -> usize {
    number_at(raw, 48, 8) * cluster(raw) + number * 1024
}

/// Where an attribute of a record starts.
fn attribute(raw: &[u8], number: usize, kind: usize) -> usize {
    let mut at = record(raw, number) + 56;
    while number_at(raw, at, 4) != kind {
        at += number_at(raw, at + 4, 4);
    }
    at
}

fn journal(raw: &[u8]) -> usize {
    (0..raw.len()).step_by(512).find(|at| raw[*at..].starts_with(b"RSTR")).unwrap()
}

struct Random(u64);
impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }
}

#[test]
fn random_changes_reach_only_the_right_file() {
    let image = Image::new("random");
    let mut model = image.files();
    assert_eq!(model.len(), 3010);
    let mut random = Random(42);
    let names = ["small.txt", "large.bin", "pieces", "reserved", "a/b/c/deep.txt", "many/file with a long name 7.txt"];
    for _ in 0..3 {
        let mut writer = image.writer().unwrap();
        for _ in 0..60 {
            let name = names[random.below(names.len())];
            let want = model.get_mut(name).unwrap();
            let at = random.below(want.len() + 1);
            let length = random.below((want.len() - at).min(200_000) + 1);
            let data: Vec<u8> = (0..length).map(|_| random.below(256) as u8).collect();
            let reference = writer.volume().find_reference(name).unwrap();
            writer.write(reference, at as u64, &data).unwrap();
            want[at..at + length].copy_from_slice(&data);
        }
        writer.finish().unwrap();
        assert!(!image.volume().info().unwrap().dirty);
        assert!(image.files() == model);
    }
}

#[test]
fn files_grow() {
    let image = Image::new("grow");
    let mut model = image.files();
    let mut random = Random(9);
    let free = image.volume().free().unwrap();
    let names = ["empty", "small.txt", "large.bin", "pieces", "reserved", "a/b/c/deep.txt", "many/file with a long name 2999.txt"];
    for round in 0..4 {
        let mut writer = image.writer().unwrap();
        for _ in 0..40 {
            let name = names[random.below(names.len())];
            let want = model.get_mut(name).unwrap();
            // Sometimes a few bytes, sometimes many, sometimes past the end.
            let at = want.len().saturating_sub(random.below(300)) + random.below(3) * random.below(9000);
            let limit = [40, 700, 60_000][random.below(3)];
            let data: Vec<u8> = (0..random.below(limit) + 1).map(|_| random.below(256) as u8).collect();
            let reference = writer.volume().find_reference(name).unwrap();
            writer.write(reference, at as u64, &data).unwrap_or_else(|e| panic!("{round} {name}: {e}"));
            want.resize(want.len().max(at + data.len()), 0);
            want[at..at + data.len()].copy_from_slice(&data);
        }
        writer.finish().unwrap();
        assert!(!image.volume().info().unwrap().dirty);
        assert!(image.files() == model);
        check_space(&image);
    }
    assert!(image.volume().free().unwrap() < free);
}

#[test]
fn a_full_volume_is_refused_and_unchanged() {
    let image = Image::new("full");
    let before = std::fs::read(&image.0).unwrap();
    let free = image.volume().free().unwrap();
    let mut writer = image.writer().unwrap();
    let reference = writer.volume().find_reference("empty").unwrap();
    assert!(matches!(writer.grow(reference, free + 4096), Err(Error::Refused(_))));
    assert!(writer.grow(reference, u64::MAX).is_err());
    writer.finish().unwrap();
    assert!(before == std::fs::read(&image.0).unwrap());
    // Everything that is free can be used.
    let mut writer = image.writer().unwrap();
    writer.grow(reference, free).unwrap();
    writer.finish().unwrap();
    assert_eq!(image.volume().free().unwrap(), 0);
    check_space(&image);
}

/// Runs a separate check of the whole image: every cluster has one owner and is marked as used.
fn check_space(image: &Image) {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-real/check-image.py");
    assert!(std::process::Command::new("python3").arg(script).arg(&image.0).status().unwrap().success());
}

#[test]
fn skipped_space_reads_as_zeros() {
    let image = Image::new("skipped");
    let mut want = image.files().remove("reserved").unwrap();
    let mut writer = image.writer().unwrap();
    let reference = writer.volume().find_reference("reserved").unwrap();
    writer.write(reference, 70_000, b"far away").unwrap();
    writer.finish().unwrap();
    want[70_000..70_008].copy_from_slice(b"far away");
    assert!(image.files()["reserved"] == want);
}

#[test]
fn interrupted_change_leaves_the_volume_marked() {
    let image = Image::new("interrupted");
    let mut writer = image.writer().unwrap();
    let reference = writer.volume().find_reference("small.txt").unwrap();
    writer.write(reference, 0, b"S").unwrap();
    drop(writer); // as if the program had been stopped
    assert!(image.volume().info().unwrap().dirty);
    assert!(image.refused());
}

#[test]
fn unsafe_volumes_are_refused() {
    // The journal still has work in it, according to its newer copy.
    let image = Image::new("journal");
    let mut raw = std::fs::read(&image.0).unwrap();
    let first = (0..raw.len()).step_by(512).find(|at| raw[*at..].starts_with(b"RSTR")).unwrap();
    raw[first + 4096 + 48 + 12..][..2].copy_from_slice(&[0, 0]);
    std::fs::write(&image.0, &raw).unwrap();
    assert!(image.refused());

    // The two copies of the first records differ.
    let image = Image::new("mirror");
    let boot = std::fs::read(&image.0).unwrap();
    let mirror = u64::from_le_bytes(boot[56..64].try_into().unwrap()) as usize * 4096;
    let mut raw = boot;
    raw[mirror + 100] ^= 1;
    std::fs::write(&image.0, &raw).unwrap();
    assert!(image.refused());

    // Another program is using the image.
    let image = Image::new("busy");
    let writer = image.writer().unwrap();
    assert!(image.writer().is_err());
    drop(writer);

    // Or this one is being read.
    let volume = image.volume();
    assert!(image.writer().is_err());
    drop(volume);
    assert!(image.writer().is_ok());

    // Windows still has changes in memory (Fast Startup).
    let image = Image::new("version2");
    for copy in [0, 4096] {
        image.patch(|raw| journal(raw) + copy + 26, &[0, 0, 2, 0]);
    }
    assert!(image.refused());
    // Only the first copy of the journal's state was wiped, and the second says that there is work left.
    let image = Image::new("wiped");
    image.patch(|raw| journal(raw) + 4096 + 48 + 12, &[0, 0]);
    image.patch(journal, &[0xff; 4096]);
    assert!(image.refused());

    // Windows wants to check, resize, upgrade or repair something first.
    let image = Image::new("flags");
    for flag in [0x0001u16, 0x0002, 0x0004, 0x0010, 0x0020, 0x4000, 0x8000] {
        image.patch(|raw| attribute(raw, 3, 0x70) + 24 + 10, &flag.to_le_bytes());
        assert!(image.refused(), "{flag:x}");
    }

    // The file table's own space is marked as free.
    let image = Image::new("free");
    let table = |raw: &[u8]| number_at(raw, 48, 8);
    image.patch(|raw| {
        let runs = attribute(raw, 6, 0x80) + 64; // one run: 0x44, four bytes each
        number_at(raw, runs + 5, 4) * cluster(raw) + table(raw).div_ceil(8)
    }, &[0]);
    assert!(image.refused());

    #[cfg(unix)]
    assert!(matches!(Device::open_for_writing("/dev/null", 0), Err(Error::Refused(_))));
}

#[test]
fn closing_an_image_frees_it_at_once() {
    // A program that is just being started holds copies of all open files for a moment.
    let image = Image::new("closing");
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = std::process::Command::new("true").current_dir("/").status();
                }
            });
        }
        let failed = (0..1000).filter(|_| image.writer().is_err()).count();
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(failed, 0);
    });
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

fn create(writer: &mut Writer, path: &str, is_folder: bool) -> Result<u64, Error> {
    let (folder, name) = split(path);
    let folder = writer.volume().find_reference(folder)?;
    writer.create(folder, name, is_folder)
}

fn delete(writer: &mut Writer, path: &str) -> Result<(), Error> {
    let (folder, name) = split(path);
    let folder = writer.volume().find_reference(folder)?;
    writer.delete(folder, name)
}

fn rename(writer: &mut Writer, from: &str, to: &str) -> Result<(), Error> {
    let ((folder, name), (to, new)) = (split(from), split(to));
    let (folder, to) = (writer.volume().find_reference(folder)?, writer.volume().find_reference(to)?);
    writer.rename(folder, name, to, new)
}

fn same_name(a: &str, b: &str) -> bool {
    a.to_uppercase() == b.to_uppercase()
}

#[test]
fn renaming_moves_folders_and_refuses_what_makes_no_sense() {
    let image = Image::new("rename");
    let mut want = image.files();
    let mut writer = image.writer().unwrap();
    for folder in ["one", "one/two", "one/two/three", "empty folder"] {
        create(&mut writer, folder, true).unwrap();
    }
    rename(&mut writer, "small.txt", "one/two/three/Small.TXT").unwrap();
    rename(&mut writer, "one/two", "moved").unwrap();
    rename(&mut writer, "moved", "MOVED").unwrap();
    rename(&mut writer, "one", "empty folder").unwrap(); // replaces it, because it is empty
    for (from, to) in [("MOVED", "MOVED/three/x"), ("MOVED", "MOVED/x"), ("many", "MOVED"), ("large.bin", "many"),
        ("many", "large.bin"), ("large.bin", "a?"), ("large.bin", "MOVED/.")] {
        assert!(matches!(rename(&mut writer, from, to), Err(Error::Refused(_))), "{from} {to}");
    }
    assert!(matches!(rename(&mut writer, "missing", "x"), Err(Error::NotFound)));
    rename(&mut writer, "large.bin", "large.bin").unwrap();
    let reference = writer.volume().find_reference("large.bin").unwrap();
    writer.set_times(reference, Some(132_000_000_000_000_000), Some(133_000_000_000_000_000)).unwrap();
    let file = writer.volume().file(reference).unwrap();
    assert_eq!((file.modified, file.accessed), (132_000_000_000_000_000, 133_000_000_000_000_000));
    writer.finish().unwrap();
    let data = want.remove("small.txt").unwrap();
    want.insert("MOVED/three/Small.TXT".into(), data);
    assert!(image.files() == want);
    check_space(&image);
}

/// Creates, deletes, writes and resizes at random, and compares everything after each round.
fn random_life(image: &Image, seed: u64, rounds: usize) {
    let mut model = image.files();
    let mut random = Random(seed);
    let mut folders = vec![String::new(), "many/".into(), "a/nothing here/".into()];
    let letters: Vec<char> = "abcXYZ019 _-ßéÉ日🥞".chars().collect();
    for round in 0..rounds {
        let mut writer = image.writer().unwrap();
        for step in 0..400 {
            let context = |e: Error| -> () { panic!("seed {seed} round {round} step {step}: {e}") };
            let names: Vec<String> = model.keys().filter(|n| *n != "sparse").cloned().collect();
            let any = names[random.below(names.len())].clone();
            // Some rounds mostly add, others mostly remove.
            let choice = random.below(13) + if round % 2 == 0 { 0 } else { 3 };
            match choice {
                0..=4 => {
                    let folder = &folders[random.below(folders.len())];
                    let length = [3, 12, 60, 118][random.below(4)];
                    let mut name: String = (0..length).map(|_| letters[random.below(letters.len())]).collect();
                    name.push('x');
                    let path = format!("{folder}{name}");
                    let exists = writer.volume().find_reference(&path).is_ok();
                    let is_folder = random.below(12) == 0;
                    match create(&mut writer, &path, is_folder) {
                        Ok(_) if is_folder => folders.push(path + "/"),
                        Ok(_) => assert!(!exists && model.insert(path, Vec::new()).is_none()),
                        Err(Error::Refused(_)) if exists => {}
                        Err(e) => context(e),
                    }
                }
                5 => {
                    let want = model.get_mut(&any).unwrap();
                    let at = random.below(want.len() + 1);
                    let data: Vec<u8> = (0..random.below(20_000) + 1).map(|_| random.below(256) as u8).collect();
                    let reference = writer.volume().find_reference(&any).unwrap();
                    writer.write(reference, at as u64, &data).unwrap_or_else(context);
                    want.resize(want.len().max(at + data.len()), 0);
                    want[at..at + data.len()].copy_from_slice(&data);
                }
                6 => {
                    let want = model.get_mut(&any).unwrap();
                    let size = [0, random.below(500), random.below(want.len() + 1), want.len() + random.below(9000)];
                    let size = size[random.below(4)];
                    let reference = writer.volume().find_reference(&any).unwrap();
                    writer.resize(reference, size as u64).unwrap_or_else(context);
                    want.resize(size, 0);
                }
                10..=12 => {
                    // Rename or move, sometimes over another file, sometimes only changing the case.
                    let to = match random.below(4) {
                        0 => names[random.below(names.len())].clone(),
                        1 => {
                            let (folder, name) = split(&any);
                            let name = if random.below(2) == 0 { name.to_uppercase() } else { name.to_lowercase() };
                            if folder.is_empty() { name } else { format!("{folder}/{name}") }
                        }
                        _ => {
                            let name: String = (0..random.below(90) + 1).map(|_| letters[random.below(8)]).collect();
                            format!("{}{name}r", folders[random.below(folders.len())])
                        }
                    };
                    let there = writer.volume().find_reference(&to).ok();
                    // Rust writes ß as SS, Windows does not.
                    if there.map_or(false, |r| writer.volume().file(r).unwrap().is_directory) || any.contains('ß') {
                        continue;
                    }
                    let same = there == writer.volume().find_reference(&any).ok();
                    rename(&mut writer, &any, &to).unwrap_or_else(context);
                    let data = model.remove(&any).unwrap();
                    if there.is_some() && !same {
                        // It may be known by a name in another case.
                        let gone = model.keys().find(|n| same_name(n, &to)).unwrap().clone();
                        model.remove(&gone);
                    }
                    model.insert(to, data);
                }
                _ => {
                    delete(&mut writer, &any).unwrap_or_else(context);
                    model.remove(&any);
                }
            }
        }
        writer.finish().unwrap();
        assert!(image.files() == model, "seed {seed} round {round}");
        check_space(image);
    }
}

#[test]
fn random_life_on_small_clusters() {
    random_life(&Image::new("life"), 11, 6);
}

#[test]
fn random_life_on_large_clusters() {
    random_life(&Image::with_clusters("life64", 65536), 12, 4);
}

#[test]
fn a_folder_can_fill_up_and_become_empty() {
    let image = Image::new("fill");
    let free = image.volume().free().unwrap();
    let mut writer = image.writer().unwrap();
    create(&mut writer, "new", true).unwrap();
    let mut random = Random(5);
    let mut names: Vec<String> = (0..2000).map(|i| format!("new/{i} {}", "n".repeat(random.below(80) + 1))).collect();
    names.iter().for_each(|name| assert!(create(&mut writer, name, false).is_ok()));
    writer.finish().unwrap();
    check_space(&image);
    assert_eq!(image.files().len(), 3010 + 2000);

    let mut writer = image.writer().unwrap();
    assert!(matches!(delete(&mut writer, "new"), Err(Error::Refused(_))));
    while !names.is_empty() {
        delete(&mut writer, &names.swap_remove(random.below(names.len()))).unwrap();
    }
    delete(&mut writer, "new").unwrap();
    writer.finish().unwrap();
    check_space(&image);
    assert_eq!(image.files().len(), 3010);
    // Only the file table stays larger.
    assert!(free - image.volume().free().unwrap() < 3_000_000);
}

#[test]
fn bad_names_are_refused() {
    let image = Image::new("badnames");
    let before = std::fs::read(&image.0).unwrap();
    let mut writer = image.writer().unwrap();
    let long = "x".repeat(256);
    for name in ["", ".", "..", "a:b", "a?", "a*b", "tab\t", "end.", "end ", "CON", "nul.txt", "Com1", "a\\b", "SMALL.txt", &long] {
        assert!(matches!(writer.create(ROOT, name, false), Err(Error::Refused(_))), "{name}");
    }
    for system in (0..24).filter(|n| *n != ROOT) {
        assert!(writer.create(system, "x", false).is_err());
    }
    assert!(matches!(writer.delete(ROOT, "missing"), Err(Error::NotFound)));
    assert!(writer.delete(ROOT, "many").is_err());
    writer.finish().unwrap();
    assert!(before == std::fs::read(&image.0).unwrap());
}

#[test]
fn damaged_files_are_not_changed() {
    let reject = |image: &Image| {
        let before = std::fs::read(&image.0).unwrap();
        let mut writer = image.writer().unwrap();
        let reference = writer.volume().find_reference("reserved").unwrap();
        assert!(writer.write(reference, 5120, &[1; 1000]).is_err());
        assert!(writer.grow(reference, 200_000).is_err());
        writer.finish().unwrap();
        assert!(before == std::fs::read(&image.0).unwrap());
    };
    // Its data is where the file table is.
    let image = Image::new("overlap");
    let number = image.number("reserved");
    let table = number_at(&std::fs::read(&image.0).unwrap(), 48, 8) as u32;
    image.patch(|raw| attribute(raw, number, 0x80) + 64 + 5, &table.to_le_bytes());
    reject(&image);
    // More of it is filled than there is.
    let image = Image::new("sizes");
    image.patch(|raw| attribute(raw, number, 0x80) + 56, &102_400u64.to_le_bytes());
    reject(&image);
    // It is in the file system's own folder.
    let image = Image::new("extend");
    image.patch(|raw| attribute(raw, number, 0x30) + 24, &[11, 0, 0, 0, 0, 0, 1, 0]);
    reject(&image);
}

#[test]
fn names_match_like_in_windows() {
    let image = Image::new("names");
    let volume = image.volume();
    assert_eq!(volume.find_reference("STRAßE.TXT").unwrap(), volume.find_reference("straße.txt").unwrap());
    assert!(matches!(volume.find_reference("strasse.txt"), Err(Error::NotFound)));
    assert!(volume.find_reference("üNÏCODE 日本 🥞/ファイル.TXT").is_ok());
}

#[test]
fn large_clusters_keep_the_copy_of_the_first_records_right() {
    for size in [8192u32, 65536] {
        let image = Image::with_clusters(&format!("clusters{size}"), size);
        let mut model = image.files();
        let mut writer = image.writer().unwrap();
        for (name, length) in [("empty", 9), ("small.txt", 90_000), ("large.bin", 30_000_000)] {
            let reference = writer.volume().find_reference(name).unwrap();
            writer.grow(reference, length).unwrap();
            model.get_mut(name).unwrap().resize(length as usize, 0);
        }
        writer.finish().unwrap();
        assert!(image.files() == model);
        check_space(&image);
        let raw = std::fs::read(&image.0).unwrap();
        let (table, copy) = (record(&raw, 0), number_at(&raw, 56, 8) * size as usize);
        assert!(raw[table..table + size as usize] == raw[copy..copy + size as usize]);
        assert!(image.writer().is_ok());
    }
}

#[test]
fn unsupported_changes_do_not_touch_the_image() {
    let image = Image::new("unsupported");
    let before = std::fs::read(&image.0).unwrap();
    let mut writer = image.writer().unwrap();
    let find = |writer: &Writer, name: &str| writer.volume().find_reference(name).unwrap();
    for (name, at) in [("sparse", 5), ("many", 0), ("small.txt", u64::MAX)] {
        let reference = find(&writer, name);
        assert!(writer.write(reference, at, b"x").is_err(), "{name}");
    }
    for system in 0..24 {
        assert!(writer.write(system, 0, b"x").is_err());
    }
    writer.finish().unwrap();
    assert!(before == std::fs::read(&image.0).unwrap());
}

#[test]
fn neighbours_can_be_deleted_and_old_references_stop_working() {
    let image = Image::new("neighbours");
    let mut writer = image.writer().unwrap();
    // Names next to each other share a block, which may not be left empty.
    let mut names: Vec<String> = writer.volume().list(&writer.volume().find("many").unwrap()).unwrap()
        .into_iter().map(|entry| entry.name).collect();
    names.sort_by_key(|name| name.to_uppercase());
    for (round, part) in names[500..1100].chunks(40).enumerate() {
        for (i, name) in part.iter().enumerate() {
            let path = format!("many/{name}");
            let old = writer.volume().find_reference(&path).unwrap();
            delete(&mut writer, &path).unwrap();
            assert!(writer.volume().file(old).is_err() && writer.write(old, 0, b"x").is_err());
            if (round, i) == (0, 0) {
                // The record is used again, but it is another file now.
                let new = create(&mut writer, "again", false).unwrap();
                assert_eq!(new & 0xffff_ffff_ffff, old & 0xffff_ffff_ffff);
                assert!(writer.volume().file(old).is_err() && writer.write(old, 0, b"x").is_err());
                delete(&mut writer, "again").unwrap();
            }
            if round < 2 {
                // Such a block would only exist until the next name is deleted, so look every time.
                let raw = std::fs::read(&image.0).unwrap();
                let empty = |at: &usize| raw[*at..].starts_with(b"INDX") && {
                    let first = at + 24 + number_at(&raw, at + 24, 4);
                    raw[first + 12] & 2 != 0
                };
                assert_eq!((0..raw.len()).step_by(4096).find(empty), None, "{i}");
            }
        }
        writer.settle().unwrap();
        if round % 3 == 0 {
            check_space(&image);
        }
    }
}

/// The state of the change journal: its identity, and the first position that is valid.
fn journal_state(image: &Image) -> (usize, usize) {
    let raw = std::fs::read(&image.0).unwrap();
    let max: Vec<u8> = "$Max".encode_utf16().flat_map(u16::to_le_bytes).collect();
    let name = raw.windows(8).position(|part| part == max).unwrap();
    let start = name - 24;
    let value = start + number_at(&raw, start + 20, 2);
    (number_at(&raw, value + 16, 8), number_at(&raw, value + 24, 8))
}

#[test]
fn followers_of_the_change_journal_are_told_to_start_again() {
    let image = Image::new("followers");
    let before = journal_state(&image);
    // Opening alone changes nothing.
    image.writer().unwrap().finish().unwrap();
    assert_eq!(journal_state(&image), before);
    let mut writer = image.writer().unwrap();
    writer.create(ROOT, "new", false).unwrap();
    let after = journal_state(&image);
    assert!(after.0 > before.0);
    assert_eq!(after.1, 100 * 4096 + 640);
    writer.create(ROOT, "newer", false).unwrap();
    writer.finish().unwrap();
    assert_eq!(journal_state(&image), after, "once is enough");
}

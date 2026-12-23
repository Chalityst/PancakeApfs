//! Changes a generated image and checks every file afterwards. Needs python3.

use pancake_ntfs::device::Device;
use pancake_ntfs::volume::{Volume, ROOT};
use pancake_ntfs::write::Writer;
use pancake_ntfs::Error;
use std::collections::BTreeMap;
use std::path::PathBuf;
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
            let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests-real/make-image.py");
            let status = std::process::Command::new("python3").arg(script).arg(&image).arg(&sums).status().unwrap();
            assert!(status.success());
            std::fs::read(image).unwrap()
        });
        let path = folder.join(format!("{name}.img"));
        std::fs::write(&path, original).unwrap();
        Image(path)
    }
    fn path(&self) -> &str {
        self.0.to_str().unwrap()
    }
    fn volume(&self) -> Volume {
        Volume::open(Device::open(self.path(), 0).unwrap()).unwrap()
    }
    fn writer(&self) -> Result<Writer, Error> {
        Writer::open(Device::open_image_for_writing(self.path(), 0)?)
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
    assert_eq!(model.len(), 3009);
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

    #[cfg(unix)]
    assert!(matches!(Device::open_image_for_writing("/dev/null", 0), Err(Error::Refused(_))));
}

#[test]
fn unsupported_changes_do_not_touch_the_image() {
    let image = Image::new("unsupported");
    let before = std::fs::read(&image.0).unwrap();
    let mut writer = image.writer().unwrap();
    let find = |writer: &Writer, name: &str| writer.volume().find_reference(name).unwrap();
    for (name, at) in [("small.txt", 6), ("large.bin", 20_000_003), ("empty", 0), ("sparse", 5), ("many", 0), ("small.txt", u64::MAX)] {
        let reference = find(&writer, name);
        assert!(writer.write(reference, at, b"x").is_err(), "{name}");
    }
    for system in 0..24 {
        assert!(writer.write(system, 0, b"x").is_err());
    }
    writer.finish().unwrap();
    assert!(before == std::fs::read(&image.0).unwrap());
}

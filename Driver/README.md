# pancake-ntfs

PancakeApfs's own NTFS engine, written from scratch in Rust. The app does not use it yet: it still uses ntfs-3g and macFUSE.

## Plan

1. **Read** files and folders. Written; being tested.
2. **Connect to macOS** through its built-in NFS client, read-only. No kernel extension, macFUSE or Apple developer account.
3. **Write**, on test images only, until Windows `chkdsk` finds no errors after every test.
4. **Replace** ntfs-3g and macFUSE in the app.

## Rules

- Never write to a volume that is hibernated or was not closed cleanly.
- Give an error for anything not understood. Never return guessed data.
- A damaged volume must not crash the engine.

## Not supported yet

Writing, encrypted files, CompactOS files, links and junctions.

## Try it

    cargo build --release
    target/release/pancake-ntfs info disk.img
    target/release/pancake-ntfs ls disk.img Folder
    target/release/pancake-ntfs cat disk.img Folder/file.txt

Add `@OFFSET` to the image name if the volume starts partway through it, in bytes.

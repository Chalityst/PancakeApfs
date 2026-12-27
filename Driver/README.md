# pancake-ntfs

PancakeApfs's own NTFS engine, written from scratch in Rust. The app uses it to read and change drives.

## Plan

1. **Read** files and folders. Done.
2. **Connect to macOS** through its built-in NFS client, read-only. Done, and used by the app. Not tested on real drives yet. No kernel extension, macFUSE or Apple developer account.
3. **Write.** Changing, resizing, creating, deleting, renaming and moving files work, also through the macOS connection (`serve IMAGE UID:GID write`). Windows `chkdsk` finds no errors after the tests.
4. **Write in the app.** Works on virtual disks, through the same raw devices that real drives have. Not tested on real drives yet.

## Rules

- Never write to a volume that is hibernated or was not closed cleanly.
- Mark the volume for checking before the first change. Remove the mark only when everything is on the disk.
- Open a disk for writing only with an exclusive lock, so that it is never mounted by macOS at the same time.
- Give the Windows change journal a new identity before the first change. Backup and search programs then look at the whole drive again instead of missing changes.
- Give an error for anything not understood. Never return guessed data.
- A damaged volume must not crash the engine.

## Not supported yet

Writing to compressed, sparse or very fragmented files, deleting files that have an object ID (some files that shortcuts point to), encrypted files, CompactOS files, links and junctions.

## Try it

    cargo build --release
    target/release/pancake-ntfs info disk.img
    target/release/pancake-ntfs ls disk.img Folder
    target/release/pancake-ntfs cat disk.img Folder/file.txt

To open an image in Finder, start the server and leave it running. It prints a port number:

    target/release/pancake-ntfs serve disk.img $(id -u):$(id -g)

Then, in another terminal, with that number as `PORT`:

    mkdir -p ~/pancake
    mount -t nfs -o ro,vers=3,tcp,port=PORT,mountport=PORT,soft,locallocks,noresvport,timeo=300,dumbtimer localhost:/ ~/pancake

Run `umount ~/pancake` before you stop the server.

Add `@OFFSET` to the image name if the volume starts partway through it, in bytes.

# PancakeApfs

Choose which Windows NTFS drives macOS can write to. All drives stay read-only until you select them.
The app controls [macFUSE](https://macfuse.github.io) and [ntfs-3g](https://github.com/tuxera/ntfs-3g), which do the reading and writing.

## 1. In Windows, once

Back up important files. Then, in a terminal opened as administrator, run:

    powercfg /h off

This turns off hibernation and Fast Startup, which otherwise block safe writing. Shut down before you start macOS.
BitLocker drives are not supported.

## 2. In macOS, once

Install [Homebrew](https://brew.sh), then run:

    xcode-select --install
    brew install --cask macfuse
    brew install gromgit/fuse/ntfs-3g-mac

Allow macFUSE in System Settings > Privacy & Security, then restart.
There is no prebuilt ntfs-3g package for Intel, so Homebrew compiles it.

## 3. Build and open

Copy this folder to the Mac's own disk, then run in it:

    bash build.sh
    open build/PancakeApfs.app

Turn on the drives you want to write to and click **Apply Changes**. macOS asks for your password.
Writing stays on until you restart or turn it off.

## First test

Start with a drive that has nothing important on it. Copy a file there, turn writing off, click **Apply Changes**, and check the file in Windows.

Log: `/var/log/pancakeapfs.log`

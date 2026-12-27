# PancakeApfs

A macOS app that opens Windows NTFS drives with its own driver. There is nothing else to install: no macFUSE and no kernel extension.

> **Early version.** Drives open as read-only unless you allow changes. Writing has been tested on virtual disks that Windows checked afterwards, but not on real drives yet. Keep a copy of important files.

## Requirements

- An Intel Mac or hackintosh with macOS 13 or later
- NTFS drives without BitLocker

## Install

1. Open `PancakeApfs.dmg` and drag **PancakeApfs** to **Applications**.
2. Open PancakeApfs. If macOS blocks it, click **Open Anyway** in **System Settings > Privacy & Security**. The app is not signed with an Apple developer account.

## Use

1. On the **Drives** page, turn on the drives you want to open.
2. Click **Apply Changes…** and enter your Mac password.
3. Use the drives in Finder.

To change files, open the drive's page, turn on **Allow changes**, and apply. This setting is not kept: a drive is read-only again the next time you open it.
**Eject the drive or turn it off here before you unplug it.**

A drive stays open until you restart or turn it off. Then macOS's own driver, or another one you have installed, takes over again. A green check mark in the sidebar marks an open drive.

## Prepare Windows

Run this once in a terminal opened as administrator:

    powercfg /h off

It turns off hibernation and Fast Startup, which leave drives half open, so recent changes can be missing on the Mac.
Always choose **Shut Down** before you switch to macOS.

## Problems

| Message | What to do |
|---|---|
| The driver could not read it | BitLocker drives are not supported. Otherwise, run `chkdsk /f` on the drive in Windows |
| Windows did not close this drive cleanly, or is hibernated | See [Prepare Windows](#prepare-windows). If that is not enough, run `chkdsk /f` on the drive in Windows |
| The drive is in use | Close files and Finder windows on that drive |
| macOS denied access to the disk | Allow PancakeApfs under Full Disk Access |

The full log is in `/var/log/pancakeapfs.log`.

## How it works

The driver handles NTFS in a normal program and connects to macOS through its built-in NFS client, on this Mac only. Root is used only to open the disk and mount it. While a drive is open, other users of this Mac can read it too.

When you allow changes, the driver marks the drive for checking before the first change and removes the mark about two seconds after the last one. If the power fails in between, Windows checks the drive. macOS cannot mount the drive at the same time. See [Driver](Driver/README.md).

## Build

[GitHub Actions](https://github.com/Chalityst/PancakeApfs/actions) builds the `.dmg` on every push. To get it, open the latest successful run and download **PancakeApfs** under Artifacts.

To build it yourself, install Xcode and [Rust](https://rustup.rs), then run `bash build.sh`.

# PancakeApfs

A macOS app for dual-boot PCs. Choose which Windows NTFS drives macOS can write to.

Every drive stays read-only until you turn it on.

> **Early version.** It has not been tested on real drives yet. Back up your files first.

## Requirements

- An Intel Mac or hackintosh with macOS 13 or later
- [macFUSE](https://macfuse.github.io)
- NTFS drives without BitLocker

## Install

1. Open `PancakeApfs.dmg` and drag **PancakeApfs** to **Applications**.
2. Download [macFUSE](https://macfuse.github.io) and run its installer.
3. Allow macFUSE in **System Settings > Privacy & Security**, then restart.
4. Open PancakeApfs. If macOS blocks it, click **Open Anyway** in **Privacy & Security**. The app is not signed with an Apple developer account.

The NTFS driver, ntfs-3g, is built into the app.

## Prepare Windows

Run this once in a terminal opened as administrator:

    powercfg /h off

It turns off hibernation and Fast Startup, which leave drives half open and block safe writing.
Always choose **Shut Down** before you switch to macOS.

## Use

1. On the **Drives** page, turn on the drives you want to write to.
2. Click **Apply Changes…** and enter your Mac password.
3. Use the drives in Finder as usual.

Writing stays on until you restart or turn it off. **Make All Read-Only…** turns it off for every drive.

For your first test, use a drive with nothing important on it. Copy a file there, turn writing off, then check the file in Windows.

### Pages

| Page | What it shows |
|---|---|
| **Drives** | Every NTFS drive with its switch, and changes waiting to be applied |
| **Each drive** | Write access, free space, device name and location |
| **Driver** | Whether ntfs-3g and macFUSE are ready |
| **Windows Setup** | What to change in Windows first |
| **Log** | Recent messages from the driver |

A green pencil in the sidebar marks a writable drive.

## Safety

- PancakeApfs won't write to a drive that Windows left hibernated or did not close cleanly.
- It never deletes the Windows hibernation file or clears the NTFS journal.
- It warns you before it makes a Windows system drive writable.

## Problems

| Message | What to do |
|---|---|
| Windows is hibernated or Fast Startup is on | Follow [Prepare Windows](#prepare-windows), shut down, then try again |
| Windows did not close this drive cleanly | Run `chkdsk /f` on the drive in Windows |
| The drive is in use | Close files and Finder windows on that drive |
| macFUSE could not mount it | Allow macFUSE in Privacy & Security, then restart |
| macOS denied access to the disk | Allow PancakeApfs under Full Disk Access |

The full log is in `/var/log/pancakeapfs.log`.

## Build

[GitHub Actions](https://github.com/Chalityst/PancakeApfs/actions) builds the `.dmg` on every push. To get it, open the latest successful run and download **PancakeApfs** under Artifacts.

## Licenses

The app includes an unmodified copy of [ntfs-3g 2026.9.28](https://github.com/tuxera/ntfs-3g/releases/tag/2026.9.28), under the GNU GPL. macFUSE is a separate download with its own license.

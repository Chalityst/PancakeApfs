import Foundation

/// How PancakeApfs has a drive open, or should have it open.
enum Access: Sendable {
    case closed, readOnly, writable

    var helperMode: String {
        switch self {
        case .closed: return "off"
        case .readOnly: return "on"
        case .writable: return "write"
        }
    }
}

struct Drive: Identifiable, Equatable, Sendable {
    let id: String          // e.g. disk1s4
    let name: String
    let size: Int64
    let free: Int64?        // nil when not mounted
    let mountPoint: String?
    /// Opened with PancakeApfs's own driver instead of the one in macOS.
    let isOpen: Bool
    let isReadOnly: Bool
    let isWindowsSystem: Bool

    var access: Access { isOpen ? (isReadOnly ? .readOnly : .writable) : .closed }
}

struct CommandResult {
    let status: Int32
    let output: Data
    let errorText: String
}

/// Blocking: call from a background task.
func runCommand(_ path: String, _ arguments: [String]) throws -> CommandResult {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: path)
    process.arguments = arguments
    let out = Pipe()
    let err = Pipe()
    process.standardOutput = out
    process.standardError = err
    try process.run()
    let output = out.fileHandleForReading.readDataToEndOfFile()
    let errorData = err.fileHandleForReading.readDataToEndOfFile()
    process.waitUntilExit()
    return CommandResult(status: process.terminationStatus, output: output,
                         errorText: String(decoding: errorData, as: UTF8.self))
}

enum DriveService {
    /// `PancakeApfs --list` prints the drives, for testing.
    static func printDrives() -> Int32 {
        do {
            for drive in try listDrives() {
                print(drive.id, drive.name, drive.size, drive.mountPoint ?? "-",
                      !drive.isOpen ? "macOS" : drive.isReadOnly ? "PancakeApfs" : "PancakeApfs, changes allowed", separator: "|")
            }
            return 0
        } catch {
            print("error: \(error.localizedDescription)")
            return 1
        }
    }

    struct HelperError: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }

    static var hasDriver: Bool { Bundle.main.path(forAuxiliaryExecutable: "pancake-ntfs") != nil }

    static func listDrives() throws -> [Drive] {
        let mountText = String(decoding: try runCommand("/sbin/mount", []).output, as: UTF8.self)
        let mounts = parseMounts(mountText)
        let list = try plist(["list", "-plist"])
        // Asking about each partition is slow, so only ask about ones that can be NTFS.
        // This also skips the hidden Windows Recovery partition.
        let disks = list["AllDisksAndPartitions"] as? [[String: Any]] ?? []
        let ids = disks
            .flatMap { $0["Partitions"] as? [[String: Any]] ?? [] }
            .filter { ["Microsoft Basic Data", "Windows_NTFS"].contains($0["Content"] as? String ?? "") }
            .compactMap { $0["DeviceIdentifier"] as? String }

        return ids.compactMap { id -> Drive? in
            guard id.range(of: "^disk[0-9]+s[0-9]+$", options: .regularExpression) != nil,
                  let info = try? plist(["info", "-plist", id]) else { return nil }
            let mount = mounts[id]
            let isOpen = mount?.isOwn ?? false
            // The second name is used when Paragon's driver is installed.
            guard isOpen || ["ntfs", "ufsd_NTFS"].contains(info["FilesystemType"] as? String ?? "") else { return nil }

            let label = info["VolumeName"] as? String ?? ""
            let mountName = mount.map { URL(fileURLWithPath: $0.path).lastPathComponent }
            let size = (info["TotalSize"] as? NSNumber ?? info["Size"] as? NSNumber)?.int64Value ?? 0
            let isSystem = mount.map {
                FileManager.default.fileExists(atPath: $0.path + "/Windows/System32")
            } ?? false
            return Drive(id: id,
                         name: label.isEmpty ? (mountName ?? "Untitled") : label,
                         size: size,
                         free: mount.flatMap { freeSpace(at: $0.path) },
                         mountPoint: mount?.path,
                         isOpen: isOpen,
                         isReadOnly: mount?.isReadOnly ?? true,
                         isWindowsSystem: isSystem)
        }
    }

    /// Returns a message for each drive that failed. An empty result means success or cancelled.
    static func setAccess(_ access: Access, drives: [Drive]) throws -> [String] {
        guard let helper = Bundle.main.path(forResource: "pancake-helper", ofType: "sh") else {
            throw HelperError(message: "The helper script is missing. Build the app with build.sh.")
        }
        let words = ["/bin/bash", helper, access.helperMode, String(getuid()), String(getgid())]
            + drives.map(\.id)
        let command = words.map(shellQuote).joined(separator: " ")
        let result = try runCommand("/usr/bin/osascript", [
            "-e", "on run argv",
            "-e", "do shell script (item 1 of argv) with administrator privileges",
            "-e", "end run",
            command,
        ])
        if result.status != 0 {
            if result.errorText.contains("-128") { return [] } // password prompt cancelled
            throw HelperError(message: result.errorText)
        }

        // AppleScript returns lines separated by carriage returns.
        let lines = String(decoding: result.output, as: UTF8.self)
            .components(separatedBy: .newlines)
            .map { $0.split(separator: " ").map(String.init) }
        return drives.compactMap { drive -> String? in
            guard let line = lines.first(where: { $0.first == drive.id }), line.count >= 2 else {
                return "\(drive.name): no result was reported. See /var/log/pancakeapfs.log."
            }
            if line[1] == "OK" { return nil }
            return "\(drive.name): \(explain(line.count > 2 ? line[2] : "unknown"))"
        }
    }

    static func explain(_ code: String) -> String {
        switch code {
        case "busy": return "The drive is in use. Close its files and windows, then try again."
        case "denied": return "macOS denied access to the disk. Allow PancakeApfs under Privacy & Security > Full Disk Access."
        case "server": return "The driver could not read it. If this drive uses BitLocker, it is not supported. Otherwise, run “chkdsk /f” on it in Windows. The Log page has more."
        case "unclean": return "Windows did not close this drive cleanly, so changing it is not safe. In Windows, run “chkdsk /f” on it, then choose Shut Down with Fast Startup off. You can still open it read-only."
        case "hibernated": return "Windows is hibernated on this drive, so changing it is not safe. In Windows, turn off Fast Startup, then choose Shut Down. You can still open it read-only."
        case "protected": return "The drive is write-protected. You can still open it read-only."
        case "start": return "The driver did not start. This says nothing about the drive. The Log page has more."
        case "mount": return "macOS could not connect to the driver. The Log page has more."
        case "driver": return "The NTFS driver is missing from the app. Install PancakeApfs again from the .dmg."
        case "notntfs": return "This is not an NTFS drive."
        case "remount": return "It was unmounted, but macOS did not mount it again."
        default: return "Failed (\(code)). See /var/log/pancakeapfs.log."
        }
    }

    /// Lines look like: /dev/disk1s4 on /Volumes/Data (ntfs, local, ...)
    /// or, with our own driver: localhost:/disk1s4 on /Volumes/Data (nfs, ...)
    static func parseMounts(_ text: String) -> [String: (path: String, isOwn: Bool, isReadOnly: Bool)] {
        var result: [String: (path: String, isOwn: Bool, isReadOnly: Bool)] = [:]
        for line in text.split(separator: "\n").map(String.init) {
            guard let prefix = ["/dev/", "localhost:/"].first(where: line.hasPrefix),
                  let on = line.range(of: " on "),
                  let open = line.range(of: " (", options: .backwards),
                  on.upperBound <= open.lowerBound else { continue }
            let id = String(line[..<on.lowerBound].dropFirst(prefix.count))
            result[id] = (path: String(line[on.upperBound..<open.lowerBound]), isOwn: prefix != "/dev/",
                          isReadOnly: line[open.upperBound...].contains("read-only"))
        }
        return result
    }

    private static func freeSpace(at path: String) -> Int64? {
        let values = try? FileManager.default.attributesOfFileSystem(forPath: path)
        return (values?[.systemFreeSize] as? NSNumber)?.int64Value
    }

    static func shellQuote(_ text: String) -> String {
        "'" + text.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    private static func plist(_ arguments: [String]) throws -> [String: Any] {
        let data = try runCommand("/usr/sbin/diskutil", arguments).output
        return try PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any] ?? [:]
    }
}

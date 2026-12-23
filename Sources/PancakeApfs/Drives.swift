import Foundation

struct Drive: Identifiable, Equatable, Sendable {
    let id: String          // e.g. disk1s4
    let name: String
    let size: Int64
    let free: Int64?        // nil when not mounted
    let mountPoint: String?
    let isWritable: Bool
    let isWindowsSystem: Bool
}

struct DriverStatus: Equatable, Sendable {
    let hasMacFUSE: Bool
    let hasNTFS3G: Bool
    var isReady: Bool { hasMacFUSE && hasNTFS3G }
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
                      drive.isWritable ? "writable" : "read-only", separator: "|")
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

    static var driverStatus: DriverStatus {
        let files = FileManager.default
        return DriverStatus(
            hasMacFUSE: files.fileExists(atPath: "/Library/Filesystems/macfuse.fs"),
            hasNTFS3G: ["ntfs-3g", "ntfs-3g.probe"].allSatisfy {
                Bundle.main.path(forAuxiliaryExecutable: $0) != nil
            })
    }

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
            let options = mount?.options.lowercased() ?? ""
            let viaFuse = options.contains("fuse")
            guard viaFuse || (info["FilesystemType"] as? String) == "ntfs" else { return nil }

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
                         isWritable: viaFuse && !options.contains("read-only"),
                         isWindowsSystem: isSystem)
        }
    }

    /// Returns a message for each drive that failed. An empty result means success or cancelled.
    static func setWritable(_ writable: Bool, drives: [Drive]) throws -> [String] {
        guard let helper = Bundle.main.path(forResource: "pancake-helper", ofType: "sh") else {
            throw HelperError(message: "The helper script is missing. Build the app with build.sh.")
        }
        let words = ["/bin/bash", helper, writable ? "rw" : "ro", String(getuid()), String(getgid())]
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
        case "14":
            return "Windows is hibernated or Fast Startup is on. In Windows, run “powercfg /h off” as administrator, shut down, then try again."
        case "15":
            return "Windows did not close this drive cleanly. Start Windows, run “chkdsk /f” on it, shut down, then try again."
        case "13": return "The file system has errors. Run “chkdsk /f” on it in Windows."
        case "16", "busy": return "The drive is in use. Close its files and windows, then try again."
        case "19": return "macOS denied access to the disk. Allow PancakeApfs under Privacy & Security > Full Disk Access."
        case "21": return "macFUSE could not mount it. Allow macFUSE in Privacy & Security, restart, then try again."
        case "driver": return "The NTFS driver is missing from the app. Install PancakeApfs again from the .dmg."
        case "notntfs": return "This is not an NTFS drive."
        case "readonly": return "It mounted, but only as read-only."
        case "flushing": return "Data is still being written. Wait before you eject the drive or restart."
        case "remount": return "It was unmounted, but macOS did not mount it again."
        default: return "Failed (\(code)). See /var/log/pancakeapfs.log."
        }
    }

    /// Lines look like: /dev/disk1s4 on /Volumes/Data (macfuse, local, ...)
    static func parseMounts(_ text: String) -> [String: (path: String, options: String)] {
        var result: [String: (path: String, options: String)] = [:]
        for line in text.split(separator: "\n").map(String.init) {
            guard line.hasPrefix("/dev/"),
                  let on = line.range(of: " on "),
                  let open = line.range(of: " (", options: .backwards),
                  on.upperBound <= open.lowerBound else { continue }
            let id = String(line[..<on.lowerBound].dropFirst("/dev/".count))
            result[id] = (path: String(line[on.upperBound..<open.lowerBound]),
                          options: String(line[open.upperBound...]))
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

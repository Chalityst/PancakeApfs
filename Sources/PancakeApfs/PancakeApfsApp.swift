import SwiftUI

@main
struct PancakeApfsApp: App {
    init() {
        if CommandLine.arguments.contains("--list") { exit(DriveService.printDrives()) }
    }

    var body: some Scene {
        Window("PancakeApfs", id: "main") {
            ContentView().frame(minWidth: 760, minHeight: 520)
        }
        .defaultSize(width: 820, height: 720)
    }
}

@MainActor
final class DriveModel: ObservableObject {
    @Published var drives: [Drive] = []
    /// Drives whose switch was changed but not applied yet.
    @Published var changed: Set<String> = []
    @Published var busy = false
    @Published var message: String?
    @Published var driver = DriveService.driverStatus

    var pending: [Drive] { drives.filter { changed.contains($0.id) } }
    var writable: [Drive] { drives.filter(\.isWritable) }

    var summary: String {
        if busy { return "Working…" }
        if !driver.isReady { return "Setup needed" }
        return writable.isEmpty ? "All read-only" : "\(writable.count) writable"
    }

    func wantsWritable(_ drive: Drive) -> Bool {
        drive.isWritable != changed.contains(drive.id)
    }

    func setWanted(_ wanted: Bool, for drive: Drive) {
        if wanted == drive.isWritable { changed.remove(drive.id) } else { changed.insert(drive.id) }
    }

    func refresh() async {
        guard !busy else { return }
        busy = true
        await reload()
        busy = false
    }

    func applyPending() async {
        let drives = pending
        await change(on: drives.filter { !$0.isWritable }, off: drives.filter(\.isWritable))
    }

    func makeAllReadOnly() async {
        await change(on: [], off: writable)
    }

    private func change(on: [Drive], off: [Drive]) async {
        guard !busy, !(on.isEmpty && off.isEmpty) else { return }
        busy = true
        do {
            let failures = try await Task.detached { () throws -> [String] in
                var failures: [String] = []
                if !off.isEmpty { failures += try DriveService.setWritable(false, drives: off) }
                if !on.isEmpty { failures += try DriveService.setWritable(true, drives: on) }
                return failures
            }.value
            if !failures.isEmpty { message = failures.joined(separator: "\n\n") }
        } catch {
            message = error.localizedDescription
        }
        changed = []
        await reload()
        busy = false
    }

    private func reload() async {
        driver = DriveService.driverStatus
        do {
            drives = try await Task.detached { try DriveService.listDrives() }.value
            changed.formIntersection(drives.map(\.id))
        } catch {
            message = error.localizedDescription
        }
    }
}

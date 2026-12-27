import SwiftUI

@main
struct PancakeApfsApp: App {
    init() {
        if CommandLine.arguments.contains("--list") { exit(DriveService.printDrives()) }
    }

    var body: some Scene {
        Window("PancakeApfs", id: "main") {
            ContentView().frame(minWidth: 700, minHeight: 520)
        }
        .defaultSize(width: 783, height: 728)
    }
}

@MainActor
final class DriveModel: ObservableObject {
    @Published var drives: [Drive] = []
    /// Drives whose switch was changed but not applied yet.
    @Published var changed: Set<String> = []
    @Published var busy = false
    @Published var message: String?
    @Published var hasDriver = DriveService.hasDriver

    var pending: [Drive] { drives.filter { changed.contains($0.id) } }
    var open: [Drive] { drives.filter(\.isOpen) }

    var summary: String {
        if busy { return "Working…" }
        if !hasDriver { return "Driver missing" }
        return open.isEmpty ? "None open" : "\(open.count) open"
    }

    func wantsOpen(_ drive: Drive) -> Bool {
        drive.isOpen != changed.contains(drive.id)
    }

    func setWanted(_ wanted: Bool, for drive: Drive) {
        if wanted == drive.isOpen { changed.remove(drive.id) } else { changed.insert(drive.id) }
    }

    func refresh() async {
        guard !busy else { return }
        busy = true
        await reload()
        busy = false
    }

    func applyPending() async {
        let drives = pending
        await change(on: drives.filter { !$0.isOpen }, off: drives.filter(\.isOpen))
    }

    func closeAll() async {
        await change(on: [], off: open)
    }

    private func change(on: [Drive], off: [Drive]) async {
        guard !busy, !(on.isEmpty && off.isEmpty) else { return }
        busy = true
        do {
            let failures = try await Task.detached { () throws -> [String] in
                var failures: [String] = []
                if !off.isEmpty { failures += try DriveService.setOpen(false, drives: off) }
                if !on.isEmpty { failures += try DriveService.setOpen(true, drives: on) }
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
        hasDriver = DriveService.hasDriver
        do {
            drives = try await Task.detached { try DriveService.listDrives() }.value
            changed.formIntersection(drives.map(\.id))
        } catch {
            message = error.localizedDescription
        }
    }
}

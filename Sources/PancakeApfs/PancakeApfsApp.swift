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
    /// What was chosen for a drive but not applied yet.
    @Published var changed: [String: Access] = [:]
    @Published var busy = false
    @Published var message: String?
    @Published var hasDriver = DriveService.hasDriver

    var pending: [Drive] { drives.filter { changed[$0.id] != nil } }
    var open: [Drive] { drives.filter(\.isOpen) }

    var summary: String {
        if busy { return "Working…" }
        if !hasDriver { return "Driver missing" }
        return open.isEmpty ? "None open" : "\(open.count) open"
    }

    func wanted(_ drive: Drive) -> Access { changed[drive.id] ?? drive.access }

    func setWanted(_ access: Access, for drive: Drive) {
        changed[drive.id] = access == drive.access ? nil : access
    }

    func refresh() async {
        guard !busy else { return }
        busy = true
        await reload()
        busy = false
    }

    func applyPending() async {
        await change(pending.map { ($0, wanted($0)) })
    }

    func closeAll() async {
        await change(open.map { ($0, .closed) })
    }

    private func change(_ list: [(Drive, Access)]) async {
        guard !busy, !list.isEmpty else { return }
        busy = true
        do {
            let failures = try await Task.detached { () throws -> [String] in
                var failures: [String] = []
                for access in [Access.closed, .readOnly, .writable] {
                    let drives = list.filter { $0.1 == access }.map(\.0)
                    if !drives.isEmpty { failures += try DriveService.setAccess(access, drives: drives) }
                }
                return failures
            }.value
            if !failures.isEmpty { message = failures.joined(separator: "\n\n") }
        } catch {
            message = error.localizedDescription
        }
        changed = [:]
        await reload()
        busy = false
    }

    private func reload() async {
        hasDriver = DriveService.hasDriver
        do {
            drives = try await Task.detached { try DriveService.listDrives() }.value
            changed = changed.filter { id, access in drives.contains { $0.id == id && $0.access != access } }
        } catch {
            message = error.localizedDescription
        }
    }
}

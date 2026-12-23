import AppKit
import SwiftUI

enum Page: Hashable {
    case drives
    case drive(String)
    case driver
    case windows
    case log
}

struct ContentView: View {
    @StateObject private var model = DriveModel()
    @State private var history: [Page] = [.drives]
    @State private var position = 0
    @State private var search = ""
    @State private var confirmSystem = false

    private var page: Page { history[position] }

    var body: some View {
        NavigationSplitView {
            sidebar.navigationSplitViewColumnWidth(min: 215, ideal: 215, max: 260)
        } detail: {
            detail
                .navigationTitle(title(page))
                .toolbar {
                    ToolbarItemGroup(placement: .navigation) {
                        Button { position -= 1 } label: { Label("Back", systemImage: "chevron.left") }
                            .disabled(position == 0)
                        Button { position += 1 } label: { Label("Forward", systemImage: "chevron.right") }
                            .disabled(position == history.count - 1)
                    }
                    ToolbarItem(placement: .primaryAction) {
                        Button { Task { await model.refresh() } } label: {
                            Label("Refresh", systemImage: "arrow.clockwise")
                        }
                        .disabled(model.busy)
                    }
                }
        }
        .task { await model.refresh() }
        .alert("Allow writing to a Windows system drive?", isPresented: $confirmSystem) {
            Button("Make Writable", role: .destructive) { Task { await model.applyPending() } }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("Your selection contains Windows, or a drive that could not be checked. Changing system files can stop Windows from starting.")
        }
        .alert("Some changes were not made", isPresented: Binding(
            get: { model.message != nil }, set: { if !$0 { model.message = nil } }
        )) {
            Button("OK") {}
        } message: {
            Text(model.message ?? "")
        }
    }

    // MARK: Sidebar

    private var sidebar: some View {
        List(selection: Binding<Page?>(get: { page }, set: { if let new = $0 { open(new) } })) {
            if matches("Drives") {
                HStack(spacing: 10) {
                    AppBadge(size: 30)
                    VStack(alignment: .leading, spacing: 1) {
                        Text("Drives").fontWeight(.semibold)
                        Text(model.summary).font(.caption).foregroundStyle(.secondary)
                    }
                }
                .padding(.vertical, 4)
                .tag(Page.drives)
            }
            Section {
                ForEach(model.drives.filter { matches($0.name) }) { drive in
                    HStack {
                        SidebarRow(title: drive.name,
                                   symbol: drive.isWindowsSystem ? "desktopcomputer" : "internaldrive.fill",
                                   color: drive.isWindowsSystem ? .blue : .gray)
                        Spacer()
                        if drive.isWritable {
                            Image(systemName: "pencil.circle.fill")
                                .foregroundStyle(.green)
                                .accessibilityLabel("Writable")
                        }
                    }
                    .tag(Page.drive(drive.id))
                }
            }
            Section {
                if matches("Driver") {
                    SidebarRow(title: "Driver", symbol: "puzzlepiece.fill", color: .purple).tag(Page.driver)
                }
                if matches("Windows Setup") {
                    SidebarRow(title: "Windows Setup", symbol: "power", color: .orange).tag(Page.windows)
                }
            }
            Section {
                if matches("Log") {
                    SidebarRow(title: "Log", symbol: "terminal.fill", color: .black).tag(Page.log)
                }
            }
        }
        .listStyle(.sidebar)
        .searchable(text: $search, placement: .sidebar, prompt: "Search")
    }

    private func matches(_ text: String) -> Bool {
        search.isEmpty || text.localizedCaseInsensitiveContains(search)
    }

    private func open(_ new: Page) {
        guard new != page else { return }
        history = Array(history.prefix(position + 1)) + [new]
        position = history.count - 1
    }

    private func title(_ page: Page) -> String {
        switch page {
        case .drives: return "Drives"
        case .drive(let id): return model.drives.first { $0.id == id }?.name ?? "Drive"
        case .driver: return "Driver"
        case .windows: return "Windows Setup"
        case .log: return "Log"
        }
    }

    // MARK: Pages

    @ViewBuilder private var detail: some View {
        switch page {
        case .drives:
            Form { statusCard; allDrives }.formStyle(.grouped)
        case .drive(let id):
            Form { statusCard; driveDetails(id) }.formStyle(.grouped)
        case .driver:
            DriverPage(status: model.driver)
        case .windows:
            WindowsPage()
        case .log:
            LogPage()
        }
    }

    private var statusCard: some View {
        Section {
            HStack(spacing: 12) {
                AppBadge(size: 36)
                VStack(alignment: .leading, spacing: 2) {
                    Text("PancakeApfs").fontWeight(.semibold)
                    Text(model.pending.isEmpty ? model.summary : "\(model.pending.count) not applied yet")
                        .font(.callout).foregroundStyle(.secondary)
                }
                Spacer()
                if model.busy {
                    ProgressView().controlSize(.small)
                } else if !model.pending.isEmpty {
                    Button("Cancel") { model.changed = [] }
                    Button("Apply Changes…", action: apply).buttonStyle(.borderedProminent)
                } else if !model.writable.isEmpty {
                    Button("Make All Read-Only…") { Task { await model.makeAllReadOnly() } }
                        .buttonStyle(.bordered).tint(.red)
                }
            }
            .padding(.vertical, 4)
            if !model.driver.isReady {
                HStack {
                    Label("Install macFUSE before you turn on writing.",
                          systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                    Spacer()
                    Button("Set Up") { open(.driver) }
                }
            }
        }
    }

    private var allDrives: some View {
        Section("Windows Drives") {
            if model.drives.isEmpty {
                VStack(spacing: 6) {
                    Image(systemName: "internaldrive").font(.largeTitle)
                    Text(model.busy ? "Looking for drives…" : "No NTFS drives found")
                    if !model.busy {
                        Text("Connect a Windows drive, then click Refresh.").font(.callout)
                    }
                }
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity)
                .padding(.vertical, 20)
            }
            ForEach(model.drives) { drive in
                writeSwitch(drive, title: drive.name,
                            subtitle: rowText(drive))
            }
        }
    }

    @ViewBuilder private func driveDetails(_ id: String) -> some View {
        if let drive = model.drives.first(where: { $0.id == id }) {
            Section("Access") {
                writeSwitch(drive, title: "Allow writing",
                            subtitle: "Lasts until you restart or turn it off.")
                if drive.isWindowsSystem {
                    Label("Windows is installed here. Changing system files can stop it from starting.",
                          systemImage: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                }
            }
            Section("Details") {
                LabeledContent("Status", value: stateText(drive))
                if let free = drive.free {
                    SpaceBar(size: drive.size, free: free)
                } else {
                    LabeledContent("Size", value: sizeText(drive))
                }
                LabeledContent("Device", value: drive.id)
                if let path = drive.mountPoint {
                    LabeledContent("Location") {
                        HStack {
                            Text(path)
                            Button("Open") { NSWorkspace.shared.open(URL(fileURLWithPath: path)) }
                        }
                    }
                }
            }
        } else {
            Section { Text("This drive is no longer connected.").foregroundStyle(.secondary) }
        }
    }

    private func writeSwitch(_ drive: Drive, title: String, subtitle: String) -> some View {
        Toggle(isOn: Binding(get: { model.wantsWritable(drive) },
                             set: { model.setWanted($0, for: drive) })) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(subtitle).font(.callout).foregroundStyle(.secondary)
            }
        }
        .toggleStyle(.switch)
        .disabled(model.busy || (!model.driver.isReady && !drive.isWritable))
    }

    private func apply() {
        // Windows can't be ruled out on a drive that isn't mounted.
        let risky = model.pending.contains {
            !$0.isWritable && ($0.isWindowsSystem || $0.mountPoint == nil)
        }
        if risky { confirmSystem = true } else { Task { await model.applyPending() } }
    }

    private func sizeText(_ drive: Drive) -> String {
        ByteCountFormatter.string(fromByteCount: drive.size, countStyle: .file)
    }

    private func rowText(_ drive: Drive) -> String {
        if model.changed.contains(drive.id) {
            return drive.isWritable ? "Will become read-only" : "Will become writable"
        }
        return "\(sizeText(drive)), \(stateText(drive).lowercased())"
    }

    private func stateText(_ drive: Drive) -> String {
        if drive.isWritable { return "Writable" }
        return drive.mountPoint == nil ? "Not mounted" : "Read-only"
    }
}

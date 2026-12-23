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
            sidebar
                .frame(minWidth: 215)
                .navigationSplitViewColumnWidth(215)
        } detail: {
            detail
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
                .background(Color.pageFill.ignoresSafeArea())
                .navigationTitle(title(page))
                .toolbar {
                    ToolbarItem(placement: .navigation) {
                        HistoryButtons(canGoBack: position > 0,
                                       canGoForward: position < history.count - 1) { position += $0 }
                    }
                }
                .toolbarBackground(.hidden, for: .windowToolbar)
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
        VStack(spacing: 12) {
            HStack(spacing: 7) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("Search", text: $search).textFieldStyle(.plain)
                if !search.isEmpty {
                    Button { search = "" } label: { Image(systemName: "xmark.circle.fill") }
                        .buttonStyle(.plain)
                        .foregroundStyle(.secondary)
                        .accessibilityLabel("Clear search")
                }
            }
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(Color.cardFill, in: Capsule())

            ScrollView {
                VStack(alignment: .leading, spacing: 13) {
                    if matches("Drives") {
                        sidebarButton(.drives) {
                            HStack(spacing: 8) {
                                AppBadge(size: 28)
                                VStack(alignment: .leading, spacing: 1) {
                                    Text("Drives").fontWeight(.semibold)
                                    Text(model.summary).font(.system(size: 10)).foregroundStyle(.secondary)
                                }
                            }
                            .frame(height: 40)
                        }
                    }
                    let drives = model.drives.filter { matches($0.name) }
                    if !drives.isEmpty {
                        VStack(spacing: 0) { ForEach(drives, content: driveButton) }
                    }
                    if matches("Driver") || matches("Windows Setup") {
                        VStack(spacing: 0) {
                            if matches("Driver") {
                                pageButton(.driver, symbol: "puzzlepiece.fill", color: .purple)
                            }
                            if matches("Windows Setup") {
                                pageButton(.windows, symbol: "power", color: .orange)
                            }
                        }
                    }
                    if matches("Log") {
                        pageButton(.log, symbol: "terminal.fill", color: Color(white: 0.2))
                    }
                }
            }
        }
        .padding(.horizontal, 10)
        .padding(.top, 10)
        .background(Color.sidebarFill.ignoresSafeArea())
    }

    private func driveButton(_ drive: Drive) -> some View {
        sidebarButton(.drive(drive.id)) {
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
            .frame(height: 32)
        }
    }

    private func pageButton(_ target: Page, symbol: String, color: Color) -> some View {
        sidebarButton(target) {
            SidebarRow(title: title(target), symbol: symbol, color: color).frame(height: 32)
        }
    }

    private func sidebarButton<Label: View>(_ target: Page, @ViewBuilder label: () -> Label) -> some View {
        Button { open(target) } label: {
            label()
                .padding(.horizontal, 6)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(page == target ? Color.cardFill : .clear,
                            in: RoundedRectangle(cornerRadius: 8, style: .continuous))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(page == target ? .isSelected : [])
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
            PageBody { statusCard; allDrives }
        case .drive(let id):
            PageBody { statusCard; driveDetails(id) }
        case .driver:
            DriverPage(status: model.driver)
        case .windows:
            WindowsPage()
        case .log:
            LogPage()
        }
    }

    private var statusCard: some View {
        Card {
            HStack(spacing: 10) {
                AppBadge(size: 32)
                VStack(alignment: .leading, spacing: 2) {
                    Text("PancakeApfs").fontWeight(.semibold)
                    Text(model.pending.isEmpty ? model.summary : "\(model.pending.count) not applied yet")
                        .font(.system(size: 11)).foregroundStyle(.secondary)
                }
                Spacer()
                if model.busy {
                    ProgressView().controlSize(.small)
                } else {
                    Button { Task { await model.refresh() } } label: { Image(systemName: "arrow.clockwise") }
                        .buttonStyle(.pill)
                        .keyboardShortcut("r", modifiers: .command)
                        .help("Refresh")
                        .accessibilityLabel("Refresh")
                    if !model.pending.isEmpty {
                        Button("Cancel") { model.changed = [] }.buttonStyle(.pill)
                        Button("Apply Changes…", action: apply).buttonStyle(.pill(.tinted))
                    } else if !model.writable.isEmpty {
                        Button("Make All Read-Only…") { Task { await model.makeAllReadOnly() } }
                            .buttonStyle(.pill(.destructive))
                    }
                }
            }
            .frame(height: 56)
            if !model.driver.isReady {
                Hairline()
                HStack {
                    CardText(model.driver.hasNTFS3G ? "Install macFUSE before you turn on writing."
                             : "The NTFS driver is missing from the app.", isWarning: true)
                    Spacer()
                    Button("Set Up") { open(.driver) }.buttonStyle(.pill)
                }
            }
        }
    }

    @ViewBuilder private var allDrives: some View {
        CardHeading("Windows Drives")
        Card {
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
                .padding(.vertical, 28)
            }
            ForEach(model.drives) { drive in
                if drive.id != model.drives.first?.id { Hairline() }
                writeSwitch(drive, title: drive.name, subtitle: rowText(drive))
            }
        }
    }

    @ViewBuilder private func driveDetails(_ id: String) -> some View {
        if let drive = model.drives.first(where: { $0.id == id }) {
            CardHeading("Access")
            Card {
                writeSwitch(drive, title: "Allow writing",
                            subtitle: "Lasts until you restart or turn it off.")
                if drive.isWindowsSystem {
                    Hairline()
                    CardText("Windows is installed here. Changing system files can stop it from starting.",
                             isWarning: true)
                }
            }
            CardHeading("Details")
            Card {
                CardRow("Status", value: stateText(drive))
                Hairline()
                if let free = drive.free {
                    SpaceBar(size: drive.size, free: free).padding(.vertical, 10)
                } else {
                    CardRow("Size", value: sizeText(drive))
                }
                Hairline()
                CardRow("Device", value: drive.id)
                if let path = drive.mountPoint {
                    Hairline()
                    CardRow(title: "Location", subtitle: path) {
                        Button("Open") { NSWorkspace.shared.open(URL(fileURLWithPath: path)) }
                            .buttonStyle(.pill)
                    }
                }
            }
        } else {
            Card { CardText("This drive is no longer connected.") }
        }
    }

    private func writeSwitch(_ drive: Drive, title: String, subtitle: String) -> some View {
        CardRow(title: title, subtitle: subtitle) {
            Toggle(title, isOn: Binding(get: { model.wantsWritable(drive) },
                                        set: { model.setWanted($0, for: drive) }))
                .labelsHidden()
                .cardSwitch()
                .disabled(model.busy || (!model.driver.isReady && !drive.isWritable))
        }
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

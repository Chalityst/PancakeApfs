import AppKit
import SwiftUI

enum Page: Hashable {
    case drives
    case drive(String)
    case driver
    case log
}

struct ContentView: View {
    @StateObject private var model = DriveModel()
    @State private var history: [Page] = [.drives]
    @State private var position = 0
    @State private var search = ""
    /// The drive for which the question about changes is open.
    @State private var asking: Drive?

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
        .alert("Some changes were not made", isPresented: Binding(
            get: { model.message != nil }, set: { if !$0 { model.message = nil } }
        )) {
            Button("OK") {}
        } message: {
            Text(model.message ?? "")
        }
        .alert("Allow changes to “\(asking?.name ?? "")”?", isPresented: Binding(
            get: { asking != nil }, set: { if !$0 { asking = nil } }
        ), presenting: asking) { drive in
            Button("Allow Changes") { model.setWanted(.writable, for: drive) }
            Button("Cancel", role: .cancel) {}
        } message: { drive in
            Text("Writing is new, so mistakes are possible. Only continue if you have a copy of everything important on this drive."
                 + (drive.isWindowsSystem ? "\n\nWindows is on this drive. A mistake could stop it from starting." : ""))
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
                    VStack(spacing: 0) {
                        if matches("Driver") {
                            pageButton(.driver, symbol: "puzzlepiece.fill", color: .purple)
                        }
                        if matches("Log") {
                            pageButton(.log, symbol: "terminal.fill", color: Color(white: 0.2))
                        }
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
                if drive.isOpen {
                    Image(systemName: "checkmark.circle.fill")
                        .foregroundStyle(.green)
                        .accessibilityLabel("Open")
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
            DriverPage(hasDriver: model.hasDriver)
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
                        Button("Cancel") { model.changed = [:] }.buttonStyle(.pill)
                        Button("Apply Changes…") { Task { await model.applyPending() } }.buttonStyle(.pill(.tinted))
                    } else if !model.open.isEmpty {
                        Button("Close All…") { Task { await model.closeAll() } }
                            .buttonStyle(.pill)
                    }
                }
            }
            .frame(height: 56)
            Hairline()
            if model.hasDriver {
                CardText("Drives open as read-only. To change files, open a drive’s page and allow changes.")
            } else {
                CardText("The driver is missing. Install PancakeApfs again from the .dmg.", isWarning: true)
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
                openSwitch(drive, title: drive.name, subtitle: rowText(drive))
            }
        }
    }

    @ViewBuilder private func driveDetails(_ id: String) -> some View {
        if let drive = model.drives.first(where: { $0.id == id }) {
            CardHeading("Driver")
            Card {
                openSwitch(drive, title: "Open with PancakeApfs",
                           subtitle: "Lasts until you restart or turn it off.")
                Hairline()
                CardRow(title: "Allow changes", subtitle: "New, so keep a copy of important files. Off means read-only.") {
                    Toggle("Allow changes", isOn: Binding(
                        get: { model.wanted(drive) == .writable },
                        set: { if $0 { asking = drive } else { model.setWanted(.readOnly, for: drive) } }))
                        .labelsHidden()
                        .cardSwitch()
                        .disabled(model.busy || !model.hasDriver || model.wanted(drive) == .closed)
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

    private func openSwitch(_ drive: Drive, title: String, subtitle: String) -> some View {
        CardRow(title: title, subtitle: subtitle) {
            Toggle(title, isOn: Binding(get: { model.wanted(drive) != .closed },
                                        set: { model.setWanted($0 ? .readOnly : .closed, for: drive) }))
                .labelsHidden()
                .cardSwitch()
                .disabled(model.busy || (!model.hasDriver && !drive.isOpen))
        }
    }

    private func sizeText(_ drive: Drive) -> String {
        ByteCountFormatter.string(fromByteCount: drive.size, countStyle: .file)
    }

    private func rowText(_ drive: Drive) -> String {
        switch model.changed[drive.id] {
        case .closed: return "Will go back to macOS"
        case .readOnly: return "Will open as read-only"
        case .writable: return "Will open for changes"
        case nil: break
        }
        return "\(sizeText(drive)) · \(stateText(drive))"
    }

    private func stateText(_ drive: Drive) -> String {
        if drive.isOpen { return drive.isReadOnly ? "Open, read-only" : "Open, changes allowed" }
        if drive.mountPoint == nil { return "Not mounted" }
        return drive.isReadOnly ? "Read-only, by macOS" : "Writable, by another driver"
    }
}

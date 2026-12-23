import AppKit
import SwiftUI

struct AppBadge: View {
    let size: CGFloat
    var body: some View {
        Image(systemName: "square.stack.3d.up.fill")
            .font(.system(size: size * 0.45))
            .foregroundStyle(.white)
            .frame(width: size, height: size)
            .background(LinearGradient(colors: [.yellow, .orange, .pink],
                                       startPoint: .top, endPoint: .bottom), in: Circle())
            .accessibilityHidden(true)
    }
}

struct SidebarRow: View {
    let title: String
    let symbol: String
    let color: Color
    var body: some View {
        Label {
            Text(title)
        } icon: {
            Image(systemName: symbol)
                .font(.system(size: 11))
                .foregroundStyle(.white)
                .frame(width: 21, height: 21)
                .background(color.gradient, in: RoundedRectangle(cornerRadius: 5))
        }
    }
}

struct SpaceBar: View {
    let size: Int64
    let free: Int64

    private var used: Double {
        size > 0 ? min(max(1 - Double(free) / Double(size), 0), 1) : 0
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            ProgressView(value: used).tint(used > 0.9 ? .red : .accentColor)
            Text("\(text(free)) free of \(text(size))").font(.callout).foregroundStyle(.secondary)
        }
    }

    private func text(_ bytes: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
    }
}

struct CommandRow: View {
    let title: String
    let command: String
    var body: some View {
        HStack {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                Text(command).font(.callout.monospaced()).foregroundStyle(.secondary).textSelection(.enabled)
            }
            Spacer()
            Button {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(command, forType: .string)
            } label: {
                Label("Copy", systemImage: "doc.on.doc").labelStyle(.iconOnly)
            }
        }
    }
}

struct DriverPage: View {
    let status: DriverStatus
    var body: some View {
        Form {
            Section("Status") {
                row("NTFS driver (ntfs-3g)", status.hasNTFS3G, yes: "Built in", no: "Missing")
                row("macFUSE", status.hasMacFUSE, yes: "Installed", no: "Not installed")
            }
            Section("Install macFUSE") {
                Text("1. Download macFUSE and open its installer.")
                Text("2. Allow it in System Settings > Privacy & Security.")
                Text("3. Restart your Mac.")
                Link("Download macFUSE", destination: URL(string: "https://macfuse.github.io")!)
            }
            Section("About ntfs-3g") {
                Text("ntfs-3g is free software under the GNU GPL. Its license is included in the app.")
                    .foregroundStyle(.secondary)
                Link("Source code", destination: URL(string: "https://github.com/tuxera/ntfs-3g/releases/tag/2026.9.28")!)
            }
        }
        .formStyle(.grouped)
    }

    private func row(_ name: String, _ ok: Bool, yes: String, no: String) -> some View {
        LabeledContent(name) {
            Label(ok ? yes : no,
                  systemImage: ok ? "checkmark.circle.fill" : "xmark.circle")
                .foregroundStyle(ok ? Color.green : Color.secondary)
        }
    }
}

struct WindowsPage: View {
    var body: some View {
        Form {
            Section("Turn off Fast Startup") {
                Text("Fast Startup leaves Windows drives half open, so PancakeApfs refuses to write to them. In Windows, run this once as administrator:")
                CommandRow(title: "Command", command: "powercfg /h off")
            }
            Section("Before you switch to macOS") {
                Text("Choose Shut Down in Windows, not Sleep or Hibernate.")
                Text("If a drive is reported as not closed cleanly, run “chkdsk /f” on it in Windows.")
                Text("BitLocker drives are not supported.")
            }
        }
        .formStyle(.grouped)
    }
}

struct LogPage: View {
    private static let path = "/var/log/pancakeapfs.log"
    @State private var text = ""

    var body: some View {
        ScrollView {
            Text(text.isEmpty ? "Nothing logged yet" : text)
                .font(.callout.monospaced())
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(20)
        }
        .onAppear {
            let log = (try? String(contentsOfFile: Self.path, encoding: .utf8)) ?? ""
            text = log.split(separator: "\n").suffix(300).joined(separator: "\n")
        }
    }
}

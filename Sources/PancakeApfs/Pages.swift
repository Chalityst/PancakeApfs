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
            Section("Installed") {
                row("macFUSE", status.hasMacFUSE)
                row("ntfs-3g", status.hasNTFS3G)
            }
            Section("Install in Terminal") {
                CommandRow(title: "1. Developer tools", command: "xcode-select --install")
                CommandRow(title: "2. macFUSE", command: "brew install --cask macfuse")
                CommandRow(title: "3. ntfs-3g", command: "brew install gromgit/fuse/ntfs-3g-mac")
            }
            Section {
                Text("Allow macFUSE in System Settings > Privacy & Security, then restart.")
                Link("Get Homebrew", destination: URL(string: "https://brew.sh")!)
            }
        }
        .formStyle(.grouped)
    }

    private func row(_ name: String, _ installed: Bool) -> some View {
        LabeledContent(name) {
            Label(installed ? "Installed" : "Not installed",
                  systemImage: installed ? "checkmark.circle.fill" : "xmark.circle")
                .foregroundStyle(installed ? Color.green : Color.secondary)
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

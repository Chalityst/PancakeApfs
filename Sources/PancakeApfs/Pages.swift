import AppKit
import SwiftUI

/// A white pancake stack on a circle of warm colors at the top and cool ones below.
struct AppBadge: View {
    let size: CGFloat

    static let gradient = AngularGradient(stops: [
        (0xFF8F01, 0), (0xFDBC01, 30), (0xFDA803, 60), (0xFF6F05, 90), (0xFE52A0, 120), (0xD167FA, 150),
        (0x9B90FC, 180), (0x80A3FE, 210), (0x9099FF, 240), (0xB67BFF, 270), (0xF259D6, 300), (0xFD5B54, 330),
        (0xFF8F01, 360),
    ].map { .init(color: Color(hex: $0.0), location: $0.1 / 360) }, center: .center, angle: .degrees(-90))

    var body: some View {
        Circle()
            .fill(Self.gradient)
            .overlay(PancakeStack().fill(.white, style: FillStyle(eoFill: true)))
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// Two pancakes under a third with a square of butter cut out of it.
struct PancakeStack: Shape {
    func path(in rect: CGRect) -> Path {
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint {
            CGPoint(x: rect.minX + x * rect.width, y: rect.minY + y * rect.height)
        }
        func box(_ x: CGFloat, _ y: CGFloat, _ width: CGFloat, _ height: CGFloat) -> CGRect {
            CGRect(origin: point(x, y), size: CGSize(width: width * rect.width, height: height * rect.height))
        }
        var path = Path()
        // The top pancake, seen slightly from above.
        path.addEllipse(in: box(0.22, 0.25, 0.56, 0.27))
        // Butter.
        path.move(to: point(0.50, 0.305))
        path.addLine(to: point(0.61, 0.365))
        path.addLine(to: point(0.50, 0.425))
        path.addLine(to: point(0.39, 0.365))
        path.closeSubpath()
        // The front edges of the two below, curved to follow the top one.
        for y in [0.445, 0.575] as [CGFloat] {
            path.move(to: point(0.22, y))
            path.addCurve(to: point(0.78, y), control1: point(0.27, y + 0.15), control2: point(0.73, y + 0.15))
            path.addCurve(to: point(0.22, y), control1: point(0.83, y + 0.27), control2: point(0.17, y + 0.27))
            path.closeSubpath()
        }
        return path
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
                .frame(width: 20, height: 20)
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
    let command: String
    var body: some View {
        HStack {
            Text(command).monospaced().textSelection(.enabled)
            Spacer()
            Button {
                NSPasteboard.general.clearContents()
                NSPasteboard.general.setString(command, forType: .string)
            } label: {
                Image(systemName: "doc.on.doc")
            }
            .buttonStyle(.pill)
            .help("Copy")
            .accessibilityLabel("Copy command")
        }
        .padding(.vertical, 8)
    }
}

struct DriverPage: View {
    let hasDriver: Bool
    var body: some View {
        PageBody {
            Card {
                row("PancakeApfs driver", "Made for this app. Nothing else to install.", hasDriver, yes: "Built in", no: "Missing")
                Hairline()
                row("Reading", "Files and folders, through the NFS support in macOS.", hasDriver, yes: "Works", no: "Not available")
                Hairline()
                row("Writing", "Stays off until Windows finds no errors after every test.", false, yes: "", no: "Not ready yet")
            }
            CardHeading("Not Supported Yet")
            Card {
                CardText("BitLocker drives, encrypted files, links, and files compressed with CompactOS.")
            }
        }
    }

    private func row(_ name: String, _ about: String, _ ok: Bool, yes: String, no: String) -> some View {
        CardRow(title: name, subtitle: about) {
            HStack(spacing: 6) {
                Text(ok ? yes : no).foregroundStyle(.secondary)
                Image(systemName: ok ? "checkmark.circle.fill" : "xmark.circle")
                    .foregroundStyle(ok ? Color.green : Color.secondary)
            }
        }
    }
}

struct WindowsPage: View {
    var body: some View {
        PageBody {
            Card {
                CardRow(title: "Turn off Fast Startup",
                        subtitle: "It leaves Windows drives half open, so recent changes can be missing here. In Windows, run this once as administrator:") { EmptyView() }
                Hairline()
                CommandRow(command: "powercfg /h off")
            }
            CardHeading("Before You Switch to macOS")
            Card {
                CardText("Choose Shut Down in Windows, not Sleep or Hibernate.")
                Hairline()
                CardText("If a drive cannot be read, run “chkdsk /f” on it in Windows.")
                Hairline()
                CardText("BitLocker drives are not supported.")
            }
        }
    }
}

struct LogPage: View {
    private static let path = "/var/log/pancakeapfs.log"
    @State private var text = ""

    var body: some View {
        PageBody {
            Card {
                Text(text.isEmpty ? "Nothing logged yet" : text)
                    .font(.callout.monospaced())
                    .foregroundStyle(text.isEmpty ? .secondary : .primary)
                    .textSelection(.enabled)
                    .padding(.vertical, 10)
            }
        }
        .onAppear {
            let log = (try? String(contentsOfFile: Self.path, encoding: .utf8)) ?? ""
            text = log.split(separator: "\n").suffix(300).joined(separator: "\n")
        }
    }
}

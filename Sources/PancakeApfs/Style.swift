import AppKit
import SwiftUI

extension Color {
    static let sidebarFill = dynamic(light: 1.0, dark: 0.12)
    static let pageFill = dynamic(light: 0.976, dark: 0.15)
    static let cardFill = dynamic(light: 0.949, dark: 0.195)
    static let controlFill = dynamic(light: 0.885, dark: 0.29)
    static let hairline = dynamic(light: 0.88, dark: 0.27)

    init(hex: UInt32) {
        self.init(.sRGB, red: Double(hex >> 16 & 255) / 255, green: Double(hex >> 8 & 255) / 255,
                  blue: Double(hex & 255) / 255)
    }

    private static func dynamic(light: CGFloat, dark: CGFloat) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            return NSColor(srgbRed: isDark ? dark : light, green: isDark ? dark : light,
                           blue: isDark ? dark : light, alpha: 1)
        })
    }
}

/// A scrolling column of cards.
struct PageBody<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 10) { content }
                .padding(EdgeInsets(top: 12, leading: 20, bottom: 24, trailing: 20))
                .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

struct CardHeading: View {
    let title: String
    init(_ title: String) { self.title = title }
    var body: some View {
        Text(title)
            .fontWeight(.semibold)
            .accessibilityAddTraits(.isHeader)
            .padding(EdgeInsets(top: 20, leading: 10, bottom: 0, trailing: 10))
    }
}

/// A rounded group of rows. Separate the rows with `Hairline()`.
struct Card<Content: View>: View {
    @ViewBuilder let content: Content
    var body: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .padding(.horizontal, 10)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(Color.cardFill, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
    }
}

struct Hairline: View {
    var body: some View { Color.hairline.frame(height: 1) }
}

/// A title with an optional line under it, and something on the right.
struct CardRow<Trailing: View>: View {
    let title: String
    var subtitle: String?
    @ViewBuilder let trailing: Trailing

    var body: some View {
        HStack(spacing: 10) {
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                if let subtitle {
                    Text(subtitle).font(.system(size: 11)).foregroundStyle(.secondary)
                }
            }
            .fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 10)
            trailing
        }
        .frame(minHeight: 26)
        .padding(.vertical, 6.5)
    }
}

extension CardRow where Trailing == Text {
    init(_ title: String, value: String) {
        self.init(title: title) { Text(value).foregroundColor(.secondary) }
    }
}

/// Plain or warning text on its own row.
struct CardText: View {
    let text: String
    var isWarning = false
    init(_ text: String, isWarning: Bool = false) {
        self.text = text
        self.isWarning = isWarning
    }
    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 7) {
            if isWarning {
                Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            }
            Text(text).font(.system(size: 12)).fixedSize(horizontal: false, vertical: true)
        }
        .padding(.vertical, 11.5)
    }
}

struct PillButtonStyle: ButtonStyle {
    enum Kind { case normal, tinted, destructive }
    var kind = Kind.normal
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .foregroundStyle(kind == .normal ? Color.primary : kind == .tinted ? .accentColor : .red)
            .padding(.horizontal, 10)
            .frame(minWidth: 36, minHeight: 24)
            .background(kind == .normal ? Color.controlFill
                        : (kind == .tinted ? Color.accentColor : .red).opacity(0.17), in: Capsule())
            .contentShape(Capsule())
            .opacity(!isEnabled ? 0.45 : configuration.isPressed ? 0.65 : 1)
    }
}

extension ButtonStyle where Self == PillButtonStyle {
    static var pill: PillButtonStyle { PillButtonStyle() }
    static func pill(_ kind: PillButtonStyle.Kind) -> PillButtonStyle { PillButtonStyle(kind: kind) }
}

/// Back and forward in one capsule. macOS 26 draws the capsule itself.
struct HistoryButtons: View {
    let canGoBack: Bool
    let canGoForward: Bool
    let move: (Int) -> Void

    var body: some View {
        if #available(macOS 26, *) {
            buttons
        } else {
            buttons
                .background(Color.sidebarFill, in: Capsule())
                .overlay(Capsule().strokeBorder(Color.hairline))
                .shadow(color: .black.opacity(0.06), radius: 4, y: 2)
        }
    }

    private var buttons: some View {
        HStack(spacing: 0) {
            button("Back", "chevron.left", key: "[", enabled: canGoBack, step: -1)
            Color.hairline.frame(width: 1, height: 18)
            button("Forward", "chevron.right", key: "]", enabled: canGoForward, step: 1)
        }
        // Without its own group, the toolbar names both buttons "Back".
        .accessibilityElement(children: .contain)
        .accessibilityLabel("History")
    }

    private func button(_ name: String, _ symbol: String, key: KeyEquivalent,
                        enabled: Bool, step: Int) -> some View {
        Button { move(step) } label: {
            Label(name, systemImage: symbol)
                .labelStyle(.iconOnly)
                .font(.system(size: 14, weight: .medium))
                .foregroundStyle(enabled ? Color.primary : Color.secondary.opacity(0.6))
                .frame(width: 37, height: 36)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!enabled)
        .keyboardShortcut(key, modifiers: .command)
        .help(name)
        .id(name)
    }
}

/// The wide, flat switch of macOS 26, for earlier versions.
struct FlatSwitchStyle: ToggleStyle {
    @Environment(\.isEnabled) private var isEnabled

    func makeBody(configuration: Configuration) -> some View {
        Button { configuration.isOn.toggle() } label: {
            Capsule()
                .fill(configuration.isOn ? Color.accentColor : .controlFill)
                .frame(width: 36, height: 16)
                .overlay(alignment: configuration.isOn ? .trailing : .leading) {
                    Capsule().fill(.white).frame(width: 21, height: 13)
                        .shadow(color: .black.opacity(0.15), radius: 1, y: 0.5)
                        .padding(1.5)
                }
                .frame(height: 24)
                .contentShape(Rectangle())
                .animation(.easeOut(duration: 0.15), value: configuration.isOn)
        }
        .buttonStyle(.plain)
        .opacity(isEnabled ? 1 : 0.65)
        .accessibilityRepresentation {
            Toggle(isOn: configuration.$isOn) { configuration.label }.toggleStyle(.switch)
        }
    }
}

extension View {
    @ViewBuilder func cardSwitch() -> some View {
        if #available(macOS 26, *) { toggleStyle(.switch) } else { toggleStyle(FlatSwitchStyle()) }
    }
}

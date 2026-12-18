import SwiftUI

extension Color {
    static let clay = Color(red: 0.808, green: 0.325, blue: 0.176)
    static let claySoft = Color(red: 0.808, green: 0.325, blue: 0.176).opacity(0.10)
    static let clayBorder = Color(red: 0.808, green: 0.325, blue: 0.176).opacity(0.28)
    static let paper = Color(red: 0.996, green: 0.992, blue: 0.980)
    static let rail = Color(red: 0.958, green: 0.953, blue: 0.937)
    static let surface = Color.white
    static let surfaceMuted = Color(red: 0.975, green: 0.971, blue: 0.961)
    static let ink = Color(red: 0.155, green: 0.145, blue: 0.135)
    static let inkSecondary = Color(red: 0.43, green: 0.41, blue: 0.39)
    static let mist = Color.black.opacity(0.055)
    static let hairline = Color.black.opacity(0.085)

    static let statusSuccess = Color(red: 0.14, green: 0.49, blue: 0.34)
    static let statusWarning = Color(red: 0.77, green: 0.46, blue: 0.10)
    static let statusDanger = Color(red: 0.74, green: 0.22, blue: 0.22)
    static let statusInfo = Color(red: 0.24, green: 0.48, blue: 0.56)
}

struct RailButton: ButtonStyle {
    var selected = false
    var accent = false
    var compact = false
    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration, selected: selected, accent: accent, compact: compact)
    }
    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        let selected: Bool
        let accent: Bool
        let compact: Bool
        @LocalState private var hover = false
        var body: some View {
            let bg: Color = if selected {
                accent ? .claySoft : Color.black.opacity(0.07)
            } else if configuration.isPressed {
                Color.black.opacity(0.075)
            } else if hover {
                Color.black.opacity(0.042)
            } else {
                .clear
            }
            configuration.label
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 10)
                .frame(minHeight: compact ? 31 : 35)
                .background(bg, in: RoundedRectangle(cornerRadius: 8))
                .overlay {
                    if selected && accent {
                        RoundedRectangle(cornerRadius: 8).stroke(Color.clayBorder, lineWidth: 1)
                    }
                }
                .contentShape(Rectangle())
                .onHover { hover = $0 }
                .animation(.easeOut(duration: 0.12), value: hover)
        }
    }
}

struct ToolbarIconStyle: ButtonStyle {
    var active = false
    func makeBody(configuration: Configuration) -> some View {
        IconLabel(configuration: configuration, active: active)
    }
    private struct IconLabel: View {
        let configuration: ButtonStyle.Configuration
        let active: Bool
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.system(size: 13.5, weight: active ? .semibold : .regular))
                .foregroundStyle(active ? Color.clay : Color.ink.opacity(hover ? 0.95 : 0.72))
                .frame(width: 28, height: 28)
                .background(
                    active ? Color.claySoft : (hover || configuration.isPressed ? Color.mist : .clear),
                    in: RoundedRectangle(cornerRadius: 7)
                )
                .contentShape(Rectangle())
                .onHover { hover = $0 }
        }
    }
}

struct SoftPillStyle: ButtonStyle {
    var active = false
    var tint: Color = .clay
    func makeBody(configuration: Configuration) -> some View {
        Pill(configuration: configuration, active: active, tint: tint)
    }
    private struct Pill: View {
        let configuration: ButtonStyle.Configuration
        let active: Bool
        let tint: Color
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.callout)
                .foregroundStyle(active ? tint : Color.ink.opacity(hover ? 0.95 : 0.76))
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    active ? tint.opacity(0.11) : (hover || configuration.isPressed ? Color.black.opacity(0.055) : Color.black.opacity(0.025)),
                    in: Capsule()
                )
                .overlay(
                    Capsule().stroke(active ? tint.opacity(0.28) : Color.hairline.opacity(hover ? 1 : 0.7), lineWidth: 1)
                )
                .contentShape(Capsule())
                .onHover { hover = $0 }
        }
    }
}

struct StatusPill: View {
    let text: String
    var tint: Color = .inkSecondary
    var icon: String? = nil

    var body: some View {
        HStack(spacing: 4) {
            if let icon { Image(systemName: icon).font(.caption2) }
            Text(text)
        }
        .font(.caption.weight(.medium))
        .foregroundStyle(tint)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(tint.opacity(0.10), in: Capsule())
        .fixedSize()
    }
}

struct SurfaceCard<Content: View>: View {
    var padding: CGFloat = 14
    var radius: CGFloat = 12
    var background: Color = .surface
    var border: Color = .hairline
    @ViewBuilder let content: () -> Content

    var body: some View {
        content()
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(background, in: RoundedRectangle(cornerRadius: radius))
            .overlay(RoundedRectangle(cornerRadius: radius).stroke(border, lineWidth: 1))
    }
}

struct BreadcrumbBar<Trailing: View>: View {
    let backTitle: String
    let title: String
    var subtitle: String? = nil
    let onBack: () -> Void
    @ViewBuilder let trailing: () -> Trailing

    init(backTitle: String, title: String, subtitle: String? = nil, onBack: @escaping () -> Void, @ViewBuilder trailing: @escaping () -> Trailing = { EmptyView() }) {
        self.backTitle = backTitle
        self.title = title
        self.subtitle = subtitle
        self.onBack = onBack
        self.trailing = trailing
    }

    var body: some View {
        HStack(spacing: 10) {
            Button(action: onBack) {
                HStack(spacing: 4) {
                    Image(systemName: "chevron.left").font(.caption.weight(.semibold))
                    Text(backTitle)
                }
                .font(.callout.weight(.medium))
                .foregroundStyle(Color.clay)
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(Color.claySoft, in: Capsule())
            }.buttonStyle(.plain)
            Image(systemName: "chevron.right").font(.caption2).foregroundStyle(.tertiary)
            VStack(alignment: .leading, spacing: 1) {
                Text(title).font(.headline).lineLimit(1)
                if let subtitle, !subtitle.isEmpty {
                    Text(subtitle).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer()
            trailing()
        }
        .padding(.bottom, 6)
    }
}

struct SectionHeading: View {
    let title: String
    var subtitle: String? = nil
    var body: some View {
        VStack(alignment: .leading, spacing: 3) {
            Text(title).font(.headline)
            if let subtitle, !subtitle.isEmpty {
                Text(subtitle).font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

struct CopyButton: View {
    let text: String
    var label: String? = nil
    @LocalState private var copied = false

    var body: some View {
        Button {
            NSPasteboard.general.clearContents()
            copied = NSPasteboard.general.setString(text, forType: .string)
            Task { try? await Task.sleep(for: .seconds(1.5)); copied = false }
        } label: {
            HStack(spacing: 4) {
                Image(systemName: copied ? "checkmark" : "doc.on.doc")
                if let label {
                    Text(copied ? "已复制" : label)
                }
            }
            .padding(.horizontal, label == nil ? 4 : 7)
            .padding(.vertical, 3)
            .background(label == nil ? .clear : Color.mist.opacity(0.65), in: Capsule())
        }
        .buttonStyle(.plain)
        .foregroundStyle(copied ? Color.statusSuccess : Color.inkSecondary)
        .help(copied ? "已复制" : "复制")
        .accessibilityLabel(copied ? "已复制" : "复制")
    }
}

import SwiftUI

extension Color {
    private static func adaptive(_ light: Int, _ dark: Int) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let rgb = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua ? dark : light
            return NSColor(srgbRed: CGFloat(rgb >> 16) / 255, green: CGFloat((rgb >> 8) & 255) / 255,
                           blue: CGFloat(rgb & 255) / 255, alpha: 1)
        })
    }
    static let clay = adaptive(0xce532d, 0xf18158)
    static let claySoft = clay.opacity(0.10)
    static let clayBorder = clay.opacity(0.28)
    static let paper = adaptive(0xfefdfa, 0x1c1c1e)
    static let rail = adaptive(0xf4f3ef, 0x161618)
    static let surface = adaptive(0xffffff, 0x272729)
    static let surfaceMuted = adaptive(0xf9f8f5, 0x232325)
    static let ink = adaptive(0x282522, 0xf3f2ef)
    static let inkSecondary = adaptive(0x6e6963, 0xbbb8b4)
    static let mist = ink.opacity(0.065)
    static let hairline = ink.opacity(0.115)
    static let statusSuccess = adaptive(0x247d57, 0x64c797)
    static let statusWarning = adaptive(0xc47519, 0xe9b15e)
    static let statusDanger = adaptive(0xbd3838, 0xff8181)
    static let statusInfo = adaptive(0x3d7a8f, 0x77bdd5)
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
                accent ? .claySoft : Color.ink.opacity(0.07)
            } else if configuration.isPressed {
                Color.ink.opacity(0.075)
            } else if hover {
                Color.ink.opacity(0.042)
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

/// 会话里的下拉选择器。权限、模型、工作目录和接收助手共用同一种尺寸、背景和箭头。
struct SelectorPill: ViewModifier {
    var emphasized = false
    var tint: Color = .inkSecondary

    func body(content: Content) -> some View {
        content
            .font(.system(size: 12.5, weight: .medium))
            .lineLimit(1)
            .foregroundStyle(emphasized ? tint : Color.inkSecondary)
            .padding(.horizontal, 9)
            .frame(minHeight: 28)
            .background(emphasized ? tint.opacity(0.13) : Color.mist.opacity(0.7), in: Capsule())
            .overlay(
                Capsule().stroke(emphasized ? tint.opacity(0.30) : Color.hairline.opacity(0.85), lineWidth: 1)
            )
            .contentShape(Capsule())
    }
}

extension View {
    func selectorPill(emphasized: Bool = false, tint: Color = .inkSecondary) -> some View {
        modifier(SelectorPill(emphasized: emphasized, tint: tint))
    }
}

/// 画在胶囊里的下拉箭头，避免系统菜单把箭头推到控件另一端。
struct MenuChevron: View {
    var body: some View {
        Image(systemName: "chevron.down")
            .font(.system(size: 7.5, weight: .semibold))
            .foregroundStyle(.tertiary)
            .accessibilityHidden(true)
    }
}

/// 侧栏行尾的小图标按钮。悬停时出现底色，与整行的高亮区分开。
struct SidebarIconStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration)
    }
    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(Color.ink.opacity(hover || configuration.isPressed ? 0.85 : 0.5))
                .frame(width: 22, height: 22)
                .background(
                    hover || configuration.isPressed ? Color.ink.opacity(0.085) : .clear,
                    in: RoundedRectangle(cornerRadius: 6)
                )
                .contentShape(RoundedRectangle(cornerRadius: 6))
                .onHover { hover = $0 }
        }
    }
}

/// 菜单形式的行尾图标。系统菜单不套用按钮样式，这里自带常驻底色。
struct SidebarIconLabel: View {
    let name: String
    var body: some View {
        Image(systemName: name)
            .font(.system(size: 11.5, weight: .semibold))
            .foregroundStyle(Color.ink.opacity(0.62))
            .frame(width: 22, height: 22)
            .background(Color.ink.opacity(0.05), in: RoundedRectangle(cornerRadius: 6))
            .contentShape(RoundedRectangle(cornerRadius: 6))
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

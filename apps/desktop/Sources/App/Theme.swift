import SwiftUI

enum Motion: Double {
    case press = 0.08, hover = 0.10, page = 0.12, state = 0.15, disclosure = 0.18, panel = 0.22

    static var attachment: AnyTransition {
        .scale(scale: 0.92).combined(with: .opacity)
    }

    func animation(reduced: Bool) -> Animation? {
        guard !reduced else { return nil }
        return self == .panel ? .easeInOut(duration: rawValue) : .easeOut(duration: rawValue)
    }
}

private struct MotionChange<Value: Equatable>: ViewModifier {
    @Environment(\.accessibilityReduceMotion) private var reduced
    let kind: Motion
    let value: Value

    func body(content: Content) -> some View {
        content.animation(kind.animation(reduced: reduced), value: value)
    }
}

extension View {
    func motion<Value: Equatable>(_ kind: Motion, value: Value) -> some View {
        modifier(MotionChange(kind: kind, value: value))
    }
}

struct PressFeedback: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .opacity(configuration.isPressed ? 0.72 : 1)
            .motion(.press, value: configuration.isPressed)
    }
}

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
    /// 黏土色实底上的文字：浅色模式用白，深色模式用深棕，保证两种外观都有对比度。
    static let onClay = adaptive(0xffffff, 0x2b1509)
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
    var selection: Namespace.ID?
    var horizontalInset: CGFloat = 10
    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration, selected: selected, accent: accent, compact: compact,
            selection: selection, horizontalInset: horizontalInset)
    }
    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        let selected: Bool
        let accent: Bool
        let compact: Bool
        let selection: Namespace.ID?
        let horizontalInset: CGFloat
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false
        var body: some View {
            let bg: Color = if selected && selection == nil {
                accent ? .claySoft : Color.ink.opacity(0.07)
            } else if configuration.isPressed {
                Color.ink.opacity(0.075)
            } else if hover && isEnabled {
                Color.ink.opacity(0.042)
            } else {
                .clear
            }
            configuration.label
                .lineLimit(1)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, horizontalInset)
                .frame(minHeight: compact ? 31 : 35)
                .background(bg, in: RoundedRectangle(cornerRadius: 8))
                .background {
                    if selected, let selection {
                        RoundedRectangle(cornerRadius: 8).fill(Color.ink.opacity(0.07))
                            .matchedGeometryEffect(id: "selectedChat", in: selection)
                    }
                }
                .motion(.state, value: selected)
                .overlay {
                    if selected && accent {
                        RoundedRectangle(cornerRadius: 8).stroke(Color.clayBorder, lineWidth: 1)
                    }
                }
                .contentShape(Rectangle())
                .opacity(isEnabled ? 1 : 0.6)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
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
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.system(size: 13.5, weight: active ? .semibold : .regular))
                .foregroundStyle(active ? Color.clay : Color.ink.opacity(hover && isEnabled ? 0.95 : 0.72))
                .frame(width: 28, height: 28)
                .background(
                    active ? Color.claySoft : (isEnabled && (hover || configuration.isPressed) ? Color.mist : .clear),
                    in: RoundedRectangle(cornerRadius: 7)
                )
                .contentShape(Rectangle())
                .opacity(isEnabled ? 1 : 0.45)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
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
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.callout)
                .foregroundStyle(active ? tint : Color.ink.opacity(hover && isEnabled ? 0.95 : 0.76))
                .padding(.horizontal, 10)
                .padding(.vertical, 5)
                .background(
                    active ? tint.opacity(0.11) : (isEnabled && (hover || configuration.isPressed) ? Color.black.opacity(0.055) : Color.black.opacity(0.025)),
                    in: Capsule()
                )
                .overlay(
                    Capsule().stroke(active ? tint.opacity(0.28) : Color.hairline.opacity(hover && isEnabled ? 1 : 0.7), lineWidth: 1)
                )
                .contentShape(Capsule())
                .opacity(isEnabled ? 1 : 0.45)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
        }
    }
}

/// 应用内主操作按钮：黏土色实底胶囊，替代系统蓝色默认按钮，保持暖色调一致。
struct PrimaryPillStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        Pill(configuration: configuration)
    }
    private struct Pill: View {
        let configuration: ButtonStyle.Configuration
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.callout.weight(.medium))
                .foregroundStyle(Color.onClay)
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .background(
                    Color.clay.opacity(!isEnabled ? 0.45 : (configuration.isPressed ? 0.82 : (hover ? 0.92 : 1))),
                    in: Capsule()
                )
                .contentShape(Capsule())
                .opacity(isEnabled ? 1 : 0.7)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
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
            Text(text).contentTransition(.opacity)
        }
        .font(.caption.weight(.medium))
        .foregroundStyle(tint)
        .padding(.horizontal, 8)
        .padding(.vertical, 3)
        .background(tint.opacity(0.10), in: Capsule())
        .motion(.state, value: text)
        .fixedSize()
    }
}

/// 会话里的下拉选择器。权限、模型、工作目录共用同一种尺寸、背景和箭头。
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

/// 输入栏控件：默认透明，悬停或弹层打开时才显示浅灰圆角底，不用胶囊描边。
struct ComposerControlStyle: ButtonStyle {
    var open = false
    var emphasized = false
    var tint: Color = .inkSecondary

    func makeBody(configuration: Configuration) -> some View {
        Control(configuration: configuration, open: open, emphasized: emphasized, tint: tint)
    }

    private struct Control: View {
        let configuration: ButtonStyle.Configuration
        let open: Bool
        let emphasized: Bool
        let tint: Color
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false

        var body: some View {
            let active = isEnabled && (open || hover || configuration.isPressed)
            configuration.label
                .padding(.horizontal, 8)
                .frame(minHeight: 29)
                .background(
                    emphasized ? tint.opacity(active ? 0.14 : 0.09) : (active ? Color.ink.opacity(0.065) : Color.clear),
                    in: RoundedRectangle(cornerRadius: 8, style: .continuous)
                )
                .contentShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .opacity(isEnabled ? 1 : 0.45)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
        }
    }
}

/// 自定义弹出菜单的行样式：圆角浅灰悬停，无选中铺色。
struct PickerRowStyle: ButtonStyle {
    var radius: CGFloat = 7

    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration, radius: radius)
    }

    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        let radius: CGFloat
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false

        var body: some View {
            configuration.label
                .background(
                    isEnabled ? (configuration.isPressed ? Color.ink.opacity(0.08)
                        : (hover ? Color.ink.opacity(0.05) : Color.clear)) : Color.clear,
                    in: RoundedRectangle(cornerRadius: radius, style: .continuous)
                )
                .contentShape(Rectangle())
                .opacity(isEnabled ? 1 : 0.45)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
        }
    }
}

/// 画在胶囊里的下拉箭头，避免系统菜单把箭头推到控件另一端。
struct MenuChevron: View {
    var body: some View {
        Image(systemName: "chevron.down")
            .font(.system(size: 9, weight: .medium))
            .foregroundStyle(Color.inkSecondary.opacity(0.85))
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
        @Environment(\.isEnabled) private var isEnabled
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .font(.system(size: 11.5, weight: .semibold))
                .foregroundStyle(Color.ink.opacity(isEnabled && (hover || configuration.isPressed) ? 0.85 : 0.5))
                .frame(width: 22, height: 22)
                .background(
                    isEnabled && (hover || configuration.isPressed) ? Color.ink.opacity(0.085) : .clear,
                    in: RoundedRectangle(cornerRadius: 6)
                )
                .contentShape(RoundedRectangle(cornerRadius: 6))
                .opacity(isEnabled ? 1 : 0.45)
                .onHover { hover = isEnabled ? $0 : false }
                .motion(.hover, value: hover)
                .motion(.press, value: configuration.isPressed)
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

/// 整行可点的折叠块。系统 DisclosureGroup 只有小三角能命中，这里换成整行按钮。
struct RowDisclosure<Label: View, Content: View>: View {
    @Binding var expanded: Bool
    let label: () -> Label
    let content: () -> Content

    init(expanded: Binding<Bool>, @ViewBuilder label: @escaping () -> Label, @ViewBuilder content: @escaping () -> Content) {
        self._expanded = expanded
        self.label = label
        self.content = content
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                expanded.toggle()
            } label: {
                HStack(spacing: 7) {
                    Image(systemName: "chevron.right")
                        .font(.system(size: 9.5, weight: .semibold))
                        .foregroundStyle(Color.inkSecondary)
                        .rotationEffect(.degrees(expanded ? 90 : 0))
                        .frame(width: 12)
                        .accessibilityHidden(true)
                    label()
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(expanded ? "已展开" : "已收起")
            .accessibilityHint(expanded ? "收起" : "展开")
            if expanded { content().transition(.opacity) }
        }
        .motion(.disclosure, value: expanded)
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
    @LocalState private var copyCount = 0

    var body: some View {
        Button {
            NSPasteboard.general.clearContents()
            copied = NSPasteboard.general.setString(text, forType: .string)
            copyCount += 1
        } label: {
            HStack(spacing: 4) {
                Image(systemName: copied ? "checkmark" : "doc.on.doc")
                    .frame(width: 16)
                    .contentTransition(.opacity)
                if let label {
                    ZStack {
                        Text(label).opacity(copied ? 0 : 1)
                        Text("已复制").opacity(copied ? 1 : 0)
                    }
                }
            }
            .padding(.horizontal, label == nil ? 4 : 7)
            .padding(.vertical, 3)
            .background(label == nil ? .clear : Color.mist.opacity(0.65), in: Capsule())
        }
        .buttonStyle(PressFeedback())
        .task(id: copyCount) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(1.5))
            if !Task.isCancelled { copied = false }
        }
        .foregroundStyle(copied ? Color.statusSuccess : Color.inkSecondary)
        .motion(.state, value: copied)
        .help(copied ? "已复制" : "复制")
        .accessibilityLabel(copied ? "已复制" : "复制")
    }
}

import SwiftUI
import AppKit

/// 仅占用自己的侧栏。宽度不足时悬浮，收起后主界面恢复原有宽度。
struct CompanionHost: ViewModifier {
    @StateObject private var companion: CompanionController
    @Environment(\.scenePhase) private var phase
    init(store: Workspace) { _companion = StateObject(wrappedValue: CompanionController(store: store)) }

    func body(content: Content) -> some View {
        GeometryReader { geometry in
            let w = geometry.size.width
            let h = geometry.size.height
            let width = min(400, max(350, w * 0.3))
            let docked = w >= width + 825
            let shown = !companion.book.collapsed
            ZStack(alignment: .trailing) {
                content
                    .frame(width: shown && docked ? w - width : w, height: h)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if shown {
                    CompanionPanel()
                        .environmentObject(companion).environmentObject(companion.audio)
                        .frame(width: width, height: h)
                        .shadow(color: .black.opacity(docked ? 0 : 0.11), radius: 20, x: -5)
                        .transition(.move(edge: .trailing).combined(with: .opacity))
                } else {
                    CompanionDock(height: h)
                        .environmentObject(companion).environmentObject(companion.audio)
                        .transition(.opacity)
                }
            }
            .motion(.panel, value: shown)
        }
        .task { await companion.connect() }
        .onChange(of: phase) { _, value in companion.setForeground(value == .active) }
        .onDisappear { companion.disconnect() }
    }
}

private struct CompanionDock: View {
    @EnvironmentObject private var assistant: CompanionController
    @LocalState private var hovering = false
    @GestureState private var travel: CGFloat = 0
    let height: CGFloat

    var body: some View {
        let rest = assistant.book.dockTop ? -height / 2 + 123 : height / 2 - 196
        HStack(spacing: 6) {
            if let cue = assistant.cue, !assistant.book.quiet {
                HStack(spacing: 8) {
                    Button { assistant.toggle() } label: {
                        Text(cue.text).lineLimit(3).multilineTextAlignment(.leading)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                    .buttonStyle(.plain)
                    YuzuIcon(symbol: "xmark", label: "忽略这次提醒", size: 10) { assistant.cue = nil }
                }
                .font(.callout).frame(maxWidth: 198).padding(12)
                .background(Color.surface, in: RoundedRectangle(cornerRadius: 16))
                .overlay(RoundedRectangle(cornerRadius: 16).stroke(Color.hairline))
                .shadow(color: .black.opacity(0.07), radius: 7, y: 3)
            }
            Button { assistant.toggle() } label: {
                YuzuFace(size: hovering ? 76 : 68)
                    .padding(.vertical, 4)
                    .background(Circle().fill(Color.paper).shadow(color: .black.opacity(0.11), radius: 7, y: 2))
                    .overlay(alignment: .topTrailing) {
                        if assistant.unread || assistant.cue != nil {
                            Circle().fill(Color.clay).frame(width: 11, height: 11)
                                .overlay(Circle().stroke(Color.paper, lineWidth: 2)).offset(x: -3, y: 4)
                        }
                    }
                    .frame(width: 80, height: 86).contentShape(Rectangle())
            }
            .buttonStyle(.plain).onHover { hovering = $0 }
            .help("和小柚聊聊 · 上下拖动换个位置").accessibilityLabel("打开小柚")
            .motion(.hover, value: hovering)
            .contextMenu {
                Button(assistant.book.dockTop ? "移到下方" : "移到上方") { assistant.book.dockTop.toggle() }
                Button(assistant.book.quiet ? "恢复主动提醒" : "安静一小时") {
                    if assistant.book.quiet { assistant.setQuiet(.normal) } else { assistant.snooze() }
                }
            }
            .simultaneousGesture(DragGesture(minimumDistance: 8)
                .updating($travel) { value, offset, _ in offset = value.translation.height }
                .onEnded { value in assistant.book.dockTop = rest + value.translation.height < 0 })
        }
        .foregroundStyle(Color.ink)
        .offset(y: min(height / 2 - 60, max(72 - height / 2, rest + travel)))
        .padding(.trailing, 9)
    }
}

private enum YuzuFrames {
    static let portraits: [NSImage] = {
        let folder = CompanionVoicePipe.resources
        guard let image = NSImage(contentsOf: folder.appendingPathComponent("Xiaoyou.png")),
              let cg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
        let w = cg.width / 2, h = cg.height / 2
        return (0...3).compactMap { i in
            let rect = CGRect(x: i % 2 * w, y: i / 2 * h, width: w, height: h)
            guard let frame = cg.cropping(to: rect) else { return nil }
            return NSImage(cgImage: frame, size: NSSize(width: w, height: h))
        }
    }()
}

struct YuzuFace: View {
    @EnvironmentObject private var assistant: CompanionController
    @EnvironmentObject private var audio: CompanionAudio
    @Environment(\.accessibilityReduceMotion) private var reduce
    @Environment(\.scenePhase) private var phase
    let size: CGFloat
    var expressive = false
    private var face: Int {
        if audio.stage == .speaking || expressive { return 2 }
        if assistant.thinking != nil || audio.active || assistant.scene.phase == .working { return 1 }
        if assistant.sleeping || (assistant.book.collapsed && assistant.book.quiet) { return 3 }
        return 0
    }
    var body: some View {
        TimelineView(.animation(minimumInterval: 1.0 / 18.0, paused: reduce || phase != .active)) { clock in
            let time = reduce ? 0.0 : clock.date.timeIntervalSinceReferenceDate
            let bounce = sin(time * 2) * size * 0.011 + audio.level * size * 0.035
            Group {
                if YuzuFrames.portraits.indices.contains(face) {
                    Image(nsImage: YuzuFrames.portraits[face])
                        .resizable().interpolation(.high).aspectRatio(contentMode: .fit)
                } else {
                    Image(systemName: "leaf.circle.fill").resizable().foregroundStyle(Color.clay)
                }
            }
            .offset(y: -bounce).frame(width: size, height: size)
        }
        .accessibilityHidden(true)
    }
}

struct YuzuIcon: View {
    let symbol: String
    let label: String
    var size: CGFloat = 15
    var on = false
    let action: () -> Void
    @LocalState private var hover = false
    var body: some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: size, weight: .medium))
                .foregroundStyle(on ? Color.clay : Color.inkSecondary)
                .frame(width: size + 14, height: size + 14)
                .background(on ? Color.claySoft : (hover ? Color.mist : .clear), in: Circle())
                .contentShape(Rectangle())
        }
        .buttonStyle(PressFeedback()).help(label).accessibilityLabel(label)
        .onHover { hover = $0 }
    }
}

struct YuzuActionStyle: ButtonStyle {
    var primary = false
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.system(size: 13, weight: .medium))
            .foregroundStyle(primary ? Color.white : Color.ink)
            .padding(.horizontal, 13).frame(height: 33)
            .background(primary ? Color(red: 0.82, green: 0.34, blue: 0.15) : Color.surface, in: Capsule())
            .overlay(Capsule().stroke(primary ? .clear : Color.hairline))
            .opacity(enabled ? (configuration.isPressed ? 0.74 : 1) : 0.48)
    }
}

struct CompanionPanel: View {
    @EnvironmentObject private var assistant: CompanionController
    @EnvironmentObject private var audio: CompanionAudio
    @Environment(\.colorScheme) private var colors
    var body: some View {
        VStack(spacing: 0) {
            bar.padding(.horizontal, 17).frame(height: 66)
            if assistant.page == .talk { CompanionConversation() }
            else if assistant.page == .memories { CompanionNotes() }
            else if assistant.page == .preferences { CompanionPreferences() }
            else if assistant.page == .handoff { CompanionTaskEditor() }
            if let issue = audio.issue ?? assistant.issue {
                HStack(spacing: 7) {
                    Image(systemName: "info.circle").foregroundStyle(Color.statusWarning)
                    Text(issue).font(.callout).lineLimit(4)
                    Spacer(minLength: 0)
                    if assistant.retryable && !assistant.busy && assistant.page == .talk {
                        Button("重试") { assistant.retry() }.buttonStyle(.plain).foregroundStyle(Color.clay)
                    }
                    YuzuIcon(symbol: "xmark", label: "关闭提示", size: 11) { audio.issue = nil; assistant.issue = nil }
                }.padding(12).background(Color.statusWarning.opacity(0.08))
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .background {
            LinearGradient(colors: [Color.orange.opacity(colors == .dark ? 0.085 : 0.075),
                                    Color.paper.opacity(0.15), Color.surfaceMuted],
                           startPoint: .top, endPoint: .bottom)
                .background(Color.paper).ignoresSafeArea()
        }
        .overlay(alignment: .leading) { Rectangle().fill(Color.hairline).frame(width: 1).ignoresSafeArea() }
        .tint(Color.clay).foregroundStyle(Color.ink)
    }

    private var bar: some View {
        HStack(spacing: 6) {
            if assistant.page != .talk {
                YuzuIcon(symbol: "chevron.left", label: "返回聊天") { assistant.show(.talk) }
                    .disabled(assistant.sending)
                Text(assistant.page == .memories ? "记忆本" : assistant.page == .handoff ? "交给 Agent" : "陪伴设置")
                    .font(.system(size: 16, weight: .semibold))
                Spacer()
            } else {
                if !assistant.book.lines.isEmpty { YuzuFace(size: 45).padding(.trailing, 2) }
                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 7) {
                        Text("小柚").font(.system(size: 17, weight: .bold))
                        Circle().fill(assistant.models.isEmpty ? Color.statusWarning : Color.statusSuccess)
                            .frame(width: 6, height: 6)
                    }
                    Text(assistant.label).font(.system(size: 11)).foregroundStyle(Color.inkSecondary).lineLimit(1)
                }
                Spacer(minLength: 0)
                YuzuIcon(symbol: assistant.book.readAloud ? "speaker.wave.2.fill" : "speaker.slash",
                          label: assistant.book.readAloud ? "关闭自动朗读" : "自动朗读回复", on: assistant.book.readAloud) {
                    assistant.book.readAloud.toggle()
                    if !assistant.book.readAloud && audio.playing { audio.stop() }
                }
                YuzuIcon(symbol: "book.closed", label: "记忆本") { assistant.show(.memories) }
                YuzuIcon(symbol: "slider.horizontal.3", label: "陪伴设置") { assistant.show(.preferences) }
            }
            YuzuIcon(symbol: "sidebar.right", label: "收起小柚") { assistant.toggle() }.disabled(assistant.sending)
        }
    }
}

import SwiftUI
import AppKit

/// 常规对话和项目任务共用同一阅读宽度。投递、轮次归并和发送对象由各自控制器管理。
enum RoomLayout {
    static let measure: CGFloat = 728
    static let inset: CGFloat = 24
}

struct FreeDiscussionToggle: View {
    @Binding var enabled: Bool
    let count: Int
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 10) {
                Toggle("自由讨论", isOn: $enabled)
                    .toggleStyle(.switch).controlSize(.small).fixedSize()
                Text(enabled ? "被 @ 的成员接话，无人点名时由主持人综合" : "允许成员主动 @ 其他人接话")
                    .font(.callout).foregroundStyle(Color.inkSecondary)
            }
            if enabled {
                Text(RoomContinuation.budget(count) + "。单独追问只回复一次。")
                    .font(.caption).foregroundStyle(Color.inkSecondary).fixedSize(horizontal: false, vertical: true)
            }
        }
    }
}

/// 展示主动发言与定向回应的区别，不把成员间的提问画成用户消息。
struct ExchangeLabel: View {
    let seat: Int
    let target: Int?
    let names: [String]
    var body: some View {
        HStack(spacing: 5) {
            Text("第 \(seat + 1) 席")
            if let target, names.indices.contains(target) {
                Image(systemName: "arrow.right")
                Text("@\(names[target]) · 第 \(target + 1) 席")
            }
        }.font(.caption).lineLimit(1).foregroundStyle(Color.clay)
    }
}

extension View {
    func roomHighlight(_ selected: Bool) -> some View {
        overlay(alignment: .leading) {
            if selected {
                Capsule().fill(Color.clay).frame(width: 2).offset(x: -12)
            }
        }
    }
}

struct RoomTranscript<ID: Hashable, Content: View>: View {
    @Binding var reading: RoomReading<ID>
    @ViewBuilder let content: () -> Content
    @LocalState private var frame = DisplayUpdate()

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 20) { content() }
                    .frame(maxWidth: RoomLayout.measure)
                    .padding(.horizontal, RoomLayout.inset).padding(.vertical, 24)
                    .frame(maxWidth: .infinity)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { _ in
                        position(proxy)
                    }
            }
            // 第一次展开时前面的 Markdown 还在异步测高。仅在跳转后的短窗口响应尺寸变化，
            // 每帧至多定位一次，手动滚动立即接管，后续流式更新不会抢回阅读位置。
            .task(id: reading.destination) {
                guard let id = reading.destination else { return }
                position(proxy)
                try? await Task.sleep(for: .milliseconds(600))
                guard !Task.isCancelled, reading.destination == id else { return }
                finish()
            }
            .onReceive(NotificationCenter.default.publisher(for: NSScrollView.willStartLiveScrollNotification)) { _ in finish() }
            .onDisappear { frame.cancel() }
        }
    }

    private func position(_ proxy: ScrollViewProxy) {
        guard let id = reading.destination else { return }
        frame.submit {
            if reading.destination == id { proxy.scrollTo(id, anchor: .top) }
        }
    }

    private func finish() {
        guard reading.destination != nil else { return }
        frame.cancel()
        reading.destination = nil
    }
}

struct RoomQuestion: View {
    let text: String

    var body: some View {
        HStack {
            Spacer(minLength: 32)
            Text(verbatim: text)
                .font(.system(size: 15)).lineSpacing(4).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.vertical, 11).padding(.horizontal, 16)
                .background(Color.mist, in: UnevenRoundedRectangle(
                    topLeadingRadius: 15, bottomLeadingRadius: 15, bottomTrailingRadius: 5, topTrailingRadius: 15))
        }
    }
}

/// 这一行同时是进度指示和发言目录。失败、中断与审批中的回复不提供折叠入口。
struct RoomRoundBar: View {
    let seats: [Int]
    let anonymous: Bool
    let title: String
    let opened: Bool
    var toggle: (() -> Void)?
    var compare: (() -> Void)?

    var body: some View {
        HStack(spacing: 12) {
            if let toggle {
                Button(action: toggle) {
                    HStack(spacing: 6) {
                        caption
                        Image(systemName: opened ? "chevron.down" : "chevron.right")
                            .font(.system(size: 10, weight: .medium))
                    }
                }
                .buttonStyle(PressFeedback())
                .accessibilityLabel((opened ? "收起 " : "展开 ") + title)
                .help(opened ? "收起成员原文" : "查看成员原文")
            } else {
                caption
            }
            Rectangle().fill(Color.hairline).frame(height: 1)
            if let compare {
                Button(action: compare) {
                    Label("并排对照", systemImage: "rectangle.split.2x1")
                }.buttonStyle(.plain).fixedSize()
            }
        }
        .font(.callout).foregroundStyle(Color.inkSecondary).frame(minHeight: 28)
    }

    private var caption: some View {
        HStack(spacing: 8) {
            HStack(spacing: -5) {
                ForEach(Array(seats.enumerated()), id: \.offset) { i, seat in
                    RoomSeal(index: seat, size: 21, mask: anonymous ? String("ABCD".dropFirst(i).prefix(1)) : nil)
                        .overlay(Circle().stroke(Color.paper, lineWidth: 1.5))
                }
            }
            Text(title).lineLimit(1).fixedSize()
        }
    }
}

/// 单条回复和整轮各自折叠。并排对照、待处理的回复保留原始标题。
struct RoomAnswerHeader<Content: View>: View {
    let folded: Bool
    let toggle: (() -> Void)?
    @ViewBuilder let content: () -> Content

    var body: some View {
        if let toggle {
            Button(action: toggle) {
                HStack(spacing: 9) {
                    content()
                    Image(systemName: folded ? "chevron.right" : "chevron.down")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(Color.inkSecondary).frame(width: 18, height: 24)
                        .accessibilityHidden(true)
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(PressFeedback())
            .help(folded ? "展开这条回复" : "收起这条回复")
            .accessibilityValue(folded ? "已收起" : "已展开")
        } else {
            HStack(spacing: 9) { content() }
        }
    }
}

struct RoomAnswerPreview: View {
    let reply: MarkdownBody
    let expand: () -> Void

    private var excerpt: String {
        // 用正文的可见文字，合并标题和首段，避免 Markdown 标记或空行占满预览。
        var text = ""
        for block in reply.blocks {
            let part = block.visibleText.prefix(240).split(whereSeparator: \.isWhitespace).joined(separator: " ")
            guard !part.isEmpty else { continue }
            if !text.isEmpty { text += "  " }
            text += part
            if text.count >= 240 { break }
        }
        return text.isEmpty ? "展开查看原文" : text
    }

    var body: some View {
        Button(action: expand) {
            Text(verbatim: excerpt)
                .font(.callout).foregroundStyle(Color.inkSecondary)
                .lineLimit(2).lineSpacing(3).multilineTextAlignment(.leading)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
        }
        .buttonStyle(PressFeedback()).help("展开这条回复")
    }
}

struct RoomComposer<Trailing: View>: View {
    @Binding var reply: RoomReply
    let seats: [String]
    let placeholder: String
    let enabled: Bool
    let send: () -> Void
    @ViewBuilder let trailing: () -> Trailing
    @FocusState private var focused: Bool
    @LocalState private var editingQuote = false

    private var canSend: Bool { enabled && reply.valid }

    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            if !reply.quote.isEmpty { quotation }
            TextField(placeholder, text: $reply.text, axis: .vertical)
                .textFieldStyle(.plain).lineLimit(2...6).font(.system(size: 15))
                .accessibilityLabel(placeholder).focused($focused)
                .onKeyPress(.return, phases: .down) { key in
                    let editor = NSApp.keyWindow?.firstResponder as? NSTextView
                    guard key.modifiers.isDisjoint(with: [.command, .option, .control]),
                          editor?.hasMarkedText() != true else { return .ignored }
                    if key.modifiers.contains(.shift) {
                        guard let editor else { return .ignored }
                        editor.insertNewlineIgnoringFieldEditor(nil)
                        return .handled
                    }
                    if canSend { send() }
                    return .handled
                }
            HStack(spacing: 13) {
                Menu {
                    Button("全体成员") { reply.target = nil }
                    Divider()
                    ForEach(seats.indices, id: \.self) { i in
                        Button(seats[i]) { reply.target = i }
                    }
                } label: {
                    Label(recipient, systemImage: "at")
                        .lineLimit(1).truncationMode(.tail)
                }
                .menuStyle(.borderlessButton).fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 200, alignment: .leading).accessibilityLabel("追问对象 · \(recipient)")
                .help("发送给\(recipient)")
                Spacer(minLength: 0)
                if reply.question.unicodeScalars.count > 8000 {
                    Text("含引用最多 8000 字").font(.caption).foregroundStyle(Color.statusDanger)
                } else {
                    trailing()
                }
                Button(action: send) {
                    Image(systemName: "arrow.up").font(.system(size: 14, weight: .bold))
                        .foregroundStyle(.white).frame(width: 30, height: 30)
                        .background(canSend ? Color.clay : Color.inkSecondary.opacity(0.35), in: Circle())
                }
                .buttonStyle(PressFeedback()).disabled(!canSend)
                .keyboardShortcut(.return, modifiers: .command)
                .accessibilityLabel("发送追问").help("回车或 ⌘↩ 发送给所选成员，Shift + 回车换行")
            }
        }
        .padding(.horizontal, 15).padding(.top, 14).padding(.bottom, 10)
        .background(Color.surface, in: RoundedRectangle(cornerRadius: 17))
        .overlay(RoundedRectangle(cornerRadius: 17).stroke(Color.hairline))
        .shadow(color: .black.opacity(0.05), radius: 5, y: 2)
        .frame(maxWidth: RoomLayout.measure)
        .padding(.horizontal, RoomLayout.inset).padding(.top, 8).padding(.bottom, 18)
        .frame(maxWidth: .infinity)
        .onChange(of: reply.focus, initial: true) { _, requested in
            if requested { focused = true; reply.focus = false }
        }
    }

    private var recipient: String {
        guard let i = reply.target else { return "全体成员" }
        return seats.indices.contains(i) ? seats[i] : "请选择成员"
    }

    private var quotation: some View {
        HStack(spacing: 8) {
            Rectangle().fill(Color.clay).frame(width: 2, height: 18)
            Button { editingQuote = true } label: {
                Text(verbatim: reply.quote).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
            }
            .help("查看或编辑引用")
            .popover(isPresented: $editingQuote, arrowEdge: .top) {
                VStack(alignment: .leading, spacing: 12) {
                    Text("编辑本次引用").font(.headline)
                    TextEditor(text: $reply.quote).font(.body).frame(width: 420, height: 180)
                    HStack {
                        Text("只影响本次追问").foregroundStyle(Color.inkSecondary)
                        Spacer()
                        Button("完成") { editingQuote = false }.keyboardShortcut(.defaultAction)
                    }
                }.padding(18)
            }
            Button { reply.quote = "" } label: { Image(systemName: "xmark") }
                .accessibilityLabel("取消引用")
        }.buttonStyle(.plain).font(.callout).foregroundStyle(Color.inkSecondary)
    }
}

/// 保留问题入口，长回复、收起的流程和切换视图都不能遮住需要人处理的事项。
struct RoomAttention: View {
    let title: String
    let action: String
    let open: () -> Void
    var body: some View {
        HStack(spacing: 9) {
            Image(systemName: "exclamationmark.circle")
            Text(title).lineLimit(2).help(title)
            Spacer()
            Button(action, action: open).fixedSize()
        }
        .font(.callout).foregroundStyle(Color.ink)
        .frame(maxWidth: RoomLayout.measure)
        .padding(.horizontal, RoomLayout.inset).padding(.vertical, 8)
        .frame(maxWidth: .infinity).background(Color.claySoft)
    }
}

struct RoomPanelButton<Panel: View>: View {
    let title: String
    let symbol: String
    var iconOnly = false
    @ViewBuilder let panel: (@escaping () -> Void) -> Panel
    @LocalState private var open = false

    var body: some View {
        Button { open.toggle() } label: {
            HStack(spacing: 5) {
                Image(systemName: symbol).font(.system(size: 14))
                if !iconOnly { Text(title).font(.callout.weight(.medium)) }
            }.padding(.horizontal, 6).frame(height: 30)
                .background(open ? Color.mist : .clear, in: RoundedRectangle(cornerRadius: 7))
                .contentShape(Rectangle())
        }.buttonStyle(PressFeedback()).fixedSize().accessibilityLabel(title).help(title)
        .popover(isPresented: $open, arrowEdge: .bottom) {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Text(title).font(.headline)
                    Spacer()
                    Button { open = false } label: { Image(systemName: "xmark") }
                        .buttonStyle(ToolbarIconStyle()).accessibilityLabel("关闭详情")
                }.padding(.horizontal, 16).padding(.top, 10)
                ScrollView {
                    VStack(alignment: .leading, spacing: 14) {
                        panel { open = false }
                    }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
                }.frame(maxHeight: 380)
            }
            .foregroundStyle(Color.ink).frame(width: 442).background(Color.paper)
        }
    }
}

struct RoomMemberLine: View {
    let seat: Int
    let name: String
    let role: String
    let model: String
    var mask: String?

    var body: some View {
        HStack(alignment: .top, spacing: 11) {
            RoomSeal(index: seat, size: 30, mask: mask)
            VStack(alignment: .leading, spacing: 4) {
                Text(name).fontWeight(.medium)
                if !role.isEmpty { Text(role).font(.callout).foregroundStyle(Color.inkSecondary) }
                if !model.isEmpty { Text(model).font(.caption).foregroundStyle(Color.inkSecondary).textSelection(.enabled) }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }.fixedSize(horizontal: false, vertical: true)
    }
}

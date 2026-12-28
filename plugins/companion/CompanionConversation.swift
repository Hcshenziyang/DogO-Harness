import SwiftUI
import AppKit

struct CompanionConversation: View {
    @EnvironmentObject private var assistant: CompanionController
    @EnvironmentObject private var audio: CompanionAudio
    @FocusState private var focused: Bool
    private var empty: Bool { assistant.book.lines.isEmpty && assistant.thinking == nil }

    var body: some View {
        VStack(spacing: 0) {
            if empty {
                GeometryReader { geo in
                    ScrollView {
                        YuzuWelcome(compact: geo.size.height < 420)
                            .frame(maxWidth: .infinity, minHeight: geo.size.height)
                    }.scrollIndicators(.hidden)
                }
            } else {
                timeline
            }
            if let cue = assistant.cue {
                HStack(spacing: 8) {
                    Image(systemName: "sparkle").foregroundStyle(Color.clay)
                    Button { assistant.acceptCue() } label: {
                        VStack(alignment: .leading, spacing: 5) {
                            Text(cue.text).fixedSize(horizontal: false, vertical: true)
                            Text(cue.button).fontWeight(.medium).foregroundStyle(Color.clay)
                        }.multilineTextAlignment(.leading)
                    }.buttonStyle(.plain)
                    Spacer()
                    YuzuIcon(symbol: "xmark", label: "这次先不用", size: 11) { assistant.cue = nil }
                }
                .font(.callout).padding(12).background(Color.claySoft, in: RoundedRectangle(cornerRadius: 14))
                .padding(.horizontal, 16).padding(.top, 8)
            }
            actions.padding(.horizontal, 17).padding(.vertical, 11)
            composer.padding(.horizontal, 15).padding(.bottom, 17)
        }
        .onChange(of: assistant.focus) { _, _ in focused = true }
        .onChange(of: assistant.input) { _, _ in assistant.typed() }
    }

    private var timeline: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 16) {
                    ForEach(assistant.book.lines) { line in
                        YuzuMessage(line: line)
                    }
                    if let purpose = assistant.thinking {
                        if assistant.partial.isEmpty {
                            HStack(spacing: 9) {
                                ProgressView().controlSize(.small)
                                Text(purpose == .reflect || purpose == .correction ? "让我回想一下…" : "我想想…")
                                    .font(.callout).foregroundStyle(Color.inkSecondary)
                            }.padding(.horizontal, 4)
                        } else {
                            Text(verbatim: assistant.partial).font(.system(size: 15)).lineSpacing(4)
                                .fixedSize(horizontal: false, vertical: true).padding(.horizontal, 4)
                        }
                    }
                    Color.clear.frame(height: 1).id("yuzu-tail")
                }.padding(.horizontal, 17).padding(.top, 16)
            }
            .defaultScrollAnchor(.bottom)
            .onChange(of: assistant.book.lines.last?.id) { _, _ in proxy.scrollTo("yuzu-tail", anchor: .bottom) }
            .onChange(of: assistant.partial.count / 30) { _, _ in
                if !assistant.partial.isEmpty { proxy.scrollTo("yuzu-tail", anchor: .bottom) }
            }
        }.overlay(alignment: .top) { Color.hairline.frame(height: 1) }
    }

    private var actions: some View {
        HStack(spacing: 12) {
            Button { assistant.review() } label: { Label("看这一轮", systemImage: "text.quote") }
                .disabled(!assistant.hasPublicTurn)
                .help("预览主会话最近一问一答，发送后才分享给小柚")
            if !empty {
                Button { assistant.reflect() } label: { Label("复盘", systemImage: "arrow.triangle.2.circlepath") }
                    .help("回想小柚的答复，找出可以改进的地方")
            }
            Spacer(minLength: 0)
            Button { assistant.prepareTask() } label: { Label("交给 Agent", systemImage: "paperplane") }
                .help("先核对任务和接收助手，再提交")
        }
        .labelStyle(YuzuCompactLabel()).font(.system(size: 12, weight: .medium)).foregroundStyle(Color.inkSecondary)
        .buttonStyle(.plain).disabled(assistant.busy || audio.continuous || audio.active)
    }

    @ViewBuilder private var composer: some View {
        let hasText = !assistant.input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || assistant.preview != nil
        let capturing = audio.stage == .recording || audio.stage == .asking || audio.stage == .decoding
        VStack(spacing: 11) {
            if let preview = assistant.preview {
                VStack(alignment: .leading, spacing: 5) {
                    HStack {
                        Label("仅这次分享给小柚", systemImage: "text.quote").fontWeight(.medium)
                        Spacer()
                        YuzuIcon(symbol: "xmark", label: "移除摘录", size: 10) { assistant.preview = nil }
                    }.foregroundStyle(Color.clay)
                    ScrollView { Text(verbatim: preview).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading) }
                        .frame(height: 72)
                }
                .foregroundStyle(Color.inkSecondary).font(.callout)
                .padding(10).background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 12))
            }
            if capturing || audio.continuous {
                HStack(spacing: 10) {
                    YuzuWave(level: audio.level)
                    Text(assistant.label).font(.callout)
                    Spacer()
                    if audio.stage == .recording {
                        Button("说完了") { audio.finishListening() }.buttonStyle(.plain).foregroundStyle(Color.clay)
                    }
                }.frame(height: 33)
            } else {
                TextField(assistant.preview == nil ? "和小柚说点什么…" : "想重点看什么？", text: $assistant.input, axis: .vertical)
                    .accessibilityLabel("和小柚聊天").font(.system(size: 15)).lineLimit(2...5)
                    .textFieldStyle(.plain).focused($focused).padding(.horizontal, 3)
                    .onKeyPress(.return, phases: .down) { key in
                        let editor = NSApp.keyWindow?.firstResponder as? NSTextView
                        guard key.modifiers.isDisjoint(with: [.control, .option]), editor?.hasMarkedText() != true else {
                            return .ignored
                        }
                        if key.modifiers.contains(.shift) {
                            editor?.insertNewlineIgnoringFieldEditor(nil)
                        } else if !assistant.busy { assistant.submit() }
                        return .handled
                    }
            }
            HStack(spacing: 7) {
                if audio.continuous {
                    Button { audio.stop() } label: { Label("结束语音聊天", systemImage: "phone.down.fill") }
                        .buttonStyle(.plain).foregroundStyle(Color.statusDanger)
                    Spacer()
                    if audio.playing && !assistant.busy {
                        Button("打断") { audio.listen(conversation: true) }.buttonStyle(YuzuActionStyle())
                    }
                } else {
                    if CompanionVoicePipe.available {
                        Button { audio.listen(conversation: true) } label: {
                            Label("语音聊天", systemImage: "waveform").labelStyle(YuzuCompactLabel())
                                .font(.system(size: 12, weight: .semibold))
                                .foregroundStyle(Color.clay).padding(.horizontal, 10).frame(height: 30)
                                .background(Color.claySoft, in: Capsule())
                        }.buttonStyle(.plain).disabled(assistant.busy || capturing || hasText)
                            .help("本机识别，停顿后自动发给小柚。离开应用即关麦。")
                    }
                    Spacer(minLength: 0)
                    if audio.playing {
                        YuzuIcon(symbol: "stop.fill", label: "停止朗读", on: true) { audio.stop() }
                    } else if CompanionVoicePipe.available {
                        YuzuIcon(symbol: capturing ? "xmark" : "mic", label: capturing ? "取消录音" : "语音输入到草稿", on: capturing) {
                            if capturing { audio.stop() } else { audio.listen(conversation: false) }
                        }.disabled(assistant.busy)
                    }
                    Button { if assistant.busy { assistant.cancel() } else { assistant.submit() } } label: {
                        Image(systemName: assistant.busy ? "stop.fill" : "arrow.up")
                            .font(.system(size: assistant.busy ? 12 : 16, weight: .bold))
                            .frame(width: 31, height: 31)
                            .foregroundStyle(.white)
                            .background(assistant.busy || hasText ? Color.clay : Color.inkSecondary.opacity(0.36), in: Circle())
                    }
                    .buttonStyle(PressFeedback()).disabled(capturing || (!assistant.busy && !hasText))
                    .accessibilityLabel(assistant.busy ? "停止小柚" : "发送给小柚")
                }
            }
        }
        .padding(12)
        .background(Color.surface, in: RoundedRectangle(cornerRadius: 20, style: .continuous))
        .overlay(RoundedRectangle(cornerRadius: 20, style: .continuous).stroke(focused ? Color.clayBorder : Color.hairline))
        .shadow(color: .brown.opacity(0.045), radius: 9, y: 3)
    }
}

private struct YuzuCompactLabel: LabelStyle {
    func makeBody(configuration: Configuration) -> some View {
        HStack(spacing: 5) { configuration.icon; configuration.title.lineLimit(1) }
    }
}

private struct YuzuWave: View {
    let level: Double
    var body: some View {
        HStack(spacing: 3) {
            ForEach(0..<9, id: \.self) { i in
                Capsule().fill(Color.clay).frame(width: 2.5, height: 4 + level * (i.isMultiple(of: 2) ? 16 : 25))
            }
        }.animation(.linear(duration: 0.07), value: level)
    }
}

private struct YuzuWelcome: View {
    @EnvironmentObject private var assistant: CompanionController
    @EnvironmentObject private var audio: CompanionAudio
    @Environment(\.accessibilityReduceMotion) private var reduce
    @LocalState private var smiling = false
    let compact: Bool

    var body: some View {
        let side: CGFloat = compact ? 110 : 174
        VStack(spacing: compact ? 10 : 17) {
            Button {
                smiling = true
                Task { try? await Task.sleep(for: .milliseconds(1400)); smiling = false }
                if audio.playing { audio.stop() }
                else if !audio.active { audio.speak(CompanionVoicePipe.greeting, voice: assistant.book.voice, speed: assistant.book.speed) }
            } label: {
                ZStack {
                    Circle().fill(RadialGradient(colors: [.orange.opacity(0.23), .yellow.opacity(0.07), .clear],
                                                center: .center, startRadius: side * 0.18, endRadius: side * 0.68))
                        .frame(width: side * 1.38, height: side * 1.38)
                    Ellipse().fill(.brown.opacity(0.10)).frame(width: side * 0.8, height: 9)
                        .blur(radius: 3).offset(y: side * 0.45)
                    YuzuFace(size: side, expressive: smiling)
                    Image(systemName: "sparkle").font(.title3).foregroundStyle(.orange.opacity(0.72))
                        .offset(x: side * 0.53, y: -side * 0.23)
                    Image(systemName: "sparkle").font(.callout).foregroundStyle(.orange.opacity(0.55))
                        .offset(x: -side * 0.54, y: side * 0.16)
                }.frame(height: side + 12).contentShape(Circle())
            }
            .buttonStyle(.plain).accessibilityLabel("听小柚打招呼").disabled(audio.active && !audio.playing)
            VStack(spacing: 8) {
                Text("嗨，我是小柚").font(.system(size: compact ? 20 : 23, weight: .semibold, design: .rounded))
                Text("想一起理理思路，还是随便聊两句？")
                    .font(.system(size: 14)).foregroundStyle(Color.inkSecondary)
            }
            Button {
                if audio.playing { audio.stop() }
                else { audio.speak(CompanionVoicePipe.greeting, voice: assistant.book.voice, speed: assistant.book.speed) }
            } label: {
                Label(audio.playing ? "停止" : "听听我的声音", systemImage: audio.playing ? "stop.fill" : "waveform")
                    .labelStyle(YuzuCompactLabel())
            }.buttonStyle(YuzuActionStyle()).disabled(audio.active && !audio.playing)
            if !compact {
                HStack(spacing: 16) {
                    Button("你先问我吧") { assistant.reflect() }
                    Circle().fill(Color.inkSecondary.opacity(0.4)).frame(width: 3, height: 3)
                    Button("记一件事") {
                        assistant.editing = nil; assistant.editorText = ""; assistant.adding = true
                        assistant.show(.memories)
                    }
                }.buttonStyle(.plain).font(.callout).foregroundStyle(Color.clay).padding(.top, 8).disabled(audio.active)
            }
        }
        .padding(.vertical, 12)
    }
}

private struct YuzuMessage: View {
    @EnvironmentObject private var assistant: CompanionController
    @EnvironmentObject private var audio: CompanionAudio
    let line: CompanionLine
    @LocalState private var hover = false

    var body: some View {
        VStack(alignment: line.isMine ? .trailing : .leading, spacing: 7) {
            if line.kind == .thought || line.shareLabel != nil {
                Label(line.shareLabel ?? "小柚的复盘", systemImage: line.shareLabel == nil ? "sparkles" : "text.quote")
                    .font(.caption).foregroundStyle(Color.clay)
            }
            if line.kind == .receipt {
                HStack(spacing: 6) {
                    Image(systemName: "checkmark.circle")
                    Text(verbatim: line.text).textSelection(.enabled)
                }.font(.callout).foregroundStyle(Color.inkSecondary)
            } else if line.isMine {
                Text(verbatim: line.text).textSelection(.enabled)
                    .padding(.horizontal, 13).padding(.vertical, 10)
                    .background(Color.claySoft, in: UnevenRoundedRectangle(topLeadingRadius: 16, bottomLeadingRadius: 16,
                                                                         bottomTrailingRadius: 5, topTrailingRadius: 16))
                    .padding(.leading, 25)
            } else {
                Text(verbatim: line.text).textSelection(.enabled).fixedSize(horizontal: false, vertical: true)
                    .padding(.trailing, 6)
                if let note = line.note {
                    HStack {
                        Text(note).font(.callout).foregroundStyle(Color.inkSecondary).lineLimit(3)
                        Spacer()
                        Button("记住") { assistant.remember(note) }.buttonStyle(.plain)
                            .font(.callout.weight(.medium)).foregroundStyle(Color.clay)
                        YuzuIcon(symbol: "xmark", label: "忽略记忆建议", size: 10) {
                            if let i = assistant.book.lines.firstIndex(where: { $0.id == line.id }) { assistant.book.lines[i].note = nil }
                        }
                    }.padding(9).background(Color.surface, in: RoundedRectangle(cornerRadius: 12))
                }
                if hover || assistant.book.lines.last?.id == line.id {
                    HStack(spacing: 4) {
                        YuzuIcon(symbol: "speaker.wave.2", label: "朗读回复", size: 12) {
                            audio.speak(line.text, voice: assistant.book.voice, speed: assistant.book.speed)
                        }
                        YuzuIcon(symbol: "bookmark", label: "选作记忆", size: 12) { editNote() }
                        YuzuIcon(symbol: "paperplane", label: "用这条回复拟任务", size: 12) { assistant.prepareTask(line.text) }
                        YuzuIcon(symbol: "arrow.triangle.2.circlepath", label: "重新想想", size: 12) { assistant.reflect() }
                    }.disabled(assistant.busy || audio.continuous || audio.active)
                }
            }
        }
        .font(.system(size: 15)).lineSpacing(4)
        .frame(maxWidth: .infinity, alignment: line.isMine ? .trailing : .leading)
        .onHover { hover = $0 }
        .contextMenu {
            Button("复制") { NSPasteboard.general.clearContents(); NSPasteboard.general.setString(line.text, forType: .string) }
            Button("选作记忆") { editNote() }
            Button("交给 Agent") { assistant.prepareTask(line.text) }.disabled(assistant.busy)
        }
    }

    private func editNote() {
        assistant.editing = nil
        assistant.editorText = String(line.text.prefix(CompanionBook.noteLength))
        assistant.adding = true
        assistant.show(.memories)
    }
}

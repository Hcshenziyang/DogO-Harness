import SwiftUI

struct CompanionNotes: View {
    @EnvironmentObject private var assistant: CompanionController
    @FocusState private var focus: Bool
    @LocalState private var removing: CompanionNote?
    @LocalState private var eraseAll = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 15) {
                Text("只把你点过「记住」或明确让我记下的事放在这里。你可以随时更正或忘掉。")
                    .foregroundStyle(Color.inkSecondary).lineSpacing(3)
                if assistant.adding {
                    VStack(alignment: .leading, spacing: 12) {
                        TextField("比如，我更喜欢先听结论", text: $assistant.editorText, axis: .vertical)
                            .font(.system(size: 14)).lineLimit(3...7).focused($focus).textFieldStyle(.plain)
                            .onAppear { focus = true }
                        HStack {
                            Text("\(assistant.editorText.count) / \(CompanionBook.noteLength)").font(.caption)
                                .foregroundStyle(Color.inkSecondary)
                            Spacer()
                            Button("取消") { assistant.adding = false }.buttonStyle(.plain)
                            Button("记住") { assistant.remember(assistant.editorText, replacing: assistant.editing) }
                                .buttonStyle(YuzuActionStyle(primary: true))
                                .disabled(!(1...CompanionBook.noteLength).contains(assistant.editorText.count) || assistant.busy)
                        }
                    }.yuzuCard()
                } else {
                    Button { edit(nil) } label: { Label("记一件事", systemImage: "plus") }
                        .buttonStyle(YuzuActionStyle(primary: true))
                }
                if assistant.book.notes.isEmpty && !assistant.adding {
                    VStack(spacing: 13) {
                        YuzuFace(size: 95)
                        Text("也可以直接对我说").font(.callout).foregroundStyle(Color.inkSecondary)
                        Text("“记住，我喜欢简短一点的回答。”").font(.system(size: 14))
                    }.frame(maxWidth: .infinity).padding(.vertical, 36)
                }
                ForEach(assistant.book.notes.sorted { $0.time > $1.time }) { note in
                    VStack(alignment: .leading, spacing: 9) {
                        Text(verbatim: note.text).font(.system(size: 14)).lineSpacing(3).textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                        HStack(spacing: 10) {
                            Text(note.time, style: .date).font(.caption).foregroundStyle(Color.inkSecondary)
                            Spacer()
                            Button("更正") { edit(note) }
                            Button("忘掉") { removing = note }
                        }.buttonStyle(.plain).foregroundStyle(Color.clay).font(.callout).disabled(assistant.busy)
                    }.yuzuCard()
                }
                if !assistant.book.notes.isEmpty {
                    Button("清空记忆本", role: .destructive) { eraseAll = true }.buttonStyle(.plain)
                        .foregroundStyle(Color.statusDanger).disabled(assistant.busy)
                }
            }.padding(18)
        }
        .alert("忘掉这条记忆？", isPresented: Binding(get: { removing != nil },
                set: { if !$0 { removing = nil } }), presenting: removing) { value in
            Button("忘掉", role: .destructive) {
                assistant.book.forget(value.id)
                if assistant.editing == value.id { assistant.adding = false }
            }
            Button("取消", role: .cancel) {}
        } message: { _ in Text("聊天记录仍可阅读。之后的对话不会再引用此前的聊天。") }
        .alert("清空全部记忆？", isPresented: $eraseAll) {
            Button("清空", role: .destructive) {
                assistant.book.notes = []
                assistant.book.contextStart = Date()
                assistant.adding = false
                for i in assistant.book.lines.indices { assistant.book.lines[i].note = nil }
            }
            Button("取消", role: .cancel) {}
        } message: { Text("保留可阅读的聊天记录，小柚不再将此前聊天作为上下文。") }
    }

    private func edit(_ note: CompanionNote?) {
        assistant.editing = note?.id
        assistant.editorText = note?.text ?? ""
        assistant.adding = true
        focus = true
    }
}

struct CompanionPreferences: View {
    @EnvironmentObject private var assistant: CompanionController
    @EnvironmentObject private var audio: CompanionAudio
    @LocalState private var clearing = false
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                voices
                VStack(alignment: .leading, spacing: 12) {
                    Label("什么时候来找我", systemImage: "sun.max").font(.headline)
                    Picker("主动提醒", selection: Binding(get: { assistant.book.frequency }, set: assistant.setQuiet)) {
                        ForEach(CompanionFrequency.allCases, id: \.self) { mode in Text(mode.rawValue).tag(mode) }
                    }.pickerStyle(.segmented).labelsHidden()
                    Text("只感知 DogO 内的任务、会话切换和是否添加附件。适时提醒还会根据你和小柚刚聊过的内容接话。")
                        .font(.callout).foregroundStyle(Color.inkSecondary).lineSpacing(3)
                    if let until = assistant.book.snoozeUntil, until > Date() {
                        Button("恢复提醒 · 已静音到 \(until.formatted(date: .omitted, time: .shortened))") {
                            assistant.book.snoozeUntil = nil
                        }.buttonStyle(.plain).foregroundStyle(Color.clay)
                    } else if assistant.book.frequency != .muted {
                        Button("安静一小时") { assistant.snooze() }.buttonStyle(.plain).foregroundStyle(Color.clay)
                    }
                }.yuzuCard()
                VStack(alignment: .leading, spacing: 12) {
                    HStack {
                        Label("本机模型", systemImage: "laptopcomputer").font(.headline)
                        Spacer()
                        YuzuIcon(symbol: "arrow.clockwise", label: "刷新模型", size: 13) { Task { await assistant.refresh() } }
                            .disabled(assistant.refreshing || assistant.busy)
                    }
                    if assistant.models.isEmpty {
                        Text("请在本机启动 oMLX 后刷新。").foregroundStyle(Color.statusWarning)
                    } else {
                        Picker("本机模型", selection: Binding(get: { assistant.model }, set: { assistant.book.model = $0 })) {
                            ForEach(assistant.models, id: \.self) { value in Text(value).tag(value) }
                        }.labelsHidden().disabled(assistant.busy)
                    }
                    Text("小柚通过本机 oMLX 对话，独立保存最近 \(CompanionBook.lineLimit) 条聊天和记忆。点「看这一轮」可预览并分享主会话摘录。交给 Agent 的任务会使用指定助手的模型和权限。")
                        .lineSpacing(3).font(.callout).foregroundStyle(Color.inkSecondary)
                    Button("清空小柚的聊天记录", role: .destructive) { clearing = true }
                        .buttonStyle(.plain).foregroundStyle(Color.statusDanger)
                }.yuzuCard()
            }.padding(17)
        }
        .alert("清空小柚的聊天记录？", isPresented: $clearing) {
            Button("清空", role: .destructive) { assistant.clearHistory() }
            Button("取消", role: .cancel) {}
        } message: { Text("保留记忆本和 DogO 主会话，已交付的任务不受影响。") }
    }

    private var voices: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("我的声音", systemImage: "waveform").font(.headline)
                Spacer()
                Button(audio.playing ? "停止" : "试听") {
                    if audio.playing { audio.stop() }
                    else { audio.speak(CompanionVoicePipe.greeting, voice: assistant.book.voice, speed: assistant.book.speed) }
                }.buttonStyle(.plain).foregroundStyle(Color.clay)
            }
            Picker("声线", selection: $assistant.book.voice) {
                ForEach(CompanionVoice.allCases, id: \.self) { voice in Text(voice.title).tag(voice) }
            }.labelsHidden().onChange(of: assistant.book.voice) { _, _ in audio.stop() }
            HStack {
                Text("语速")
                Slider(value: $assistant.book.speed, in: 0.85...1.3, step: 0.01)
                Text(String(format: "%.2f×", assistant.book.speed)).monospacedDigit().foregroundStyle(Color.inkSecondary)
            }
            Toggle("自动朗读回复", isOn: $assistant.book.readAloud).toggleStyle(.switch).controlSize(.small)
            Text("麦克风按钮只转成草稿。语音聊天会在停顿后发送给小柚，播完自动接听。收起面板或切到其他应用即关麦。")
                .font(.callout).foregroundStyle(Color.inkSecondary).lineSpacing(3)
        }.yuzuCard()
    }
}

struct CompanionTaskEditor: View {
    @EnvironmentObject private var assistant: CompanionController
    var body: some View {
        if let request = Binding($assistant.handoff) {
            HandoffForm(request: request, store: assistant.store)
                .environmentObject(assistant)
        }
    }
}

private struct HandoffForm: View {
    @Binding var request: CompanionHandoff
    @ObservedObject var store: Workspace
    @EnvironmentObject private var assistant: CompanionController
    @FocusState private var focused: Bool
    private var canSend: Bool {
        request.matches(store) && !request.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty &&
            request.text.utf8.count <= 65536 && (!request.manual || request.allowsManual(store))
    }

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    VStack(alignment: .leading, spacing: 12) {
                        Picker("接收助手", selection: $request.agent) {
                            ForEach(store.agents) { agent in Text(agent.name).tag(agent.id) }
                        }.disabled(request.created != nil)
                        Text(request.targetModel(store)).font(.callout).foregroundStyle(Color.inkSecondary)
                            .lineLimit(2).textSelection(.enabled)
                        Picker("发送到", selection: $request.fresh) {
                            if request.source != nil && store.active?.archived != true { Text("当前会话").tag(false) }
                            Text("新会话").tag(true)
                        }.pickerStyle(.segmented).disabled(request.created != nil)
                        if !request.fresh {
                            Text(store.active?.displayTitle ?? "会话已关闭").font(.callout).lineLimit(2)
                        }
                        if let id = request.project {
                            Label(store.projects.first { $0.id == id }?.name ?? "当前项目", systemImage: "folder")
                            Text(store.spaceLabel).font(.callout).foregroundStyle(Color.inkSecondary).lineLimit(2)
                        }
                        Picker("本次权限", selection: $request.manual) {
                            Text("只读").tag(false)
                            if request.allowsManual(store) { Text("手动审批").tag(true) }
                        }
                        .onChange(of: request.agent) { _, _ in request.manual = false }
                    }.yuzuCard()
                    Text("任务内容").font(.headline)
                    TextField("写下你希望助手去做的事…", text: $request.text, axis: .vertical)
                        .focused($focused).lineLimit(6...12).textFieldStyle(.plain).font(.system(size: 14))
                        .yuzuCard().onAppear { if request.text.isEmpty { focused = true } }
                    Text("只发送上面的任务文字。助手按目标会话原有上下文工作，不会附加小柚的记忆本、录音或主输入框里的草稿。")
                        .foregroundStyle(Color.inkSecondary).lineSpacing(3).font(.callout)
                    if !request.matches(store) {
                        Text("主会话正在忙或工作位置已变化，请等它完成或返回重新选择。")
                            .font(.callout).foregroundStyle(Color.statusWarning)
                    }
                }.padding(17)
            }.disabled(assistant.sending)
            HStack {
                Button("返回") { assistant.show(.talk) }.buttonStyle(YuzuActionStyle())
                Spacer()
                Button {
                    Task { await assistant.sendTask() }
                } label: {
                    Label(assistant.sending ? "正在发送" : "确认交给助手", systemImage: "paperplane.fill")
                }.buttonStyle(YuzuActionStyle(primary: true)).disabled(!canSend)
            }.padding(17).disabled(assistant.sending)
        }
    }
}

private extension View {
    func yuzuCard() -> some View {
        frame(maxWidth: .infinity, alignment: .leading)
            .padding(15).background(Color.surface, in: RoundedRectangle(cornerRadius: 16))
            .overlay(RoundedRectangle(cornerRadius: 16).stroke(Color.hairline))
    }
}

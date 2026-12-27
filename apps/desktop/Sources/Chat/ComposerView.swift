import SwiftUI
import AppKit
import UniformTypeIdentifiers

struct ComposerView: View {
    @EnvironmentObject var store: Workspace
    @ObservedObject var input: ComposerInput
    @Binding var panel: Sheet?
    var composerFocused: FocusState<Bool>.Binding
    let compact: Bool
    @LocalState private var fieldHeight: CGFloat?
    @LocalState private var dropping = false
    @LocalState private var inferenceOpen = false
    @LocalState private var spaceOpen = false
    @LocalState private var assistantOpen = false

    private var target: Turn? { store.guidanceTarget }
    private var running: Bool { store.history?.progress.turns.isEmpty == false }
    private var canSubmit: Bool { target == nil ? store.canSend : store.canSteer }
    private var backgroundOnly: Bool { target != nil && !store.invitation.isEmpty && store.invitation.background }
    private var placeholder: String {
        if backgroundOnly { return "仅发送给后台成员，留空则复核原问题…" }
        if target != nil { return "回车引导当前任务，⌘↩ 排队发送…" }
        return running ? "暂时无法引导，回车排队发送…" : "描述任务，@ 邀请协助，$ 或 / 选择技能…"
    }
    private func send(queue: Bool = false) {
        if !queue, let turn = target { Task { await store.steer(turn) } }
        else { Task { await store.submit() } }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let issue = store.issue {
                HStack(spacing: 10) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(Color.clay)
                    Text(issue).font(.callout).lineLimit(4).textSelection(.enabled)
                    Spacer()
                    if !store.online {
                        Button("重新连接") { Task { await store.connect() } }
                            .buttonStyle(SoftPillStyle(tint: .clay))
                            .disabled(store.connecting || store.sending)
                    } else if !store.draft.isEmpty {
                        Button("检查草稿") {
                            composerFocused.wrappedValue = true
                            store.issue = nil
                        }
                        .buttonStyle(SoftPillStyle())
                    }
                    Button { store.issue = nil } label: {
                        Image(systemName: "xmark").font(.caption)
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(Color.inkSecondary)
                }
                .padding(.horizontal, 14)
                .padding(.vertical, 9)
                .background(Color.claySoft, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(Color.clayBorder, lineWidth: 1))
                .transition(.opacity)
            }

            VStack(alignment: .leading, spacing: 10) {
                if store.project != nil && !store.loadingSpaces && store.selectedSpace == nil {
                    Label(store.needsSpace ? "请在下方选择工作目录，后续会记住你的选择。" : "未关联目录，当前仅可使用非项目工具。", systemImage: "folder.badge.questionmark")
                        .font(.caption)
                        .foregroundStyle(Color.clay)
                        .padding(.horizontal, 4)
                }

                if let model = historyImageModel, store.shareImagesWith == model {
                    Button { store.shareImagesWith = nil } label: {
                        Label("本轮共享历史图片 · 取消", systemImage: "photo.on.rectangle")
                    }
                    .buttonStyle(.plain).font(.caption).foregroundStyle(Color.clay)
                    .help(imageShareHelp)
                }
                if store.loadingImages {
                    ProgressView("正在载入附件…").controlSize(.small)
                }
                if !store.draftImages.isEmpty {
                    DraftImages().transition(Motion.attachment)
                }
                if !store.draftFiles.isEmpty { fileChips.transition(Motion.attachment) }
                if !store.invitation.isEmpty { InvitationStrip() }
                let agents = mentionMatches
                if !agents.isEmpty {
                    mentionSuggestions(agents)
                } else if completionToken == "@" {
                    Button("选择助手或管理协助权限…") {
                        input.text.removeLast()
                        store.invitationOpen = true
                    }.buttonStyle(.link).disabled(store.sending)
                }
                let matches = suggestions
                if !matches.isEmpty { completions(matches) }
                TextField(
                    placeholder,
                    text: $input.text,
                    axis: .vertical
                )
                .textFieldStyle(.plain)
                .lineLimit(2...(compact ? 6 : 9))
                .font(.system(size: 15.5))
                .focused(composerFocused)
                // 先按自然高度排版，仅在实际换行时过渡外框，不为每次键入添加动画。
                .fixedSize(horizontal: false, vertical: true)
                .onGeometryChange(for: CGFloat.self) { $0.size.height.rounded(.up) } action: { height in
                    if height > 0 { fieldHeight = height }
                }
                // 文本编辑器会把拖入的截图当成文件路径，直接在编辑区接收附件。
                .onDrop(of: ImageAttachment.types + [.fileURL], isTargeted: $dropping, perform: receiveDrop)
                .onPasteCommand(of: ImageAttachment.types + [.fileURL]) { providers in
                    addAttachments(providers)
                }
                // 输入框聚焦后 NSTextView 会先吞掉 ⌘V，onPasteCommand 触发不到；
                // 剪贴板只有图片或文件时由 AppKit 层接管，有文本时仍走普通粘贴。
                .background(ComposerPasteMonitor(enabled: composerFocused.wrappedValue) { providers in
                    guard !store.sending, !store.loadingImages else { return false }
                    addAttachments(providers)
                    return true
                })
                .onKeyPress(.return, phases: .down) { key in
                    guard !key.modifiers.contains(.shift),
                          (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() != true else { return .ignored }
                    send(queue: key.modifiers.contains(.command))
                    return .handled
                }
                .onKeyPress(.tab) {
                    if let agent = mentionMatches.first, !store.sending {
                        completeMention(agent)
                        return .handled
                    }
                    guard !store.sending, let skill = suggestions.first else { return .ignored }
                    complete(skill)
                    return .handled
                }
                .frame(height: fieldHeight, alignment: .top)
                .clipped()
                .padding(.horizontal, 4)

                HStack(spacing: 8) {
                    extraMenu
                    invitationButton
                    Spacer(minLength: 2)
                    PermissionMenu(selection: store.conversationMode, effective: store.runningPermissionTarget?.permission_mode ?? store.permissionMode,
                                   inherit: "跟随助手", compact: compact,
                                   running: store.runningPermissionTarget,
                                   manage: { panel = .permissions }) { store.conversationMode = $0 }
                        .disabled(store.sending || store.switchingPermission)
                        .help("运行中切换会更新当前任务的后续步骤和会话默认值，已排队任务不变")
                    inferenceMenu
                    turnActions
                }
                .font(.callout)
                .buttonStyle(.plain)
            }
            .padding(.horizontal, 15)
            .padding(.vertical, 13)
            .background(Color.surface, in: RoundedRectangle(cornerRadius: 20))
            .overlay(
                RoundedRectangle(cornerRadius: 20)
                    .stroke(composerFocused.wrappedValue ? Color.clay.opacity(0.42) : Color.hairline, lineWidth: 1)
            )
            .shadow(color: .black.opacity(composerFocused.wrappedValue ? 0.065 : 0.04), radius: 14, y: 4)
            .motion(.state, value: composerFocused.wrappedValue)

            HStack(spacing: 8) {
                spaceMenu
                Spacer(minLength: 6)
                if running && !compact && !backgroundOnly {
                    Text(target == nil ? "回车排队" : "↩ 引导 · ⌘↩ 排队")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
                recipientMenu
            }
            .padding(.horizontal, 6)
        }
        .frame(maxWidth: 780)
        .task(id: "\(store.online)-\(store.invitationLead)-\(store.receiver?.id ?? 0)") {
            await store.refreshInvitationLead()
        }
        .onChange(of: input.text) { previous, current in
            // 只在手动补一个空格且名字唯一时确认，粘贴含 @ 的文本不自动发送给其他模型。
            guard current.last == " ", current == previous + " ", !store.sending, store.invitationIsCurrent else { return }
            let token = previous.split(whereSeparator: \.isWhitespace).last.map(String.init) ?? ""
            guard token.hasPrefix("@"), previous.hasSuffix(token) else { return }
            let exact = store.assistanceCandidates.filter { "@" + $0.name == token }
            guard exact.count == 1, let agent = exact.first else { return }
            store.invite(InvitedMember(agent_id: agent.id, model: agent.model))
            if store.invitation.members.contains(where: { $0.agent_id == agent.id }) {
                input.text.removeLast(token.count + 1)
            }
        }
        .motion(.state, value: fieldHeight)
        .motion(.state, value: running)
        .motion(.state, value: target?.id)
        .motion(.state, value: store.draftImageIDs)
        .motion(.state, value: store.draftFileIDs)
        .motion(.disclosure, value: store.issue)
        .transaction(value: store.active?.id) { $0.disablesAnimations = true }
        .overlay {
            if dropping {
                RoundedRectangle(cornerRadius: 20)
                    .stroke(Color.clay, style: StrokeStyle(lineWidth: 2, dash: [6, 5]))
                    .allowsHitTesting(false)
            }
        }
        .motion(.hover, value: dropping)
        .onDrop(of: ImageAttachment.types + [.fileURL], isTargeted: $dropping, perform: receiveDrop)
    }

    private func receiveDrop(_ providers: [NSItemProvider]) -> Bool {
        guard !store.sending, !store.loadingImages else { return false }
        addAttachments(providers)
        return true
    }

    private var fileChips: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack {
                ForEach(Array(zip(store.draftFileIDs, store.draftFiles)), id: \.0) { id, file in
                    HStack(spacing: 6) {
                        Image(systemName: "doc.text")
                        Text(file.name).lineLimit(1).truncationMode(.middle).frame(maxWidth: 170)
                        Button { store.removeFile(id) } label: { Image(systemName: "xmark.circle.fill") }
                            .buttonStyle(PressFeedback()).disabled(store.sending).help("移除 " + file.name)
                    }
                    .font(.caption).foregroundStyle(Color.inkSecondary)
                    .padding(8).background(Color.mist, in: RoundedRectangle(cornerRadius: 8))
                    .transition(Motion.attachment)
                }
            }
        }
    }

    private var completionToken: String {
        let text = input.text
        let start = text.lastIndex(where: \.isWhitespace).map { text.index(after: $0) } ?? text.startIndex
        return String(text[start...])
    }
    private var invitationButton: some View {
        Button { store.invitationOpen.toggle() } label: {
            HStack(spacing: 4) {
                Image(systemName: "person.badge.plus")
                if !compact && !running { Text("协助").font(.callout) }
            }.foregroundStyle(store.invitation.isEmpty ? Color.inkSecondary : Color.clay)
        }
        .buttonStyle(ComposerControlStyle(open: store.invitationOpen))
        .disabled(!store.online || store.sending || store.active?.archived == true)
        .accessibilityLabel("邀请协助")
        .help("邀请助手并行处理，或添加临时角色")
        .popover(isPresented: $store.invitationOpen, arrowEdge: .bottom) {
            ChatAssistancePicker { panel = .assistantTools(store.invitationLead) }
        }
    }

    private var mentionMatches: [Agent] {
        let token = completionToken
        guard token.hasPrefix("@"), store.invitationIsCurrent else { return [] }
        let name = token.dropFirst().lowercased()
        return Array(store.assistanceCandidates.filter { agent in
            agent.name.lowercased().hasPrefix(name) &&
            !store.invitation.members.contains { $0.agent_id == agent.id }
        }.prefix(5))
    }

    private func completeMention(_ agent: Agent) {
        store.invite(InvitedMember(agent_id: agent.id, model: agent.model))
        if store.invitation.members.contains(where: { $0.agent_id == agent.id }) {
            input.text.removeLast(completionToken.count)
        }
        composerFocused.wrappedValue = true
    }

    private func mentionSuggestions(_ matches: [Agent]) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(matches) { agent in
                Button { completeMention(agent) } label: {
                    HStack {
                        Text("@" + agent.name).foregroundStyle(Color.clay)
                        Text(store.models.first { $0.id == agent.model }?.sourcedName ?? agent.model)
                            .lineLimit(1).foregroundStyle(Color.inkSecondary)
                        Spacer()
                        if agent.id == matches.first?.id { Text("⇥") }
                    }.font(.callout)
                }
                .buttonStyle(RailButton(compact: true)).disabled(store.sending)
            }
        }
    }
    private var suggestions: [SkillInfo] {
        let token = completionToken
        guard token.hasPrefix("$") || token.hasPrefix("/") else { return [] }
        let prefix = token.dropFirst().lowercased()
        return Array(visibleSkills.filter { $0.name.lowercased().hasPrefix(prefix) }.prefix(5))
    }
    private func complete(_ skill: SkillInfo) {
        let count = completionToken.count
        store.draft.removeLast(count)
        store.insertSkill(skill)
        composerFocused.wrappedValue = true
    }
    private func completions(_ matches: [SkillInfo]) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(matches) { skill in
                Button { complete(skill) } label: {
                    HStack {
                        Text("$" + skill.name).foregroundStyle(Color.clay)
                        Text(skill.description).lineLimit(1).foregroundStyle(Color.inkSecondary)
                        Spacer()
                        if skill.id == matches.first?.id { Text("⇥") }
                    }.font(.callout)
                }
                .buttonStyle(RailButton(compact: true)).disabled(store.sending)
            }
        }
    }

    private var historyImageModel: String? {
        guard target == nil, store.imageMode != nil,
              store.history?.messages.contains(where: { $0.images?.isEmpty == false }) == true else { return nil }
        return store.selectedModel
    }

    private var imageShareHelp: String {
        let access = store.imageMode == "native" ? "发送原图" : "按需识别图片文字"
        return "只在本轮允许当前模型使用本会话中来自其他模型或工作目录的图片（" + access + "）。"
    }

    private var extraMenu: some View {
        Menu {
            Button("添加图片或文本文件…", systemImage: "paperclip", action: insertAttachment)
            if let model = historyImageModel {
                Toggle("本轮共享其他模型或目录的历史图片", isOn: Binding(
                    get: { store.shareImagesWith == model },
                    set: { store.shareImagesWith = $0 ? model : nil }
                ))
                .help(imageShareHelp)
            }
            Menu("技能", systemImage: "sparkles") { skillChoices }
            if let turn = store.history?.progress.turns.first {
                Button("排队发送    ⌘↩") { send(queue: true) }.disabled(!store.canSend)
                if turn.status == "running" && turn.collaboration == nil && turn.command == nil && turn.pausing != true {
                    Button("当前步骤后暂停", systemImage: "pause.circle") {
                        Task { await store.control(turn.id, action: "pause") }
                    }
                }
            }
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(Color.inkSecondary)
                .frame(width: 28, height: 28)
                .background(Color.mist, in: Circle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(!store.online || store.sending)
        .tint(.inkSecondary)
        .help("附件与技能")
        .accessibilityLabel("更多输入选项")
    }

    private var spaceTitle: String {
        guard store.project != nil else { return "默认工作目录" }
        if let id = store.selectedSpace, let space = store.spaces.first(where: { $0.id == id }) {
            return URL(fileURLWithPath: space.root).lastPathComponent
        }
        if !store.spaces.isEmpty { return "选择工作目录" }
        return store.loadingSpaces ? "载入目录…" : "未关联目录"
    }

    private var spaceHelp: String {
        guard let id = store.selectedSpace, let space = store.spaces.first(where: { $0.id == id }) else {
            return store.project == nil ? "普通会话使用默认工作目录" : "选择本项目已关联的工作目录"
        }
        return space.root
    }

    /// 只切换本项目已关联的目录；关联、设为默认和解除都在项目设置里。
    private var spaceMenu: some View {
        Button {
            spaceOpen.toggle()
        } label: {
            HStack(spacing: 5) {
                Image(systemName: "folder")
                    .font(.system(size: 11.5))
                    .foregroundStyle(Color.inkSecondary)
                Text(spaceTitle)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(Color.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                MenuChevron()
            }
        }
        .buttonStyle(ComposerControlStyle(open: spaceOpen, emphasized: store.needsSpace, tint: .clay))
        .fixedSize()
        .popover(isPresented: $spaceOpen, arrowEdge: .top) {
            SpacePicker(
                manageProject: { panel = .projectSettings($0) },
                newProject: { panel = .project },
                dismiss: { spaceOpen = false }
            )
        }
        .help(spaceHelp)
        .accessibilityLabel("工作目录 " + spaceTitle)
        .accessibilityHint("选择工作目录或项目")
        .disabled(store.sending || store.loadingSpaces || (store.active != nil && store.project == nil))
    }

    private var visibleSkills: [SkillInfo] {
        store.usableSkills
    }

    @ViewBuilder private var skillChoices: some View {
        let skills = visibleSkills
        ForEach(skills) { skill in
            let caption = "$\(skill.name)  \(skill.description.prefix(42))"
            Button(caption) {
                store.insertSkill(skill)
                composerFocused.wrappedValue = true
            }
        }
        Divider()
        if skills.isEmpty { Text("请在设置中绑定技能") }
        Button("刷新技能") { Task { await store.refreshSkills() } }
    }

    /// 主界面触发器为无边框文本按钮；一级为模型与思考档位，点击模型行进入二级列表。
    private var inferenceMenu: some View {
        let prefs = store.receiverProfile?.id == store.receiver?.id ? store.receiverProfile?.preferences : nil
        let config = store.inference ?? Inference(model: store.receiver?.model ?? "", effort: prefs?.effort ?? "")
        let current = store.models.first { $0.id == config.model }
        let effort = config.effectiveEffort(for: current)
        return Button {
            inferenceOpen.toggle()
        } label: {
            HStack(spacing: 5) {
                Text(current?.menuName ?? config.model)
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(Color.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                if !effort.isEmpty {
                    Text("·")
                        .font(.system(size: 11))
                        .foregroundStyle(Color.inkSecondary.opacity(0.6))
                    Text(effortTitle(effort))
                        .font(.system(size: 12))
                        .foregroundStyle(Color.inkSecondary)
                        .lineLimit(1)
                        .fixedSize()
                }
                MenuChevron()
            }
        }
        .buttonStyle(ComposerControlStyle(open: inferenceOpen))
        .popover(isPresented: $inferenceOpen, arrowEdge: .top) {
            InferencePicker()
        }
        .disabled(!store.online || store.sending)
        .help("当前模型 " + (current?.sourcedName ?? config.model) + "，后续发送沿用此设置")
        .accessibilityLabel("本轮模型 " + (current?.sourcedName ?? config.model))
        .accessibilityValue(effort.isEmpty ? "默认思考" : "思考 " + effortTitle(effort))
        .accessibilityHint("打开模型与思考选择")
    }

    private var recipientMenu: some View {
        let current = store.agents.first { $0.id == store.recipient } ?? store.selected
        let display = current?.displayName(in: store.models, override: store.inference?.model)
        return Button {
            assistantOpen.toggle()
        } label: {
            HStack(spacing: 5) {
                Image(systemName: "person.crop.circle")
                    .font(.system(size: 12))
                    .foregroundStyle(store.recipient != nil ? Color.clay : Color.inkSecondary)
                Text(current?.name ?? "默认助手")
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(Color.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                MenuChevron()
            }
        }
        .buttonStyle(ComposerControlStyle(open: assistantOpen))
        .fixedSize()
        .popover(isPresented: $assistantOpen, arrowEdge: .top) {
            AssistantPicker(dismiss: { assistantOpen = false })
        }
        .help(display ?? "选择接收助手")
        .accessibilityLabel("接收助手 " + (current?.name ?? "默认助手"))
        .accessibilityHint("选择接收助手")
        .disabled(!store.online || store.sending)
    }

    @ViewBuilder private var turnActions: some View {
        let queueing = store.history?.progress.turns.isEmpty == false
        if let turn = store.history?.progress.turns.first {
            Button { Task { await store.stop(turn) } } label: {
                Image(systemName: "stop.fill")
                    .font(.system(size: 11.5))
                    .frame(width: 30, height: 30)
                    .foregroundStyle(.white)
                    .background(Color.inkSecondary, in: Circle())
            }
            .buttonStyle(PressFeedback())
            .transition(.opacity)
            .disabled(turn.status == "stopping")
            .help(turn.status == "queued" ? "撤回排队消息" : "停止生成，保留已生成的内容")
            .accessibilityLabel(turn.status == "queued" ? "撤回排队消息" : "停止生成")
        }
        Button { send() } label: {
            HStack(spacing: 4) {
                if queueing { Text(backgroundOnly ? "协助" : target == nil ? "排队" : "引导").font(.caption.weight(.semibold)) }
                Image(systemName: target != nil ? "arrow.turn.up.right" : queueing ? "text.badge.plus" : "arrow.up")
                    .font(.system(size: 14, weight: .semibold))
                    .contentTransition(.opacity)
            }
            .fixedSize()
            .padding(.horizontal, queueing ? 10 : 0)
            .frame(minWidth: 30, minHeight: 30)
            .foregroundStyle(.white)
            .background(Color.clay.opacity(canSubmit ? 1 : 0.35), in: Capsule())
        }
        .buttonStyle(PressFeedback())
        .motion(.state, value: canSubmit)
        .disabled(!canSubmit)
        .help(placeholder)
        .accessibilityLabel(backgroundOnly ? "仅发送给后台成员" : target != nil ? "引导本轮" : queueing ? "排队发送" : "发送消息")
    }

    private func insertAttachment() {
        let picker = NSOpenPanel()
        picker.prompt = "添加"
        picker.allowsMultipleSelection = true
        picker.message = "可混选图片和 UTF-8 文本，最多 4 张图片。"
        guard picker.runModal() == .OK else { return }
        addAttachments(picker.urls.map { NSItemProvider(object: $0 as NSURL) })
    }

    private func addAttachments(_ providers: [NSItemProvider]) {
        let chat = store.active?.id, agent = store.agent, project = store.project
        guard !store.sending, !store.loadingImages, !providers.isEmpty else { return }
        guard providers.count <= 16 else { store.issue = "最多添加 4 张图片和 12 个文本文件。"; return }
        store.loadingImages = true
        Task {
            defer { store.loadingImages = false }
            do {
                var images = [Data]()
                var files = [TextAttachment]()
                for provider in providers {
                    switch try await ImageAttachment.item(provider) {
                    case .file(let file): files.append(file)
                    case .image(let image):
                        guard store.draftImages.count + images.count < 4 else { throw Problem(error: "每条消息最多 4 张图片。") }
                        images.append(image)
                    }
                }
                guard !store.sending, store.active?.id == chat, store.agent == agent, store.project == project else { return }
                let combined = store.draftImages + images
                guard combined.count <= 4, combined.reduce(0, { $0 + $1.count }) <= 8 * 1024 * 1024 else {
                    throw Problem(error: "每条消息最多 4 张图片，合计不超过 8 MiB。")
                }
                try store.attach(files)
                store.draftImages = combined
                composerFocused.wrappedValue = true
            } catch { store.report(error) }
        }
    }
}

// AppKit 层 ⌘V 接管：文本框聚焦后 SwiftUI 的 onPasteCommand 不生效，
// 剪贴板只有图片或文件时在这里消费按键事件，交给 addAttachments 走同一套校验。
struct ComposerPasteMonitor: NSViewRepresentable {
    var enabled: Bool
    var onPaste: ([NSItemProvider]) -> Bool

    func makeCoordinator() -> Coordinator { Coordinator() }

    static func dismantleNSView(_ nsView: NSView, coordinator: Coordinator) { coordinator.remove() }

    func makeNSView(context: Context) -> NSView {
        let view = NSView()
        context.coordinator.install()
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        context.coordinator.enabled = enabled
        context.coordinator.onPaste = onPaste
    }

    final class Coordinator {
        var enabled = false
        var onPaste: ([NSItemProvider]) -> Bool = { _ in false }
        private var monitor: Any?

        func install() {
            guard monitor == nil else { return }
            monitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { [weak self] event in
                guard let self, self.enabled, self.takeOver(event) else { return event }
                return nil
            }
        }

        func remove() {
            if let monitor { NSEvent.removeMonitor(monitor) }
            monitor = nil
        }

        private func takeOver(_ event: NSEvent) -> Bool {
            guard event.charactersIgnoringModifiers == "v",
                  event.modifierFlags.intersection([.command, .option, .control, .shift]) == .command,
                  !event.isARepeat else { return false }
            let providers = ImageAttachment.pasteboardProviders(NSPasteboard.general)
            guard !providers.isEmpty, onPaste(providers) else { return false }
            return true
        }
    }
}

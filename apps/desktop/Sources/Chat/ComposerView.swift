import SwiftUI
import AppKit
import UniformTypeIdentifiers

struct ComposerView: View {
    @EnvironmentObject var store: Workspace
    @Binding var panel: Sheet?
    var composerFocused: FocusState<Bool>.Binding
    let compact: Bool
    @LocalState private var dropping = false

    private var target: Turn? { store.guidanceTarget }
    private var running: Bool { store.history?.progress.turns.isEmpty == false }
    private var canSubmit: Bool { target == nil ? store.canSend : store.canSteer }
    private var placeholder: String {
        if target != nil { return "回车引导当前任务，⌘↩ 排队发送…" }
        return running ? "暂时无法引导，回车排队发送…" : "描述任务，输入 $ 或 / 选择技能…"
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
                    DraftImages()
                }
                if !store.draftFiles.isEmpty { fileChips }
                if !suggestions.isEmpty { completions }
                TextField(
                    placeholder,
                    text: $store.draft,
                    axis: .vertical
                )
                .textFieldStyle(.plain)
                .lineLimit(2...(compact ? 6 : 9))
                .font(.system(size: 15.5))
                .focused(composerFocused)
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
                    guard !store.sending, let skill = suggestions.first else { return .ignored }
                    complete(skill)
                    return .handled
                }
                .padding(.horizontal, 4)

                if ClientFeatures.isVisible(.collaboration),
                   store.useWorkflow, store.workflowAvailable, let profile = store.receiverProfile {
                    #if DOGO_PLUGIN_COLLABORATION
                    WorkflowSummary(profile: profile)
                    #endif
                }

                HStack(spacing: 8) {
                    extraMenu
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

            HStack(spacing: 8) {
                Menu {
                    if let project = store.project { workspaceChoices(project) }
                    if store.active == nil { Divider(); projectChoices }
                } label: {
                    Label(store.project == nil ? "默认工作目录" : store.spaceLabel, systemImage: "folder")
                        .lineLimit(1).truncationMode(.middle)
                        .foregroundStyle(store.needsSpace ? Color.clay : Color.inkSecondary)
                }
                .menuStyle(.borderlessButton)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: 205, alignment: .leading)
                .accessibilityLabel(store.project == nil ? "默认工作目录" : store.spaceLabel)
                .disabled(store.sending || store.loadingSpaces || (store.active != nil && store.project == nil))
                Spacer(minLength: 4)
                if running && !compact {
                    Text(target == nil ? "回车排队" : "↩ 引导 · ⌘↩ 排队").foregroundStyle(Color.inkSecondary)
                }
                recipientMenu
            }
            .font(.caption).padding(.horizontal, 8)
        }
        .frame(maxWidth: 780)
        .overlay {
            if dropping {
                RoundedRectangle(cornerRadius: 20)
                    .stroke(Color.clay, style: StrokeStyle(lineWidth: 2, dash: [6, 5]))
                    .allowsHitTesting(false)
            }
        }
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
                ForEach(store.draftFiles.indices, id: \.self) { index in
                    let file = store.draftFiles[index]
                    HStack(spacing: 6) {
                        Image(systemName: "doc.text")
                        Text(file.name).lineLimit(1).truncationMode(.middle).frame(maxWidth: 170)
                        Button { store.draftFiles.remove(at: index) } label: { Image(systemName: "xmark.circle.fill") }
                            .buttonStyle(.plain).disabled(store.sending).help("移除 " + file.name)
                    }
                    .font(.caption).foregroundStyle(Color.inkSecondary)
                    .padding(8).background(Color.mist, in: RoundedRectangle(cornerRadius: 8))
                }
            }
        }
    }

    private var completionToken: String {
        guard let end = store.draft.last, !end.isWhitespace else { return "" }
        return String(store.draft.split(whereSeparator: \.isWhitespace).last ?? "")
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
    private var completions: some View {
        VStack(alignment: .leading, spacing: 2) {
            ForEach(suggestions) { skill in
                Button { complete(skill) } label: {
                    HStack {
                        Text("$" + skill.name).foregroundStyle(Color.clay)
                        Text(skill.description).lineLimit(1).foregroundStyle(Color.inkSecondary)
                        Spacer()
                        if skill.id == suggestions.first?.id { Text("⇥") }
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
            if ClientFeatures.isVisible(.collaboration), store.workflowAvailable || store.useWorkflow {
                Divider()
                Toggle("协作流程", isOn: $store.useWorkflow)
            }
        } label: {
            let workflowOn = ClientFeatures.isVisible(.collaboration) && store.useWorkflow
            Image(systemName: "plus")
                .font(.system(size: 13, weight: .medium))
                .foregroundStyle(workflowOn ? Color.clay : Color.inkSecondary)
                .frame(width: 28, height: 28)
                .background(workflowOn ? Color.claySoft : Color.mist, in: Circle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(!store.online || store.sending)
        .tint(ClientFeatures.isVisible(.collaboration) && store.useWorkflow ? .clay : .inkSecondary)
        .help(ClientFeatures.isVisible(.collaboration) ? "附件、技能与协作流程" : "附件与技能")
        .accessibilityLabel("更多输入选项")
    }

    @ViewBuilder private var projectChoices: some View {
        Button("新建项目") { panel = .project }
        Divider()
        Button("普通会话（默认目录）") { store.select(nil) }
        ForEach(store.projects) { folder in
            Button(folder.name) { store.select(nil, project: folder.id) }
        }
    }

    @ViewBuilder private func workspaceChoices(_ project: Int) -> some View {
        if store.needsSpace && store.spaces.isEmpty {
            Button("不使用工作目录，继续聊天") { store.missingSpace = false }
        }
        ForEach(store.spaces) { space in
            let mark = space.id == store.selectedSpace ? "✓  " : ""
            let suffix = store.folder?.workspace_root == space.root ? "（默认）" : ""
            Button(mark + space.root + suffix) {
                store.chooseSpace(space.id)
            }
        }
        Divider()
        Button("关联目录…") {
            let picker = NSOpenPanel()
            picker.canChooseDirectories = true
            picker.canChooseFiles = false
            guard picker.runModal() == .OK, let url = picker.url else { return }
            Task {
                do {
                    let space: FileWorkspace = try await store.api.read("projects/\(project)/workspaces", "POST", ["root": url.path])
                    await store.refreshSpaces()
                    if store.project == project { store.chooseSpace(space.id) }
                } catch { store.report(error) }
            }
        }
        if let id = store.selectedSpace {
            if let space = store.spaces.first(where: { $0.id == id }), store.folder?.workspace_root != space.root {
                Button("设为项目默认目录") {
                    Task { await store.setDefaultWorkspace(project, root: space.root) }
                }
            }
            Button("解除此目录关联", role: .destructive) {
                Task {
                    do {
                        _ = try await store.api.request("projects/\(project)/workspaces/\(id)", "DELETE")
                        await store.refreshSpaces()
                    } catch { store.report(error) }
                }
            }
        }
    }

    private var visibleSkills: [SkillInfo] {
        store.usableSkills.filter { ClientFeatures.isVisible(.collaboration) || $0.kind != "workflow" }
    }

    @ViewBuilder private var skillChoices: some View {
        let skills = visibleSkills
        ForEach(skills) { skill in
            let prefix = skill.kind == "workflow" ? "流程 · " : ""
            let caption = "\(prefix)$\(skill.name)  \(skill.description.prefix(42))"
            Button(caption) {
                store.insertSkill(skill)
                composerFocused.wrappedValue = true
            }
        }
        Divider()
        if skills.isEmpty { Text("请在设置中绑定技能") }
        Button("刷新技能") { Task { await store.refreshSkills() } }
    }

    private var inferenceMenu: some View {
        let prefs = store.receiverProfile?.id == store.receiver?.id ? store.receiverProfile?.preferences : nil
        let config = store.inference ?? Inference(model: store.receiver?.model ?? "", effort: prefs?.effort ?? "")
        let current = store.models.first { $0.id == config.model }
        let levels = current?.efforts ?? []
        return Menu {
            Button("使用助手默认设置") { store.inference = nil }
            Section("回复模式") {
                Button("默认") { store.inference = Inference(model: config.model) }
                ForEach(levels, id: \.self) { level in
                    Button(config.effort == level ? "✓  " + effortName(level) : effortName(level)) {
                        if level != "off" { store.rememberEffort(level, for: config.model) }
                        store.inference = Inference(model: config.model, effort: level)
                    }
                }
            }
            Divider()
            Section("模型") {
                ForEach(store.models) { model in
                    Button(inferenceLabel(model: model, config: config)) {
                        store.inference = Inference(model: model.id, effort: store.rememberedEffort(for: model))
                    }
                }
            }
        } label: {
            HStack(spacing: 5) {
                Text(current?.menuName ?? config.model).lineLimit(1).truncationMode(.middle)
                Text(config.modeTitle(for: current)).foregroundStyle(.secondary).fixedSize()
            }
            .font(.system(size: 13))
            .foregroundStyle(.primary)
            .padding(.horizontal, 10).padding(.vertical, 5)
            .background(Color.primary.opacity(0.045), in: Capsule())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .buttonStyle(.plain)
        .frame(maxWidth: compact ? 148 : 240, alignment: .trailing)
        .disabled(!store.online || store.sending)
        .help("当前模型 " + (current?.label ?? config.model) + "，后续发送沿用此设置")
    }

    private func inferenceLabel(model: ModelChoice, config: Inference) -> String {
        let mark = model.id == config.model ? "✓  " : ""
        let badge: String
        if store.draftImages.isEmpty { badge = "" }
        else if model.image_mode == "native" { badge = " · 原图" }
        else if model.image_mode == nil { badge = " · 不支持图片" }
        else { badge = " · 本地识别" }
        return mark + model.menuName + badge
    }

    private var recipientMenu: some View {
        let current = store.agents.first { $0.id == store.recipient } ?? store.selected
        let display = current?.displayName(in: store.models, override: store.inference?.model)
        return Menu {
            if store.recipient != nil {
                Button("会话默认助手") { store.recipient = nil; store.useWorkflow = false; store.inference = nil }
            }
            ForEach(store.agents) { choice in
                Button(choice.displayName(in: store.models)) {
                    store.recipient = choice.id
                    store.useWorkflow = false
                    store.inference = nil
                }
            }
        } label: {
            HStack(spacing: 4) {
                Text(current?.name ?? "默认助手")
                    .lineLimit(1)
                    .truncationMode(.middle)
                Image(systemName: "chevron.down").font(.system(size: 8.5, weight: .semibold))
            }
            .font(.caption.weight(.medium))
            .foregroundStyle(Color.inkSecondary)
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(Color.mist.opacity(0.65), in: Capsule())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .tint(store.recipient == nil ? .ink : .clay)
        .frame(maxWidth: compact ? 130 : 205, alignment: .trailing)
        .fixedSize()
        .help(display ?? "选择接收助手")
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
            .buttonStyle(.plain)
            .disabled(turn.status == "stopping")
            .help(turn.status == "queued" ? "撤回排队消息" : "停止生成，保留已生成的内容")
            .accessibilityLabel(turn.status == "queued" ? "撤回排队消息" : "停止生成")
        }
        Button { send() } label: {
            HStack(spacing: 4) {
                if queueing { Text(target == nil ? "排队" : "引导").font(.caption.weight(.semibold)) }
                Image(systemName: "arrow.up").font(.system(size: 14, weight: .semibold))
            }
            .fixedSize()
            .padding(.horizontal, queueing ? 10 : 0)
            .frame(minWidth: 30, minHeight: 30)
            .foregroundStyle(.white)
            .background(Color.clay.opacity(canSubmit ? 1 : 0.35), in: Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!canSubmit)
        .help(placeholder)
        .accessibilityLabel(target != nil ? "引导本轮" : queueing ? "排队发送" : "发送消息")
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

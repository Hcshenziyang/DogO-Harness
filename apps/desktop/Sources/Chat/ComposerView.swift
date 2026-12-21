import SwiftUI
import AppKit
import UniformTypeIdentifiers

struct ComposerView: View {
    @EnvironmentObject var store: Workspace
    @Binding var panel: Sheet?
    var composerFocused: FocusState<Bool>.Binding
    let compact: Bool
    @LocalState private var dropping = false

    // 正在运行时为引导、停止和排队留出空间。输入控件本身不随布局重建。
    private var condensed: Bool { compact || store.history?.progress.turns.isEmpty == false }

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
                    Label("未选工作目录，本轮无法使用项目文件、项目技能和命令。", systemImage: "folder.badge.questionmark")
                        .font(.caption)
                        .foregroundStyle(Color.clay)
                        .padding(.horizontal, 4)
                }

                if store.imageMode != nil, let model = store.selectedModel,
                   store.history?.messages.contains(where: { $0.images?.isEmpty == false }) == true {
                    Toggle("本轮允许读取其他模型或工作目录下的历史图片", isOn: Binding(
                        get: { store.shareImagesWith == model },
                        set: { store.shareImagesWith = $0 ? model : nil }
                    ))
                    .toggleStyle(.checkbox).font(.caption).foregroundStyle(Color.inkSecondary)
                    .disabled(store.sending)
                    .help(store.imageMode == "native" ? "向 \(model) 发送上下文中的历史原图" : "允许 \(model) 按需读取历史图片中的文字")
                }
                if store.loadingImages {
                    ProgressView("正在载入图片…").controlSize(.small)
                }
                if !store.draftImages.isEmpty {
                    DraftImages()
                }
                TextField(
                    store.draftImages.isEmpty && store.history?.progress.turns.first?.acceptsGuidance == true
                        ? "补充要求后点「引导本轮」，回车排队发送…"
                        : "描述任务，或提出问题…",
                    text: $store.draft,
                    axis: .vertical
                )
                .textFieldStyle(.plain)
                .lineLimit(2...(compact ? 6 : 9))
                .font(.system(size: 15.5))
                .focused(composerFocused)
                .onPasteCommand(of: ImageAttachment.types) { providers in
                    addImages(providers)
                }
                .disabled(store.sending)
                .onKeyPress(.return, phases: .down) { key in
                    guard !key.modifiers.contains(.shift),
                          (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() != true else { return .ignored }
                    Task { await store.submit() }
                    return .handled
                }
                .padding(.horizontal, 4)

                if let inference = store.inference {
                    HStack(spacing: 6) {
                        Image(systemName: "cpu")
                        Text("仅本轮 · " + inference.model).lineLimit(1).truncationMode(.middle)
                        Button { store.inference = nil } label: { Image(systemName: "xmark.circle.fill") }
                            .buttonStyle(.plain)
                            .help("恢复助手默认模型")
                            .disabled(store.sending)
                    }
                    .font(.caption)
                    .foregroundStyle(Color.clay)
                }
                if ClientFeatures.isVisible(.collaboration),
                   store.useWorkflow, store.workflowAvailable, let profile = store.receiverProfile {
                    #if DOGO_PLUGIN_COLLABORATION
                    WorkflowSummary(profile: profile)
                    #endif
                }

                HStack(spacing: 8) {
                    if condensed {
                        extraMenu
                    } else {
                        leftControls
                    }
                    Spacer(minLength: 2)
                    PermissionMenu(selection: store.conversationMode, effective: store.permissionMode,
                                   inherit: "跟随助手", compact: condensed) { store.conversationMode = $0 }
                        .disabled(store.sending)
                        .help("权限模式 · 仅影响下一次发送，不改变引导中的任务")
                    inferenceMenu
                    recipientMenu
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
        }
        .frame(maxWidth: 780)
        .overlay {
            if dropping {
                RoundedRectangle(cornerRadius: 20)
                    .stroke(Color.clay, style: StrokeStyle(lineWidth: 2, dash: [6, 5]))
                    .allowsHitTesting(false)
            }
        }
        .onDrop(of: ImageAttachment.types + [.fileURL], isTargeted: $dropping) { providers in
            guard !store.sending else { return false }
            addImages(providers)
            return true
        }
    }

    @ViewBuilder private var leftControls: some View {
        Button(action: insertAttachment) {
            Image(systemName: "paperclip")
                .frame(width: 26, height: 26)
                .background(Color.mist.opacity(0.65), in: Circle())
        }
        .foregroundStyle(Color.inkSecondary)
        .help("添加图片或插入文本文件")
        .accessibilityLabel("添加图片或文本文件")
        .disabled(!store.online || store.sending)

        if store.active == nil {
            Menu { projectChoices } label: {
                Label(store.folder == nil ? "普通会话" : "切换项目", systemImage: store.folder == nil ? "bubble.left.and.bubble.right" : "folder")
                    .lineLimit(1).truncationMode(.middle)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(Color.inkSecondary)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .tint(.inkSecondary)
            .fixedSize()
            .disabled(!store.online || store.sending)
            .help(store.folder?.name ?? "本轮使用默认工作目录")
            .accessibilityLabel(store.folder?.name ?? "本轮使用默认工作目录")
        }
        if let project = store.project {
            Menu { workspaceChoices(project) } label: {
                Label(store.selectedSpace == nil ? "选择目录" : "工作目录", systemImage: "folder.badge.gearshape")
                    .lineLimit(1).truncationMode(.middle)
                    .font(.caption.weight(.medium))
                    .foregroundStyle(store.selectedSpace == nil ? Color.clay : Color.inkSecondary)
            }
            .menuStyle(.borderlessButton)
            .menuIndicator(.hidden)
            .tint(store.selectedSpace == nil ? .clay : .inkSecondary)
            .fixedSize()
            .help(store.spaceLabel)
            .disabled(!store.online || store.sending || store.loadingSpaces)
        }

        skillMenu

        if ClientFeatures.isVisible(.collaboration), store.workflowAvailable || store.useWorkflow {
            Toggle("协作流程", isOn: $store.useWorkflow)
                .toggleStyle(.switch)
                .controlSize(.small)
                .font(.caption)
                .foregroundStyle(store.useWorkflow ? Color.clay : Color.inkSecondary)
                .disabled(!store.online || store.sending)
        }
    }

    private var extraMenu: some View {
        Menu {
            Button("添加图片或文本文件…", systemImage: "paperclip", action: insertAttachment)
            Menu("技能", systemImage: "sparkles") { skillChoices }
            if store.active == nil {
                Menu("项目 · " + (store.folder?.name ?? "普通会话")) { projectChoices }
            }
            if let project = store.project {
                Menu("工作目录 · " + store.spaceLabel) { workspaceChoices(project) }
                    .disabled(store.loadingSpaces)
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
        .help(ClientFeatures.isVisible(.collaboration) ? "附件、技能、工作目录与协作流程" : "附件、技能与工作目录")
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
        if store.missingSpace && store.spaces.isEmpty {
            Button("不使用工作目录，继续聊天") { store.missingSpace = false }
        }
        ForEach(store.spaces) { space in
            let mark = space.id == store.selectedSpace ? "✓  " : ""
            let suffix = store.folder?.workspace_root == space.root ? "（默认）" : ""
            Button(mark + space.root + suffix) {
                store.selectedSpace = space.id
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
                    if store.project == project { store.selectedSpace = space.id }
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

    private var skillMenu: some View {
        let skills = visibleSkills
        let title = skills.isEmpty ? "技能" : "技能 \(skills.count)"
        return Menu { skillChoices } label: {
            Label(title, systemImage: "sparkles")
                .font(.caption.weight(.medium))
                .foregroundStyle(Color.inkSecondary)
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(Color.mist.opacity(0.65), in: Capsule())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .tint(.inkSecondary)
        .disabled(!store.online || store.sending)
    }

    private var inferenceMenu: some View {
        let prefs = store.receiverProfile?.id == store.receiver?.id ? store.receiverProfile?.preferences : nil
        let config = store.inference ?? Inference(model: store.receiver?.model ?? "", effort: prefs?.effort ?? "", quick: prefs?.quick ?? false)
        let levels = store.models.first { $0.id == config.model }?.efforts ?? []
        let label = config.quick ? "快速" : config.effort.isEmpty ? "默认" : "思考 " + effortName(config.effort)
        return Menu {
            Button("使用助手默认设置") { store.inference = nil }
            Section("仅本次发送 · 主助手") {
                ForEach(store.models) { model in
                    let badge = store.draftImages.isEmpty ? "" : (model.image_mode == "native" ? " · 原图" : model.image_mode == nil ? " · 不支持图片" : " · 本地识别")
                    Button((model.id == config.model ? "✓  " : "") + model.label + badge) {
                        store.inference = Inference(model: model.id)
                    }
                }
            }
            Section("回复模式") {
                Button("默认") { store.inference = Inference(model: config.model) }
                Button("快速回复") { store.inference = Inference(model: config.model, quick: true) }
                ForEach(levels, id: \.self) { effort in
                    Button("思考 · " + effortName(effort)) {
                        store.inference = Inference(model: config.model, effort: effort)
                    }
                }
            }
        } label: {
            Text(label == "默认" ? (store.inference == nil ? "模型与模式" : "本轮模型") : label)
                .font(.caption.weight(.medium))
                .foregroundStyle(store.inference == nil ? Color.inkSecondary : Color.clay)
                .padding(.horizontal, 9)
                .padding(.vertical, 5)
                .background(store.inference == nil ? Color.mist.opacity(0.65) : Color.claySoft, in: Capsule())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize()
        .disabled(!store.online || store.sending)
        .tint(store.inference == nil ? .inkSecondary : .clay)
        .help("当前模型 " + config.model + "，临时选择只对本轮生效")
    }

    private var recipientMenu: some View {
        let current = store.agents.first { $0.id == store.recipient } ?? store.selected
        let display = current?.displayName(in: store.models, override: store.inference?.model)
        return Menu {
            if store.active != nil {
                Button("默认助手") { store.recipient = nil; store.useWorkflow = false; store.inference = nil }
            }
            ForEach(store.agents) { choice in
                Button(choice.displayName(in: store.models)) {
                    if store.active == nil { store.select(nil, agent: choice.id, project: store.project) }
                    else { store.recipient = choice.id; store.useWorkflow = false; store.inference = nil }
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
        .frame(maxWidth: condensed ? 104 : 132, alignment: .trailing)
        .fixedSize()
        .help(display ?? "选择接收助手")
        .disabled(!store.online || store.sending)
    }

    @ViewBuilder private var turnActions: some View {
        let queueing = store.history?.progress.turns.isEmpty == false
        if let turn = store.history?.progress.turns.first {
            if turn.acceptsGuidance {
                Button { Task { await store.steer(turn) } } label: {
                    Label("引导本轮", systemImage: "arrow.turn.up.right")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(Color.clay)
                        .fixedSize()
                        .padding(.horizontal, 10)
                        .frame(height: 30)
                        .background(Color.claySoft, in: Capsule())
                }
                .buttonStyle(.plain)
                .disabled(!store.canSteer)
                .help(store.draftImages.isEmpty ? "补充给本轮主助手，在下一次推理时生效。已开始的操作不会回滚。" : "带图消息请排队发送")
            }
            Button { Task { await store.stop(turn) } } label: {
                Image(systemName: "stop.fill")
                    .font(.system(size: 11.5))
                    .frame(width: 30, height: 30)
                    .foregroundStyle(.white)
                    .background(Color.ink, in: Circle())
            }
            .buttonStyle(.plain)
            .disabled(turn.status == "stopping")
            .help(turn.status == "queued" ? "撤回排队消息" : "停止生成，保留已生成的内容")
            .accessibilityLabel(turn.status == "queued" ? "撤回排队消息" : "停止生成")
        }
        Button { Task { await store.submit() } } label: {
            HStack(spacing: 4) {
                if queueing { Text("排队").font(.caption.weight(.semibold)) }
                Image(systemName: "arrow.up").font(.system(size: 14, weight: .semibold))
            }
            .fixedSize()
            .padding(.horizontal, queueing ? 10 : 0)
            .frame(minWidth: 30, minHeight: 30)
            .foregroundStyle(.white)
            .background(Color.clay.opacity(store.canSend ? 1 : 0.35), in: Capsule())
        }
        .buttonStyle(.plain)
        .disabled(!store.canSend)
        .help(queueing ? "排队发送，当前任务结束后再处理" : "发送消息，Shift 加回车换行")
        .accessibilityLabel(queueing ? "排队发送" : "发送消息")
    }

    private func insertAttachment() {
        let picker = NSOpenPanel()
        picker.prompt = "添加"
        picker.allowsMultipleSelection = true
        picker.message = "选择图片或一个 UTF-8 文本文件。图片也可以拖入或粘贴。"
        guard picker.runModal() == .OK else { return }
        if picker.urls.count == 1, let file = picker.url,
           UTType(filenameExtension: file.pathExtension)?.conforms(to: .image) != true {
            do { try store.insertText(file); composerFocused.wrappedValue = true }
            catch { store.report(error) }
        } else {
            addImages(picker.urls.map { NSItemProvider(object: $0 as NSURL) })
        }
    }

    private func addImages(_ providers: [NSItemProvider]) {
        let chat = store.active?.id, agent = store.agent, project = store.project
        guard !store.sending, !store.loadingImages, !providers.isEmpty else { return }
        guard store.draftImages.count + providers.count <= 4 else {
            store.issue = "每条消息最多 4 张图片。"
            return
        }
        store.loadingImages = true
        Task {
            defer { store.loadingImages = false }
            do {
                var images = [Data]()
                for provider in providers {
                    images.append(try await ImageAttachment.load(provider))
                }
                guard !store.sending, store.active?.id == chat, store.agent == agent, store.project == project else { return }
                let combined = store.draftImages + images
                guard combined.count <= 4, combined.reduce(0, { $0 + $1.count }) <= 8 * 1024 * 1024 else {
                    throw Problem(error: "每条消息最多 4 张图片，合计不超过 8 MiB。")
                }
                store.draftImages = combined
                composerFocused.wrappedValue = true
            } catch { store.report(error) }
        }
    }
}

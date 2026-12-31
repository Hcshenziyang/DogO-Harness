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
    @LocalState private var extrasOpen = false
    @LocalState private var skillQuery = ""

    private var discussion: Turn? { store.discussionTarget }
    private var target: Turn? { discussion ?? store.guidanceTarget }
    private var running: Bool { store.history?.progress.turns.isEmpty == false }
    private var placeholder: String {
        if let discussion {
            return discussion.acceptsDiscussion
                ? "与调度 Agent 讨论，由它判断是否调整执行…"
                : "暂时无法讨论，可按 ⌘↩ 排队发送…"
        }
        if target != nil && !store.draftImages.isEmpty { return "图片将直接引导本轮，⌘↩ 排队发送…" }
        if target != nil { return "回车引导当前任务，⌘↩ 排队发送…" }
        if let task = store.continuingTask { return "继续任务 #\(task.id)，补充要求或反馈…" }
        return running ? "暂时无法引导，回车排队发送…" : "提问或描述任务，$ 或 / 选择技能…"
    }
    private func send(queue: Bool = false) {
        if !queue, let turn = discussion { Task { await store.discuss(turn) } }
        else if !queue, let turn = target { Task { await store.steer(turn) } }
        else { Task { await store.submit() } }
    }

    private var shortcutHint: String {
        if let discussion { return discussion.acceptsDiscussion ? "↩ 讨论 · ⌘↩ 排队" : "暂时无法讨论 · ⌘↩ 排队" }
        return target == nil ? "回车排队" : "↩ 引导 · ⌘↩ 排队"
    }

    private var sendButton: (title: String, icon: String, accessibility: String, enabled: Bool) {
        if discussion != nil { return ("讨论", "bubble.left", "与调度 Agent 讨论", store.canDiscuss) }
        if target != nil { return ("引导", "arrow.turn.up.right", "引导本轮", store.canSteer) }
        if running { return ("排队", "text.badge.plus", "排队发送", store.canSend) }
        return ("", "arrow.up", "发送消息", store.canSend)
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
                    guard !store.sending, let skill = suggestions.first else { return .ignored }
                    complete(skill)
                    return .handled
                }
                .frame(height: fieldHeight, alignment: .top)
                .clipped()
                .padding(.horizontal, 4)

                HStack(spacing: 8) {
                    extraMenu
                    Spacer(minLength: 2)
                    PermissionMenu(selection: store.conversationMode, effective: store.runningPermissionTarget?.permission_mode ?? store.permissionMode,
                                   inherit: "跟随全局", compact: compact,
                                   running: store.runningPermissionTarget,
                                   manage: { panel = .permissions }) { store.conversationMode = $0 }
                        .disabled(store.sending || store.switchingPermission)
                        .help("调整主任务上限。收紧权限也会限制已排队任务，调宽权限只影响当前和后续新任务。")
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
                if !running || store.taskDraft.custom {
                    TaskChoice().layoutPriority(1)
                } else if !compact {
                    Text(shortcutHint)
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
            }
            .padding(.horizontal, 6)
        }
        .frame(maxWidth: 780)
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

    private var suggestions: [SkillInfo] {
        guard let token = input.completionToken else { return [] }
        let prefix = token.dropFirst().lowercased()
        return Array(visibleSkills.lazy.filter { $0.name.lowercased().hasPrefix(prefix) }.prefix(5))
    }
    private func complete(_ skill: SkillInfo) {
        guard let token = input.completionToken else { return }
        store.draft.removeLast(token.count)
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
        Button {
            skillQuery = ""
            extrasOpen.toggle()
        } label: {
            Image(systemName: "plus")
                .font(.system(size: 13, weight: .medium))
                .rotationEffect(.degrees(extrasOpen ? 45 : 0))
                .foregroundStyle(extrasOpen ? Color.clay : Color.inkSecondary)
                .frame(width: 28, height: 28)
                .background(extrasOpen ? Color.claySoft : Color.mist, in: Circle())
                .motion(.disclosure, value: extrasOpen)
        }
        .buttonStyle(PickerRowStyle(radius: 14))
        .popover(isPresented: $extrasOpen, arrowEdge: .top) {
            VStack(alignment: .leading, spacing: 2) {
                extraAction("添加图片或文本文件…", icon: "paperclip", action: insertAttachment)
                if let model = historyImageModel {
                    Toggle("本轮共享其他模型或目录的历史图片", isOn: Binding(
                        get: { store.shareImagesWith == model },
                        set: { store.shareImagesWith = $0 ? model : nil }
                    ))
                    .toggleStyle(.switch).controlSize(.small)
                    .padding(8).help(imageShareHelp)
                }
                if let turn = store.history?.progress.turns.first {
                    Divider().padding(5)
                    if discussion != nil, turn.acceptsGuidance {
                        extraAction("直接调整本轮执行", icon: "arrow.turn.up.right") {
                            Task { await store.steer(turn) }
                        }
                        .disabled(!store.canSteer)
                        .help("不经过讨论，直接发送新的执行要求")
                    }
                    extraAction("排队发送", icon: "text.badge.plus", hint: "⌘↩") { send(queue: true) }
                        .disabled(!store.canSend)
                    if turn.status == "running" && turn.command == nil && turn.pausing != true {
                        extraAction("当前步骤后暂停", icon: "pause.circle") {
                            Task { await store.control(turn.id, action: "pause") }
                        }
                    }
                }
                Divider().padding(5)
                skillChoices
            }
            .font(.callout)
            .padding(6)
            .frame(width: 316)
            .onExitCommand { extrasOpen = false }
        }
        .onChange(of: store.active?.id) { _, _ in extrasOpen = false }
        .onChange(of: !store.online || store.sending) { _, disabled in if disabled { extrasOpen = false } }
        .disabled(!store.online || store.sending)
        .help("附件与技能")
        .accessibilityLabel("更多输入选项")
    }

    private func extraAction(_ title: String, icon: String, hint: String? = nil, action: @escaping () -> Void) -> some View {
        Button {
            extrasOpen = false
            action()
        } label: {
            HStack(spacing: 9) {
                Image(systemName: icon).frame(width: 18).foregroundStyle(Color.inkSecondary)
                Text(title)
                Spacer()
                if let hint { Text(hint).foregroundStyle(Color.inkSecondary) }
            }
            .padding(.horizontal, 9).frame(height: 34)
        }
        .buttonStyle(PickerRowStyle())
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
        .fixedSize(horizontal: false, vertical: true)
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
        let query = skillQuery.trimmingCharacters(in: .whitespacesAndNewlines)
        let results = skills.filter { query.isEmpty || $0.name.localizedStandardContains(query) || $0.description.localizedStandardContains(query) }
        HStack(spacing: 8) {
            Image(systemName: "sparkles").foregroundStyle(Color.clay)
            if skills.count > 4 || !skillQuery.isEmpty {
                TextField("搜索技能", text: $skillQuery)
                    .textFieldStyle(.plain)
                    .onSubmit { if let first = results.first { insert(first) } }
            } else {
                Text("技能").font(.callout.weight(.medium))
                Spacer()
            }
            Button("刷新技能", systemImage: "arrow.clockwise") { Task { await store.refreshSkills() } }
                .buttonStyle(ToolbarIconStyle()).labelStyle(.iconOnly).help("刷新技能")
        }
        .padding(.horizontal, 10)
        if results.isEmpty {
            Text(skills.isEmpty ? "暂无技能，可在「设置 → 通用与技能」中添加" : "未找到技能")
                .font(.callout).foregroundStyle(Color.inkSecondary).padding(10)
        } else {
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(results) { skill in
                        Button { insert(skill) } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text("$" + skill.name).fontWeight(.medium).lineLimit(1)
                                Text(skill.description).font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                            }
                            .padding(.horizontal, 10)
                            .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                        }
                        .buttonStyle(PickerRowStyle()).help(skill.description)
                    }
                }
            }
            .frame(height: CGFloat(min(results.count, 4)) * 44)
        }
    }

    private func insert(_ skill: SkillInfo) {
        extrasOpen = false
        store.insertSkill(skill)
        composerFocused.wrappedValue = true
    }

    private var inferenceMenu: some View {
        let config = store.currentInference
        let current = store.models.first { $0.id == config.model }
        let effort = EffortScale(current, effort: config.effort).selected
        let label = current?.menuName ?? (config.model.isEmpty ? "选择模型" : config.model)
        return Button {
            inferenceOpen.toggle()
        } label: {
            HStack(spacing: 4) {
                Text(label).lineLimit(1).truncationMode(.middle)
                if let effort {
                    Text(effortName(effort))
                        .foregroundStyle(Color.secondary)
                        .lineLimit(1).truncationMode(.tail)
                }
            }
            .font(.system(size: 13))
            .padding(.horizontal, 10)
            .frame(height: 28)
            .background(Color.primary.opacity(inferenceOpen ? 0.055 : 0.04), in: Capsule())
            .contentShape(Capsule())
        }
        .buttonStyle(.plain)
        .anchorPreference(key: InferenceAnchor.self, value: .bounds) { bounds in
            guard inferenceOpen else { return nil }
            return InferenceAnchor.Target(bounds: bounds, store: store) { inferenceOpen = false }
        }
        .onChange(of: store.active?.id) { _, _ in inferenceOpen = false }
        .onChange(of: store.online) { _, online in if !online { inferenceOpen = false } }
        .disabled(!store.online || store.sending)
        .help("模型建议 · " + (current?.sourcedName ?? config.model) + "，实际使用的模型见执行追踪")
        .accessibilityLabel("模型建议 " + (current?.sourcedName ?? config.model))
        .accessibilityValue(effort.map(effortName) ?? "")
        .accessibilityHint("为本轮建议初始模型和思考强度")
    }

    @ViewBuilder private var turnActions: some View {
        let action = sendButton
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
                if !action.title.isEmpty { Text(action.title).font(.caption.weight(.semibold)) }
                Image(systemName: action.icon)
                    .font(.system(size: 14, weight: .semibold))
                    .contentTransition(.opacity)
            }
            .fixedSize()
            .padding(.horizontal, running ? 10 : 0)
            .frame(minWidth: 30, minHeight: 30)
            .foregroundStyle(.white)
            .background(Color.clay.opacity(action.enabled ? 1 : 0.35), in: Capsule())
        }
        .buttonStyle(PressFeedback())
        .motion(.state, value: action.enabled)
        .disabled(!action.enabled)
        .help(placeholder)
        .accessibilityLabel(action.accessibility)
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
        let chat = store.active?.id, project = store.project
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
                guard !store.sending, store.active?.id == chat, store.project == project else { return }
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

private struct TaskChoice: View {
    @EnvironmentObject private var store: Workspace
    @LocalState private var open = false

    private var title: String {
        if let task = store.continuingTask {
            return (store.taskDraft.correction ? "纠正任务 " : "继续任务 ") + "#\(task.id)"
        }
        if store.taskDraft.continuation != nil { return "请重新选择任务" }
        return store.taskDraft.custom ? "新任务 · 已设验收" : "新任务"
    }

    var body: some View {
        Button { open.toggle() } label: {
            HStack(spacing: 5) {
                Image(systemName: store.taskDraft.continuation == nil ? "checklist" : "arrow.turn.down.right")
                Text(title).lineLimit(1)
                MenuChevron()
            }.font(.system(size: 12.5, weight: .medium))
        }
        .buttonStyle(ComposerControlStyle(open: open, emphasized: store.taskDraft.custom, tint: .clay))
        .disabled(store.sending || store.loading)
        .help("选择新任务或继续上次任务，设置交付验收条件")
        .accessibilityLabel(title + " · 任务与验收")
        .onChange(of: store.active?.id) { _, _ in open = false }
        .popover(isPresented: $open, arrowEdge: .top) {
            VStack(alignment: .leading, spacing: 12) {
                HStack {
                    Text("本次发送").font(.headline)
                    Spacer()
                    Button("完成") { open = false }.buttonStyle(SoftPillStyle())
                }
                if let previous = store.previousTask {
                    Picker("任务", selection: Binding(get: { store.continuingTask != nil }, set: { continuing in
                        store.taskDraft.continuation = continuing ? Workspace.TaskDraft.Link(previous) : nil
                        store.taskDraft.correction = false
                    })) {
                        Text("新任务").tag(false)
                        Text("继续任务 #\(previous.id)").tag(true)
                    }.labelsHidden().pickerStyle(.segmented)
                }
                if let task = store.continuingTask {
                    Text(verbatim: task.goal).font(.callout.weight(.medium)).lineLimit(3).help(task.goal)
                    if let criteria = task.acceptance {
                        Text(verbatim: "沿用验收条件 · " + criteria).lineLimit(3).help(criteria)
                    }
                    Text(task.continuationLabel(store.permissionMode))
                    if let reason = task.limitReason {
                        Text(verbatim: reason).font(.caption).foregroundStyle(Color.inkSecondary)
                            .lineLimit(3).help(reason)
                    }
                    if let policy = task.policyLabel { Text(verbatim: policy).font(.caption).foregroundStyle(Color.inkSecondary) }
                    Text("沿用任务目标，新的要求写在消息中。更换模型或工作目录时请新建任务。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    Toggle("这次补充是在纠正上次结果", isOn: $store.taskDraft.correction)
                    Text("勾选后，复盘会把本次反馈记为一次用户纠正。").font(.caption).foregroundStyle(Color.inkSecondary)
                } else if store.taskDraft.continuation != nil {
                    Text("原任务已更新。请重新选择要继续的任务或新建任务。")
                        .foregroundStyle(Color.statusWarning)
                    Button("使用新任务") {
                        store.taskDraft.continuation = nil
                        store.taskDraft.correction = false
                    }
                } else {
                    Text("验收条件（可选）").font(.callout.weight(.medium))
                    TextField("例如，修复后运行相关测试并说明结果", text: $store.taskDraft.acceptance, axis: .vertical)
                        .lineLimit(2...6).textFieldStyle(.roundedBorder)
                    let count = store.taskDraft.criteria.unicodeScalars.count
                    Text("每条新消息默认开启新任务。运行时可以直接补充要求。")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    if count > 0 {
                        Text("\(count) / 1000 字").font(.caption.monospacedDigit())
                            .foregroundStyle(count > 1000 ? Color.statusDanger : Color.inkSecondary)
                    }
                }
            }
            .font(.callout)
            .padding(16)
            .frame(width: 340)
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

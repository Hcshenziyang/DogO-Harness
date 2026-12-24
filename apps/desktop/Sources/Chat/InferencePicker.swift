import SwiftUI
import AppKit

/// 思考档位的中文展示名；取值沿用后端的 off/low/medium/high/xhigh/max。
func effortTitle(_ value: String) -> String {
    ["on": "开启", "off": "关闭", "low": "低", "medium": "中", "high": "高", "xhigh": "超高", "max": "最大"][value] ?? "默认"
}

/// ChatGPT / Claude 风格的模型与思考菜单。
/// 一级：模型行（进入二级模型列表）+ 分段式思考档位 + 跟随助手默认；
/// 二级：搜索与分组模型列表，选中项仅打勾。
struct InferencePicker: View {
    @EnvironmentObject var store: Workspace
    @LocalState private var choosingModel = false
    @LocalState private var query = ""
    @LocalState private var highlighted: String?
    @LocalState private var searchActive = false
    @LocalState private var keyMonitor: Any?
    @LocalState private var scrollToken = 0
    @FocusState private var searchFocused: Bool

    private var prefs: AssistantPreferences? {
        store.receiverProfile?.id == store.receiver?.id ? store.receiverProfile?.preferences : nil
    }
    private var config: Inference {
        store.inference ?? Inference(model: store.receiver?.model ?? "", effort: prefs?.effort ?? "")
    }
    private var current: ModelChoice? {
        store.models.first { $0.id == config.model }
    }

    var body: some View {
        VStack(spacing: 0) {
            if choosingModel {
                modelList
            } else {
                mainPanel
            }
        }
        .frame(width: 292)
        .onAppear { choosingModel = false }
        .onDisappear { removeKeys() }
    }

    // MARK: - 一级

    private var mainPanel: some View {
        let choice = current
        let levels = choice?.efforts ?? []
        let effective = config.effectiveEffort(for: choice)
        return VStack(spacing: 0) {
            Button {
                openModelList()
            } label: {
                HStack(spacing: 8) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(choice?.menuName ?? (config.model.isEmpty ? "选择模型" : config.model))
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(Color.ink)
                            .lineLimit(1)
                            .truncationMode(.middle)
                        Text(sourceLine(choice))
                            .font(.system(size: 11))
                            .foregroundStyle(Color.inkSecondary)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                    Spacer(minLength: 8)
                    Image(systemName: "chevron.right")
                        .font(.system(size: 10, weight: .medium))
                        .foregroundStyle(Color.inkSecondary.opacity(0.75))
                }
                .padding(.horizontal, 12)
                .frame(height: 44)
                .contentShape(Rectangle())
            }
            .buttonStyle(MenuRowButtonStyle())
            .accessibilityLabel("模型，当前 \(choice?.sourcedName ?? config.model)")
            .accessibilityHint("查看全部模型")

            menuDivider

            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    Text("思考强度")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(Color.inkSecondary)
                    Spacer()
                    if !effective.isEmpty, !levels.contains(effective) {
                        Text(effortTitle(effective))
                            .font(.system(size: 11))
                            .foregroundStyle(Color.inkSecondary)
                    }
                }

                if levels.isEmpty {
                    Text("当前模型不支持调节思考强度")
                        .font(.system(size: 12))
                        .foregroundStyle(Color.inkSecondary)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .frame(height: 32)
                } else {
                    EffortSegments(levels: levels, value: effective) { level in
                        apply(effort: level)
                    }
                }
            }
            .padding(.horizontal, 12)
            .padding(.top, 10)
            .padding(.bottom, 12)

            menuDivider

            Button {
                store.inference = nil
            } label: {
                HStack {
                    Text("使用助手默认")
                        .font(.system(size: 12.5))
                        .foregroundStyle(store.inference == nil ? Color.inkSecondary : Color.ink)
                    Spacer(minLength: 8)
                    if store.inference == nil {
                        Image(systemName: "checkmark")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(Color.ink)
                    }
                }
                .padding(.horizontal, 12)
                .frame(height: 36)
                .contentShape(Rectangle())
            }
            .buttonStyle(MenuRowButtonStyle())
            .help("助手默认：\(defaultSummary)")
            .accessibilityValue(store.inference == nil ? "已跟随" : "")
        }
    }

    private var menuDivider: some View {
        Divider()
            .overlay(Color.hairline)
            .padding(.horizontal, 12)
    }

    private var defaultSummary: String {
        let model = store.receiver?.model ?? ""
        let label = store.models.first { $0.id == model }?.menuName ?? model
        return [store.receiver?.name ?? "当前助手", label].filter { !$0.isEmpty }.joined(separator: " · ")
    }

    private func sourceLine(_ choice: ModelChoice?) -> String {
        if let choice, !choice.source.isEmpty { return choice.source }
        return choice == nil ? "点击选择模型" : "来源未标注"
    }

    private func apply(effort level: String) {
        if level != "off" { store.rememberEffort(level, for: config.model) }
        store.inference = Inference(model: config.model, effort: level)
    }

    private func openModelList() {
        query = ""
        highlighted = nil
        choosingModel = true
    }

    // MARK: - 二级

    private var filtered: [ModelChoice] {
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return store.models }
        return store.models.filter {
            $0.menuName.localizedCaseInsensitiveContains(text)
                || $0.source.localizedCaseInsensitiveContains(text)
                || $0.id.localizedCaseInsensitiveContains(text)
        }
    }

    private var groups: [(source: String, models: [ModelChoice])] {
        var order = [String]()
        var bucket = [String: [ModelChoice]]()
        for model in filtered {
            let key = model.source.isEmpty ? "模型" : model.source
            if bucket[key] == nil { order.append(key) }
            bucket[key, default: []].append(model)
        }
        return order.map { ($0, bucket[$0] ?? []) }
    }

    private var flat: [ModelChoice] { groups.flatMap(\.models) }

    private var activeID: String? {
        let list = flat
        if let highlighted, list.contains(where: { $0.id == highlighted }) { return highlighted }
        if let selected = list.first(where: { $0.id == config.model }) { return selected.id }
        return list.first?.id
    }

    private var modelList: some View {
        let sections = groups
        let showHeaders = sections.count > 1
        return VStack(spacing: 0) {
            HStack {
                Button {
                    leaveModelList()
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: "chevron.left")
                            .font(.system(size: 10.5, weight: .semibold))
                        Text("选择模型")
                            .font(.system(size: 13, weight: .medium))
                    }
                    .foregroundStyle(Color.ink)
                    .padding(.horizontal, 8)
                    .frame(height: 28)
                    .contentShape(Rectangle())
                }
                .buttonStyle(MenuRowButtonStyle(radius: 7))
                .accessibilityLabel("返回思考设置")
                Spacer()
            }
            .padding(.horizontal, 6)
            .padding(.top, 6)
            .padding(.bottom, 4)

            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(Color.inkSecondary)
                TextField("搜索模型或来源", text: $query)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12.5))
                    .focused($searchFocused)
                    .onSubmit { confirmActive() }
                    .onChange(of: searchFocused) { _, active in searchActive = active }
                if !query.isEmpty {
                    Button {
                        query = ""
                        searchFocused = true
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(Color.inkSecondary.opacity(0.65))
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("清空搜索")
                }
            }
            .padding(.horizontal, 9)
            .frame(height: 30)
            .background(Color.ink.opacity(0.045), in: RoundedRectangle(cornerRadius: 8))
            .overlay(
                RoundedRectangle(cornerRadius: 8)
                    .stroke(searchFocused ? Color.ink.opacity(0.22) : Color.hairline, lineWidth: 1)
            )
            .padding(.horizontal, 10)
            .onAppear { installKeys(); focusSearch() }

            if filtered.isEmpty {
                Text(query.isEmpty ? "暂无可选模型" : "没有匹配的模型")
                    .font(.system(size: 12.5))
                    .foregroundStyle(Color.inkSecondary)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 36)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 1) {
                            ForEach(Array(sections.enumerated()), id: \.offset) { offset, section in
                                if showHeaders {
                                    Text(section.source)
                                        .font(.system(size: 11, weight: .medium))
                                        .foregroundStyle(Color.inkSecondary)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                        .padding(.horizontal, 8)
                                        .padding(.top, offset == 0 ? 8 : 11)
                                        .padding(.bottom, 3)
                                }
                                ForEach(section.models) { model in
                                    modelRow(model).id(model.id)
                                }
                            }
                        }
                        .padding(.horizontal, 6)
                        .padding(.top, showHeaders ? 0 : 6)
                        .padding(.bottom, 8)
                    }
                    .frame(maxHeight: 310)
                    .onChange(of: scrollToken) { _, _ in
                        guard let id = activeID else { return }
                        proxy.scrollTo(id)
                    }
                }
            }
        }
        .onChange(of: query) { _, _ in highlighted = nil }
    }

    private func modelRow(_ model: ModelChoice) -> some View {
        let selected = model.id == config.model
        let active = model.id == activeID
        let badge = imageBadge(model)
        return Button {
            choose(model)
        } label: {
            HStack(spacing: 8) {
                Text(model.menuName)
                    .font(.system(size: 13))
                    .foregroundStyle(Color.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Spacer(minLength: 8)
                if let badge {
                    Text(badge)
                        .font(.system(size: 10))
                        .foregroundStyle(Color.inkSecondary)
                        .padding(.horizontal, 5)
                        .padding(.vertical, 1)
                        .background(Color.ink.opacity(0.05), in: Capsule())
                }
                if selected {
                    Image(systemName: "checkmark")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(Color.ink)
                        .frame(width: 14)
                }
            }
            .padding(.horizontal, 9)
            .frame(height: 33)
            .background(active ? Color.ink.opacity(0.06) : Color.clear, in: RoundedRectangle(cornerRadius: 7))
            .contentShape(RoundedRectangle(cornerRadius: 7))
        }
        .buttonStyle(.plain)
        .onHover { inside in
            if inside { highlighted = model.id }
        }
        .accessibilityLabel(model.menuName + (model.source.isEmpty ? "" : "，来源 " + model.source))
        .accessibilityValue(selected ? "当前模型" : "")
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }

    private func imageBadge(_ model: ModelChoice) -> String? {
        if store.draftImages.isEmpty { return nil }
        if model.image_mode == "native" { return "原图" }
        if model.image_mode == nil { return "不支持图片" }
        return "本地识别"
    }

    private func choose(_ model: ModelChoice) {
        store.inference = Inference(model: model.id, effort: store.rememberedEffort(for: model))
        leaveModelList()
    }

    private func leaveModelList() {
        removeKeys()
        query = ""
        highlighted = nil
        choosingModel = false
    }

    private func move(_ delta: Int) {
        let list = flat
        guard !list.isEmpty else { return }
        guard let activeID, let index = list.firstIndex(where: { $0.id == activeID }) else {
            highlighted = list.first?.id
            scrollToken &+= 1
            return
        }
        let next = min(max(index + delta, 0), list.count - 1)
        highlighted = list[next].id
        scrollToken &+= 1
    }

    private func confirmActive() {
        guard let id = activeID, let model = flat.first(where: { $0.id == id }) else { return }
        choose(model)
    }

    private func focusSearch() {
        DispatchQueue.main.async { searchFocused = true }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.08) {
            if choosingModel, !searchFocused { searchFocused = true }
        }
    }

    /// 单行 TextField 会把方向键用于移动光标；仅在当前弹层窗口内截获列表导航键。
    private func installKeys() {
        guard keyMonitor == nil else { return }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            guard choosingModel, searchActive, event.window?.isKeyWindow == true else { return event }
            switch event.keyCode {
            case 125: move(1); return nil
            case 126: move(-1); return nil
            case 36, 76: confirmActive(); return nil
            case 123 where query.isEmpty:
                leaveModelList()
                return nil
            default: return event
            }
        }
    }

    private func removeKeys() {
        if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
        keyMonitor = nil
        searchActive = false
    }
}

/// Claude 风格的分段控件：浅灰胶囊底，选中项为浮起胶囊。
private struct EffortSegments: View {
    let levels: [String]
    let value: String
    let onSelect: (String) -> Void

    private var selectedBackground: Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            if appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua {
                return NSColor(white: 1, alpha: 0.16)
            }
            return .white
        })
    }

    var body: some View {
        HStack(spacing: 2) {
            ForEach(levels, id: \.self) { level in
                EffortSegment(
                    title: effortTitle(level),
                    selected: level == value,
                    background: selectedBackground
                ) {
                    onSelect(level)
                }
            }
        }
        .padding(3)
        .background(Color.ink.opacity(0.06), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
        .accessibilityElement(children: .contain)
        .accessibilityLabel("思考强度")
    }
}

private struct EffortSegment: View {
    let title: String
    let selected: Bool
    let background: Color
    let action: () -> Void
    @LocalState private var hover = false

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 12, weight: selected ? .medium : .regular))
                .foregroundStyle(selected ? Color.ink : Color.inkSecondary)
                .lineLimit(1)
                .minimumScaleFactor(0.85)
                .frame(maxWidth: .infinity)
                .frame(height: 26)
                .background(
                    selected ? background : (hover ? Color.ink.opacity(0.035) : Color.clear),
                    in: RoundedRectangle(cornerRadius: 8, style: .continuous)
                )
                .shadow(color: selected ? Color.black.opacity(0.07) : Color.clear, radius: 1.5, y: 0.5)
                .contentShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .accessibilityLabel(title)
        .accessibilityValue(selected ? "已选择" : "")
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }
}

/// 菜单行按钮样式：无彩色选中底色，只有轻微悬停反馈。
private struct MenuRowButtonStyle: ButtonStyle {
    var radius: CGFloat = 0
    func makeBody(configuration: Configuration) -> some View {
        Row(configuration: configuration, radius: radius)
    }
    private struct Row: View {
        let configuration: ButtonStyle.Configuration
        let radius: CGFloat
        @LocalState private var hover = false
        var body: some View {
            configuration.label
                .background(
                    configuration.isPressed ? Color.ink.opacity(0.08)
                        : (hover ? Color.ink.opacity(0.045) : Color.clear),
                    in: RoundedRectangle(cornerRadius: radius)
                )
                .contentShape(Rectangle())
                .onHover { hover = $0 }
        }
    }
}

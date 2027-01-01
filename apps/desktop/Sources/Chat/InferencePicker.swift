import SwiftUI
import AppKit

/// 由输入栏提供锚点和对应的会话，在窗口上层展示，分支并排时互不串用。
struct InferenceAnchor: PreferenceKey {
    struct Target {
        let bounds: Anchor<CGRect>
        let store: Workspace
        let dismiss: () -> Void
    }

    static var defaultValue: Target? { nil }

    static func reduce(value: inout Target?, nextValue: () -> Target?) {
        if let next = nextValue() { value = next }
    }
}

struct InferenceOverlay: View {
    let anchor: InferenceAnchor.Target
    @Environment(\.controlActiveState) private var active

    var body: some View {
        GeometryReader { geometry in
            let trigger = geometry[anchor.bounds]
            let above = trigger.minY - 8
            let below = geometry.size.height - trigger.maxY - 8
            let up = above >= 225 || above >= below
            let height = max(0, (up ? above : below) - 10)
            let right = min(geometry.size.width - 10, max(265, trigger.maxX))
            Color.clear.contentShape(Rectangle()).onTapGesture { anchor.dismiss() }
            InferencePicker(limit: min(322, height), dismiss: anchor.dismiss)
                .environmentObject(anchor.store)
                .frame(width: 255, height: height, alignment: up ? .bottom : .top)
                .offset(x: right - 255, y: up ? 10 : trigger.maxY + 8)
        }
        .onChange(of: active) { _, state in
            if state == .inactive { anchor.dismiss() }
        }
    }
}

private struct InferencePicker: View {
    let limit: CGFloat
    let dismiss: () -> Void
    @EnvironmentObject private var store: Workspace
    @LocalState private var choosingModel = false
    @FocusState private var focused: Bool

    private var config: Inference { store.currentInference }
    private var current: ModelChoice? { store.models.first { $0.id == config.model } }
    private var scale: EffortScale { EffortScale(current, effort: config.effort) }

    var body: some View {
        VStack(spacing: 0) {
            if choosingModel && !store.fixedController {
                ModelList(limit: limit, selected: config.model, back: { choosingModel = false })
            } else {
                controls
            }
        }
        .frame(width: 255)
        .background(Color.surface, in: RoundedRectangle(cornerRadius: 16, style: .continuous))
        .overlay {
            RoundedRectangle(cornerRadius: 16, style: .continuous)
                .strokeBorder(Color.primary.opacity(0.1), lineWidth: 0.5).allowsHitTesting(false)
        }
        .shadow(color: .black.opacity(0.075), radius: 12, y: 6)
        .shadow(color: .black.opacity(0.025), radius: 2, y: 1)
        .onExitCommand {
            if choosingModel && !store.fixedController { choosingModel = false } else { dismiss() }
        }
    }

    private var controls: some View {
        VStack(spacing: 10) {
            if store.fixedController {
                Text("调度模型")
                    .font(.caption).foregroundStyle(Color.secondary)
                Text(current?.menuName ?? config.model)
                    .font(.system(size: 13, weight: .medium))
                    .lineLimit(1).truncationMode(.middle)
                    .help(current?.sourcedName ?? config.model)
            } else {
                Text(store.sessionInference == nil ? "跟随默认模型" : "当前会话的模型")
                    .font(.caption).foregroundStyle(Color.secondary)
                Button { choosingModel = true } label: {
                    HStack(spacing: 4) {
                        Text(current?.menuName ?? (config.model.isEmpty ? "选择模型" : config.model))
                            .font(.system(size: 13, weight: .medium))
                            .lineLimit(1).truncationMode(.middle)
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .medium))
                            .foregroundStyle(Color.secondary)
                    }
                    .frame(maxWidth: .infinity, minHeight: 24)
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(current?.sourcedName ?? "选择模型")
                .accessibilityLabel("选择模型，当前 " + (current?.sourcedName ?? config.model))
                .padding(.horizontal, 24)
                .overlay(alignment: .trailing) {
                    Button { store.inference = nil } label: {
                        Image(systemName: "arrow.counterclockwise")
                            .font(.system(size: 13))
                            .foregroundStyle(Color.secondary)
                            .frame(width: 24, height: 24)
                            .contentShape(Rectangle())
                    }
                    .buttonStyle(PressFeedback())
                    .help("跟随默认模型")
                    .accessibilityLabel("跟随默认模型")
                    .disabled(store.sessionInference == nil)
                }
            }
            if !scale.values.isEmpty {
                EffortSlider(scale: scale, select: apply)
                    .id(config.model)
            }
            if store.fixedController {
                if store.sessionInference != nil {
                    Button("恢复默认思考强度") { store.inference = nil }.buttonStyle(.link)
                }
                Text("在「设置 → 调度 Agent」中更换模型")
                    .font(.caption).foregroundStyle(Color.secondary)
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 11)
        .focusable()
        .focusEffectDisabled()
        .focused($focused)
        .onAppear { focused = true }
        .onKeyPress(keys: [.leftArrow, .rightArrow]) { key in
            if let next = scale.adjacent(direction: key.key == .leftArrow ? -1 : 1) {
                apply(next)
            }
            return .handled
        }
        .onKeyPress(.return) {
            guard !store.fixedController else { return .ignored }
            choosingModel = true
            return .handled
        }
    }

    private func apply(_ level: String) {
        guard let current, scale.values.contains(level) else { return }
        store.inference = Inference(model: current.id, effort: level)
    }
}

private struct ModelList: View {
    let limit: CGFloat
    let selected: String
    let back: () -> Void
    @EnvironmentObject private var store: Workspace
    @LocalState private var query = ""
    @LocalState private var highlighted: String?
    @LocalState private var keyMonitor: Any?
    @LocalState private var scrollToken = 0
    @FocusState private var searchFocused: Bool

    private var models: [ModelChoice] {
        store.models.filter { store.allowsSessionModel($0.id) }
    }

    private var groups: [(source: String, models: [ModelChoice])] {
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        var order = [String]()
        var buckets = [String: [ModelChoice]]()
        for model in models where text.isEmpty || model.sourcedName.localizedCaseInsensitiveContains(text)
            || model.id.localizedCaseInsensitiveContains(text) {
            let key = model.source.isEmpty ? "默认" : model.source
            if buckets[key] == nil { order.append(key) }
            buckets[key, default: []].append(model)
        }
        return order.map { ($0, buckets[$0] ?? []) }
    }

    private var flat: [ModelChoice] { groups.flatMap(\.models) }

    private var activeID: String? {
        if let highlighted, flat.contains(where: { $0.id == highlighted }) { return highlighted }
        return flat.first(where: { $0.id == selected })?.id ?? flat.first?.id
    }

    var body: some View {
        let sections = groups
        // 筛选时保持搜索框的位置，避免列表缩短后面板突然跳到鼠标下方。
        let contentHeight = models.count * 29 + Set(models.map(\.source)).count * 28 + 4
        let listHeight = min(max(60, limit - 43), max(64, CGFloat(contentHeight)))
        return VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 6) {
                TextField("选择模型", text: $query)
                    .textFieldStyle(.plain)
                    .font(.system(size: 12.5, weight: .medium))
                    .focused($searchFocused)
                    .accessibilityLabel("搜索模型或来源")
                    .onSubmit { confirmActive() }
                if !query.isEmpty {
                    Button { query = ""; searchFocused = true } label: {
                        Image(systemName: "xmark.circle.fill")
                    }
                    .accessibilityLabel("清空搜索")
                }
                Button(action: back) {
                    Image(systemName: "chevron.backward").font(.system(size: 11, weight: .medium))
                        .frame(width: 22, height: 24)
                }
                .accessibilityLabel("返回思考设置")
            }
            .foregroundStyle(Color.secondary)
            .buttonStyle(.plain)
            .frame(height: 35)
            .padding(.leading, 13).padding(.trailing, 8)
            if sections.isEmpty {
                Text(query.isEmpty ? "暂无可选模型" : "没有匹配的模型")
                    .font(.callout).foregroundStyle(Color.secondary)
                    .frame(maxWidth: .infinity).frame(height: listHeight)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 0) {
                            ForEach(sections, id: \.source) { section in
                                Text(section.source)
                                    .font(.system(size: 11.5, weight: .medium))
                                    .foregroundStyle(Color.secondary)
                                    .lineLimit(1).truncationMode(.middle)
                                    .frame(height: 28).padding(.horizontal, 9)
                                ForEach(section.models) { model in
                                    row(model).id(model.id)
                                }
                            }
                        }
                        .padding(.horizontal, 4)
                    }
                    .frame(height: listHeight)
                    .scrollBounceBehavior(.basedOnSize)
                    .onAppear { proxy.scrollTo(selected) }
                    .onChange(of: scrollToken) { _, _ in
                        if let id = activeID { proxy.scrollTo(id) }
                    }
                    .onChange(of: query) { _, _ in
                        highlighted = nil
                        if let first = sections.first?.models.first { proxy.scrollTo(first.id) }
                    }
                }
            }
        }
        .padding(.bottom, 8)
        .onAppear {
            searchFocused = true
            installKeys()
        }
        .onDisappear {
            if let keyMonitor { NSEvent.removeMonitor(keyMonitor) }
            keyMonitor = nil
        }
    }

    private func row(_ model: ModelChoice) -> some View {
        Button {
            choose(model)
        } label: {
            HStack(spacing: 6) {
                Text(model.menuName)
                    .font(.system(size: 13))
                    .lineLimit(1).truncationMode(.middle)
                Spacer(minLength: 2)
                if !store.draftImages.isEmpty {
                    Text(model.image_mode == "native" ? "原图" : model.image_mode == nil ? "不支持图片" : "本地识别")
                        .font(.system(size: 10)).foregroundStyle(Color.secondary)
                }
                if model.id == selected {
                    Image(systemName: "checkmark").font(.system(size: 11, weight: .medium))
                        .foregroundStyle(Color.secondary)
                }
            }
            .padding(.horizontal, 9)
            .frame(height: 29)
            .background(highlighted == model.id ? Color.primary.opacity(0.05) : .clear, in: Capsule())
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { inside in
            if inside { highlighted = model.id }
            else if highlighted == model.id { highlighted = nil }
        }
        .help(model.sourcedName)
        .accessibilityLabel(model.sourcedName)
        .accessibilityAddTraits(model.id == selected ? [.isSelected] : [])
    }

    private func choose(_ model: ModelChoice) {
        if model.id != selected {
            store.inference = Inference(model: model.id)
        }
        back()
    }

    private func move(_ delta: Int) {
        let list = flat
        guard let id = activeID, let index = list.firstIndex(where: { $0.id == id }) else { return }
        highlighted = list[min(max(index + delta, 0), list.count - 1)].id
        scrollToken &+= 1
    }

    private func confirmActive() {
        guard let id = activeID, let model = flat.first(where: { $0.id == id }) else { return }
        choose(model)
    }

    /// 搜索框会先消费方向键。只有列表在当前窗口取得输入焦点时接管按键。
    private func installKeys() {
        guard keyMonitor == nil else { return }
        keyMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
            guard searchFocused, event.window?.isKeyWindow == true,
                  (event.window?.firstResponder as? NSTextView)?.hasMarkedText() != true else { return event }
            switch event.keyCode {
            case 125: move(1); return nil
            case 126: move(-1); return nil
            case 36, 76: confirmActive(); return nil
            case 53: back(); return nil
            case 123 where query.isEmpty: back(); return nil
            default: return event
            }
        }
    }
}

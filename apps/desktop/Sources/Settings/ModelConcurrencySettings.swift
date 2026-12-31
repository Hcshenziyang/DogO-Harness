import SwiftUI

/// 同时编辑全局和来源上限。每个来源使用后端的稳定 ID，显示名称可以重复。
struct ModelConcurrencySettings: View {
    let sources: [ModelSource]
    @Binding var draft: ModelConcurrency.Draft
    @Binding var busy: Bool
    @EnvironmentObject private var store: Workspace
    @LocalState private var issue: String?
    @LocalState private var applied = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !store.online {
                ContentUnavailableView("本地服务未连接", systemImage: "bolt.slash")
            } else if draft.saved != nil {
                SurfaceCard {
                    HStack {
                        SectionHeading(title: "全局并发上限", subtitle: "所有项目和会话最多可同时发出的模型请求数。")
                        Spacer()
                        field("全局并发上限", text: $draft.global)
                    }
                }
                SectionHeading(title: "各来源并发上限", subtitle: "同一来源的模型共享上限，同时受全局上限约束。排队时会考虑项目优先级和等待时长。")
                ScrollView {
                    SurfaceCard {
                        VStack(spacing: 8) {
                            let ids = sourceIDs
                            ForEach(ids, id: \.self) { id in
                                if id != ids.first { Divider().overlay(Color.hairline) }
                                let name = sources.first { $0.id == id }?.name ?? id
                                HStack(spacing: 12) {
                                    Text(name).font(.callout.weight(.medium)).lineLimit(1)
                                    Text(id).font(.caption.monospaced()).foregroundStyle(Color.inkSecondary)
                                        .lineLimit(1).truncationMode(.middle)
                                    Spacer()
                                    field("\(name) 并发上限", text: Binding(
                                        get: { draft.sources[id] ?? "" },
                                        set: { draft.sources[id] = $0 }
                                    ))
                                }
                            }
                        }
                    }.padding(2)
                }
                HStack {
                    if draft.changes == nil {
                        Text("请输入 1 到 256 之间的整数。").foregroundStyle(Color.statusDanger)
                    } else if applied && !draft.edited {
                        Label("已保存并生效", systemImage: "checkmark").foregroundStyle(Color.statusSuccess)
                    } else {
                        Text("保存后立即生效，已发出的请求会继续执行。").foregroundStyle(Color.inkSecondary)
                    }
                    Spacer()
                    Button("撤销修改") { draft = .init(draft.saved); issue = nil }
                        .buttonStyle(SoftPillStyle())
                        .disabled(!draft.edited)
                    Button("保存并发设置") { save() }
                        .buttonStyle(PrimaryPillStyle())
                        .disabled(draft.changes?.isEmpty != false)
                }
                .font(.callout)
            } else if issue == nil {
                ProgressView("正在读取并发设置…").frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            if let issue {
                HStack {
                    Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
                    if draft.saved == nil {
                        Button("重试") { Task { await load() } }.buttonStyle(SoftPillStyle())
                    }
                }
            }
        }
        .disabled(busy)
        .task(id: store.online) {
            if store.online && !draft.edited { await load() }
        }
    }

    // 尽量与模型面板保持相同顺序。若来源目录暂未返回，仍可按 ID 调整额度。
    private var sourceIDs: [String] {
        let ids = sources.map(\.id).filter { draft.sources[$0] != nil }
        return ids + Set(draft.sources.keys).subtracting(ids).sorted()
    }

    private func field(_ label: String, text: Binding<String>) -> some View {
        let value = ModelConcurrency.Draft.limit(text.wrappedValue)
        return HStack(spacing: 5) {
            TextField(label, text: text)
                .textFieldStyle(.roundedBorder)
                .multilineTextAlignment(.trailing)
                .monospacedDigit()
                .frame(width: 58)
                .foregroundStyle(value == nil ? Color.statusDanger : Color.ink)
                .accessibilityLabel(label)
            Stepper(label, value: Binding(
                get: { value ?? 1 },
                set: { text.wrappedValue = String($0) }
            ), in: ModelConcurrency.Draft.range)
            .labelsHidden()
        }
    }

    private func load() async {
        issue = nil
        do {
            let limits: ModelConcurrency = try await store.api.read("model-concurrency")
            guard !Task.isCancelled else { return }
            draft = .init(limits)
        } catch {
            if !Task.isCancelled { issue = error.localizedDescription }
        }
    }

    private func save() {
        guard !busy, let changes = draft.changes, !changes.isEmpty else { return }
        busy = true
        issue = nil
        applied = false
        Task {
            defer { busy = false }
            do {
                let limits: ModelConcurrency = try await store.api.read("model-concurrency", "PUT", changes)
                draft = .init(limits)
                applied = true
            } catch { issue = error.localizedDescription }
        }
    }
}

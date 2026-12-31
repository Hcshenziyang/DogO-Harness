import SwiftUI
import UniformTypeIdentifiers

/// 只在打开时从本机服务取一次摘要。筛选和导出使用同一份快照，不触发联网或模型调用。
struct SharedKnowledgeView: View {
    let api: API
    @Environment(\.dismiss) private var dismiss
    @LocalState private var page: SharedKnowledgePage?
    @LocalState private var search = ""
    @LocalState private var revision = 0
    @LocalState private var issue: String?
    @LocalState private var saved: Int?
    @LocalState private var saving = false

    var body: some View {
        let visible = page?.matching(search) ?? []
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Text("共享内容").font(.title2.bold())
                Spacer()
                Button("刷新", systemImage: "arrow.clockwise") { revision += 1 }
                    .buttonStyle(SoftPillStyle())
                Button("导出 Markdown…", systemImage: "square.and.arrow.up") {
                    if let page { Task { await export(page, visible) } }
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .disabled(visible.isEmpty)
                Button("完成") { dismiss() }.keyboardShortcut(.cancelAction)
                    .buttonStyle(SoftPillStyle())
            }
            HStack {
                TextField("搜索主题、正文、分类或项目别名", text: $search)
                    .textFieldStyle(.roundedBorder)
                Text("\(visible.count) / \(page?.items.count ?? 0) 条")
                    .font(.callout).monospacedDigit().foregroundStyle(Color.inkSecondary)
            }
            if page?.truncated == true {
                Label("本次仅加载 500 条，搜索和导出限于这些内容。", systemImage: "info.circle")
                    .foregroundStyle(Color.inkSecondary).font(.callout)
            }
            if let issue {
                Label(issue, systemImage: "exclamationmark.circle").foregroundStyle(Color.statusDanger)
            } else if let saved {
                Label("已导出 \(saved) 条", systemImage: "checkmark.circle").foregroundStyle(Color.inkSecondary)
            }
            if page == nil {
                if issue == nil { ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity) }
                else { Spacer() }
            } else if visible.isEmpty {
                ContentUnavailableView(page?.items.isEmpty == true ? "暂无共享内容" : "没有匹配的条目",
                                       systemImage: "doc.text.magnifyingglass")
            } else {
                ScrollView {
                    LazyVStack(spacing: 10) {
                        ForEach(visible.indices, id: \.self) { i in
                            row(visible[i])
                        }
                    }
                }
                .id(search)
            }
        }
        .disabled(saving)
        .padding(22)
        .frame(width: min(740, (NSScreen.main?.visibleFrame.width ?? 900) - 80),
               height: min(560, (NSScreen.main?.visibleFrame.height ?? 740) - 90))
        .background(Color.paper)
        .foregroundStyle(Color.ink)
        .task(id: revision) {
            page = nil
            saved = nil
            issue = nil
            do {
                let snapshot = try await api.sharedKnowledge()
                if !Task.isCancelled { page = snapshot }
            } catch {
                if !Task.isCancelled { issue = "无法读取共享内容，请刷新或检查设备配对状态。" }
            }
        }
    }

    private func row(_ item: SharedKnowledgePage.Item) -> some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    StatusPill(text: item.label, tint: item.record_type == .proposal ? .clay : .inkSecondary)
                    Text(verbatim: item.metadata).font(.caption).foregroundStyle(Color.inkSecondary)
                }
                Text(verbatim: item.topic).font(.headline)
                Text(verbatim: item.content).font(.callout).lineSpacing(3)
            }
            .textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func export(_ page: SharedKnowledgePage, _ items: [SharedKnowledgePage.Item]) async {
        guard !saving, !items.isEmpty else { return }
        saving = true
        saved = nil
        issue = nil
        defer { saving = false }
        let panel = NSSavePanel()
        panel.title = "导出 Markdown"
        panel.message = "将当前筛选的 \(items.count) 条以明文写入文件，可能包含私密经验。请保存到仅本人可访问的位置。"
        panel.nameFieldStringValue = "DogO 共享内容.md"
        panel.allowedContentTypes = [UTType(filenameExtension: "md") ?? .plainText]
        guard await panel.begin() == .OK, let url = panel.url else { return }
        do {
            try page.export(items, to: url)
            saved = items.count
        } catch {
            issue = "导出失败，请检查目标位置及写入权限。"
        }
    }
}

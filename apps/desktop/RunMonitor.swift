import SwiftUI

/// 只显示跨项目状态。所有会改变执行或交付结果的操作仍在原会话中完成。
struct RunMonitor: View {
    private struct Summary: Decodable {
        struct Meter: Decodable { let tokens: Int, calls: Int, estimated: Bool }
        let running: Int, queued: Int, attention: Int, failed: Int, schedules: Int, slots: Int
        let month: Meter, rows: [Entry], more: Bool
    }
    private struct Entry: Identifiable, Decodable {
        let id: Int, status: String, chat: Chat, project: String?, agent: String
        let workers: [String], pending: Bool, question: Bool
        let calls: Int, tokens: Int, estimated: Bool, created: Int?
        let due: Int?, interval: Int?, watch: Bool

        var label: String {
            if pending { return "待审批" }
            if question { return "待回复" }
            return runStatusLabel(status)
        }
        var tint: Color {
            if pending || question || status == "paused" { return .orange }
            switch status {
            case "failed", "interrupted", "error": return .red
            case "succeeded": return .green
            case "running": return .accentColor
            default: return .secondary
            }
        }
        var detail: String {
            guard let due else {
                let usage = "\(calls) 次调用 · \(estimated ? "约 " : "")\(tokens.formatted()) tokens"
                let started = created.map { Date(timeIntervalSince1970: Double($0)).formatted(date: .abbreviated, time: .shortened) }
                return [started, usage].compactMap { $0 }.joined(separator: "   ·   ")
            }
            let kind: String
            if watch { kind = "文件变动" }
            else if let interval, interval > 0 {
                kind = interval.isMultiple(of: 60) ? "每 \(interval / 60) 分钟" : "每 \(interval) 秒"
            } else { kind = "单次" }
            guard due > 0 else { return kind }
            let when = Date(timeIntervalSince1970: Double(due)).formatted(date: .abbreviated, time: .shortened)
            return "\(kind) · 下次\(watch ? "检查" : "触发") \(when)"
        }
    }
    private enum Section: String, CaseIterable {
        case active, attention, failed, recent, schedules
        func title(_ data: Summary?) -> String {
            switch self {
            case .active: return "进行中" + (data.map { "  \($0.running + $0.queued)" } ?? "")
            case .attention: return "待处理" + (data.map { "  \($0.attention)" } ?? "")
            case .failed: return "失败与中断" + (data.map { "  \($0.failed)" } ?? "")
            case .recent: return "最近运行"
            case .schedules: return "后台计划" + (data.map { "  \($0.schedules)" } ?? "")
            }
        }
        var empty: String {
            switch self {
            case .active: return "当前没有执行中或排队的任务"
            case .attention: return "没有待审批、待回复或已暂停的任务"
            case .failed: return "没有失败或中断的任务"
            case .recent: return "还没有运行记录"
            case .schedules: return "没有生效中的后台计划"
            }
        }
    }

    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var section: Section = .active
    @LocalState private var cursors = [Int]()
    @LocalState private var summary: Summary?
    @LocalState private var issue: String?
    @LocalState private var refreshID = 0
    @LocalState private var loadedPath: String?

    private var path: String {
        "monitor?section=\(section.rawValue)" + (cursors.last.map { "&before=\($0)" } ?? "")
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            HStack {
                Text("运行监视").font(.title2.bold())
                Text("所有项目与普通会话").foregroundStyle(.secondary)
                Spacer()
                Button("刷新", systemImage: "arrow.clockwise") { refreshID += 1 }
                Button("完成") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            if let data = summary {
                HStack(spacing: 24) {
                    metric("运行中 / 总槽位", "\(data.running) / \(data.slots)")
                    metric("排队", data.queued.formatted())
                    Divider()
                    metric("本月模型调用", data.month.calls.formatted())
                    metric("本月 tokens", (data.month.estimated ? "约 " : "") + data.month.tokens.formatted())
                }
                .frame(height: 44).padding(14)
                .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 12))
                .help("按 UTC 自然月统计已记录的模型用量，包含估算值时标注「约」。")
            }
            Picker("范围", selection: Binding(get: { section }, set: {
                section = $0
                cursors.removeAll()
            })) {
                ForEach(Section.allCases, id: \.self) { Text($0.title(summary)).tag($0) }
            }.pickerStyle(.segmented).labelsHidden()
            if let issue { Text(issue).foregroundStyle(.red).lineLimit(2).textSelection(.enabled) }
            if let summary, loadedPath == path {
                if summary.rows.isEmpty {
                    VStack(spacing: 12) {
                        Image(systemName: "tray").font(.largeTitle)
                        Text(cursors.isEmpty ? section.empty : "本页已无记录")
                    }.foregroundStyle(.secondary).frame(maxWidth: .infinity, maxHeight: .infinity)
                } else {
                    ScrollView {
                        LazyVStack(spacing: 0) {
                            ForEach(summary.rows) { item in
                                row(item)
                                Divider()
                            }
                        }
                    }.id(path)
                }
            } else if issue == nil {
                ProgressView().frame(maxWidth: .infinity, maxHeight: .infinity)
            } else { Spacer() }
            HStack {
                Text("每 5 秒刷新 · 请回到会话处理审批、回复和重试").foregroundStyle(.secondary).font(.caption)
                Spacer()
                if !cursors.isEmpty || (loadedPath == path && summary?.more == true) {
                    Button("上一页") { cursors.removeLast() }.disabled(cursors.isEmpty)
                    Button("下一页") { if let id = summary?.rows.last?.id { cursors.append(id) } }
                        .disabled(loadedPath != path || summary?.more != true)
                }
            }
        }
        .padding(24).frame(width: 780, height: 550)
        .task(id: path + "#\(refreshID)") {
            let requested = path
            issue = nil
            while !Task.isCancelled {
                do {
                    let next: Summary = try await store.api.read(requested)
                    guard !Task.isCancelled, requested == path else { return }
                    loadedPath = requested
                    summary = next
                    issue = nil
                } catch {
                    guard !Task.isCancelled, requested == path else { return }
                    issue = error.localizedDescription
                }
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    private func metric(_ name: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(name).font(.caption).foregroundStyle(.secondary)
            Text(value).font(.title3.weight(.semibold)).monospacedDigit().lineLimit(1)
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func row(_ item: Entry) -> some View {
        HStack(spacing: 14) {
            Text(item.label).font(.callout.weight(.medium)).foregroundStyle(item.tint)
                .padding(.horizontal, 9).padding(.vertical, 4)
                .background(item.tint.opacity(0.09), in: Capsule()).frame(width: 88)
            VStack(alignment: .leading, spacing: 5) {
                HStack {
                    Text(item.chat.title).font(.body.weight(.semibold))
                    Text("#\(item.id)").foregroundStyle(.secondary).monospacedDigit()
                }.lineLimit(1)
                Text(([item.project ?? "普通会话", item.agent] + item.workers).joined(separator: "  ·  "))
                    .lineLimit(2)
                Text(item.detail).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
            Spacer()
            Button("进入会话", systemImage: "arrow.up.right") {
                store.select(item.chat)
                dismiss()
            }.disabled(store.sending).help("进入 \(item.chat.title)")
        }.padding(.vertical, 12)
    }
}

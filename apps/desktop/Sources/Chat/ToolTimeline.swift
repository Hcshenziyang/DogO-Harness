import SwiftUI

/// 连续读取和搜索共用摘要。编辑、命令、委派独立展示，展开时保留每一步的执行者。
struct ToolTimeline: View {
    @EnvironmentObject private var store: Workspace
    let steps: [TimelineStep]
    let trace: () -> Void

    private struct Batch: Identifiable {
        let first: TimelineStep
        var items: [TimelineStep]
        var id: Int { first.id }
        var title: String {
            if items.count == 1 { return runStepTitle("tool", first.name) }
            let reads = items.filter { $0.name == "read_file" }.count
            return [reads > 0 ? "读取 \(reads) 次" : "", reads < items.count ? "搜索 \(items.count - reads) 次" : ""]
                .filter { !$0.isEmpty }.joined(separator: " · ")
        }
        var icon: String {
            switch first.name {
            case "read_file", "search_files": "doc.text.magnifyingglass"
            case "delegate_task": "person.2"
            case "run_command": "terminal"
            case "edit_file", "edit_range", "write_file": "pencil.line"
            default: "wrench.and.screwdriver"
            }
        }
    }

    private var batches: [Batch] {
        var values: [Batch] = []
        let reads = ["read_file", "search_files"]
        for step in steps {
            if let last = values.last, reads.contains(last.first.name), reads.contains(step.name),
               last.first.agent_id == step.agent_id {
                values[values.count - 1].items.append(step)
            } else {
                values.append(Batch(first: step, items: [step]))
            }
        }
        return values
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if steps.count == 100 {
                Button("仅展示最近 100 步 · 查看完整追踪", action: trace).buttonStyle(.plain)
            }
            ForEach(batches) { batch in
                if let result = batch.first.result {
                    CommandResultCard(command: batch.first.label ?? batch.title, result: result)
                } else {
                    DisclosureGroup {
                        VStack(alignment: .leading, spacing: 7) {
                            ForEach(batch.items) { item in
                                HStack(alignment: .top) {
                                    Text(store.agentName(item.agent_id) ?? "DogO")
                                    Text(item.label ?? runStepTitle("tool", item.name))
                                        .textSelection(.enabled).foregroundStyle(Color.ink)
                                    Spacer()
                                    Text(runStatusLabel(item.status))
                                }
                                if let error = item.error {
                                    Text(error).textSelection(.enabled).foregroundStyle(Color.statusDanger)
                                }
                            }
                            Button("查看执行追踪", action: trace).buttonStyle(.plain).foregroundStyle(Color.clay)
                        }.padding(.vertical, 6)
                    } label: {
                        HStack(spacing: 7) {
                            Label(batch.title, systemImage: batch.icon).fixedSize()
                            if let label = batch.items.last?.label {
                                Text(label).lineLimit(1).truncationMode(.middle)
                            }
                            Spacer(minLength: 4)
                            if batch.items.contains(where: { ["failed", "unknown", "not_executed"].contains($0.status) }) {
                                Image(systemName: "exclamationmark.circle").foregroundStyle(Color.statusWarning)
                            } else if let active = batch.items.first(where: { ["started", "awaiting_approval"].contains($0.status) }) {
                                Text(runStatusLabel(active.status)).foregroundStyle(Color.clay)
                            } else {
                                Text(runStatusLabel(batch.first.status))
                            }
                        }
                    }
                    .padding(.horizontal, 11).padding(.vertical, 8)
                    .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                    .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline))
                }
            }
        }
        .font(.callout).foregroundStyle(Color.inkSecondary)
    }
}

import SwiftUI

/// 连续读取和搜索共用摘要。编辑、命令、委派独立展示，展开时保留每一步的执行者。
struct ToolTimeline: View {
    @EnvironmentObject private var store: Workspace
    let steps: [TimelineStep]
    let trace: () -> Void
    var onOpenDelegates: () -> Void = {}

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
            let canMerge = (reads.contains(lastName(of: values)) && reads.contains(step.name))
                || (step.name == "delegate_task" && lastName(of: values) == "delegate_task")
            if let last = values.last, canMerge, last.first.agent_id == step.agent_id {
                values[values.count - 1].items.append(step)
            } else {
                values.append(Batch(first: step, items: [step]))
            }
        }
        return values
    }

    private func lastName(of values: [Batch]) -> String {
        values.last?.first.name ?? ""
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            if steps.count == 100 {
                Button("仅展示最近 100 步 · 查看完整追踪", action: trace).buttonStyle(.plain)
            }
            ForEach(batches) { batch in
                if batch.first.name == "delegate_task" {
                    DelegationSummaryRow(batch: batch, onOpen: onOpenDelegates)
                } else if let result = batch.first.result {
                    CommandResultCard(command: batch.first.label ?? batch.title, result: result)
                } else {
                    BatchRow(batch: batch, trace: trace)
                }
            }
        }
        .font(.callout).foregroundStyle(Color.inkSecondary)
        .motion(.state, value: steps.map(\.id))
    }

    private struct DelegationSummaryRow: View {
        let batch: Batch
        let onOpen: () -> Void
        @LocalState private var hover = false

        private var status: (text: String, color: Color) {
            let failed = batch.items.filter { ["failed", "unknown", "not_executed"].contains($0.status) }.count
            if failed > 0 {
                return failed == batch.items.count ? ("失败", .statusDanger) : ("\(failed) 个失败", .statusDanger)
            }
            if batch.items.contains(where: { ["started", "awaiting_approval", "queued"].contains($0.status) }) {
                return ("执行中", .clay)
            }
            let cancelled = batch.items.filter { $0.status == "cancelled" }.count
            if cancelled > 0 {
                return cancelled == batch.items.count ? ("已取消", .inkSecondary) : ("\(cancelled) 个已取消", .inkSecondary)
            }
            return ("已完成", .inkSecondary)
        }

        var body: some View {
            Button(action: onOpen) {
                HStack(spacing: 8) {
                    Image(systemName: "person.2")
                        .font(.system(size: 12))
                        .foregroundStyle(Color.inkSecondary)
                        .frame(width: 16)
                    Text(batch.items.count == 1 ? "子助手任务" : "子助手任务 · \(batch.items.count) 个")
                        .font(.callout.weight(.medium))
                        .foregroundStyle(Color.ink)
                    Spacer(minLength: 8)
                    Text(status.text)
                        .font(.caption)
                        .foregroundStyle(status.color)
                        .contentTransition(.opacity)
                        .motion(.state, value: status.text)
                    Image(systemName: "chevron.right")
                        .font(.system(size: 9, weight: .medium))
                        .foregroundStyle(Color.inkSecondary.opacity(0.8))
                }
                .padding(.horizontal, 11)
                .frame(height: 38)
                .background(
                    hover ? Color.ink.opacity(0.055) : Color.surfaceMuted,
                    in: RoundedRectangle(cornerRadius: 9, style: .continuous)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous).stroke(Color.hairline, lineWidth: 1)
                )
                .contentShape(RoundedRectangle(cornerRadius: 9, style: .continuous))
            }
            .buttonStyle(PressFeedback())
            .onHover { hover = $0 }
            .motion(.hover, value: hover)
            .help("在子助手面板中查看任务、状态和交接内容")
            .accessibilityLabel(batch.items.count == 1 ? "子助手任务" : "子助手任务 \(batch.items.count) 个")
            .accessibilityValue(status.text)
            .accessibilityHint("打开子助手面板")
        }
    }

    /// 每个批次自己记展开状态，整行（含左侧图标区）都能切换。
    private struct BatchRow: View {
        @EnvironmentObject private var store: Workspace
        let batch: Batch
        let trace: () -> Void
        @LocalState private var expanded = false

        var body: some View {
            RowDisclosure(expanded: $expanded) {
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
                .contentTransition(.opacity)
                .motion(.state, value: batch.items.map(\.status))
            } content: {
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
                }.padding(.vertical, 4)
            }
            .padding(.horizontal, 11).padding(.vertical, 8)
            .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline))
        }
    }
}

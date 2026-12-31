import SwiftUI

/// 一轮的“执行过程”：把思考记录与工具/指令步骤收进同一个折叠块，避免两块内容分开看。
struct ExecutionProcessView: View {
    @EnvironmentObject private var store: Workspace
    let review: TurnReview?
    let steps: [TimelineStep]?
    let failed: Bool
    let canRetry: Bool
    let run: Int
    var task: TaskSnapshot? = nil
    let trace: () -> Void

    @LocalState private var expanded = false
    @LocalState private var resuming = false

    private var past: [TurnReview.Attempt] {
        guard let review else { return [] }
        return Array(review.failures.dropLast(failed ? 1 : 0))
    }

    private var stepCount: Int { steps?.count ?? 0 }
    private var hasReview: Bool {
        guard let review else { return false }
        return review.count > 0 || !past.isEmpty
    }
    private var hasContent: Bool { hasReview || stepCount > 0 }

    private var summary: String {
        var parts = [String]()
        if let review, review.count > 0 {
            parts.append("前台模型请求 \(review.count) 次")
        }
        let toolSteps = steps?.count ?? 0
        if toolSteps > 0 {
            parts.append("工具与指令 \(toolSteps) 步")
        }
        if let review, review.count > 0 || !review.failures.isEmpty {
            parts.append(String(format: "%.1f 秒", Double(review.ms) / 1000))
        }
        return parts.joined(separator: " · ")
    }

    private var hasFailure: Bool {
        failed || !(review?.failures.isEmpty ?? true)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if hasContent {
                RowDisclosure(expanded: $expanded) {
                    HStack(spacing: 8) {
                        Image(systemName: "list.bullet.indent")
                            .font(.system(size: 12, weight: .medium))
                        Text("执行过程")
                            .font(.system(size: 13.5, weight: .medium))
                            .foregroundStyle(Color.ink)
                        if !summary.isEmpty {
                            Text(summary)
                                .font(.system(size: 12.5))
                                .foregroundStyle(Color.inkSecondary)
                                .lineLimit(1)
                        }
                        if hasFailure {
                            Image(systemName: "exclamationmark.circle")
                                .foregroundStyle(Color.statusWarning)
                        }
                    }
                } content: {
                    VStack(alignment: .leading, spacing: 12) {
                        if hasReview, let review {
                            if let tokens = review.tokens, tokens > 0 {
                                Text("累计 \(tokens) tokens").font(.caption.monospacedDigit())
                            }
                            thinking(review)
                        }
                        if let steps, !steps.isEmpty {
                            ToolTimeline(steps: steps, trace: trace)
                        }
                        if stepCount == 0 {
                            Button("查看执行追踪", action: trace)
                                .buttonStyle(.plain)
                                .foregroundStyle(Color.clay)
                        }
                    }
                    .padding(.top, 8)
                    .padding(.leading, 4)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }

            if failed, let last = review?.failures.last {
                VStack(alignment: .leading, spacing: 8) {
                    StatusPill(text: "任务失败", tint: .statusDanger)
                    if let task { TaskPhaseStatuses(task: task) }
                    attempt(last)
                    HStack {
                        Button("执行追踪", action: trace).buttonStyle(.plain)
                        Spacer()
                        if canRetry {
                            Button(task?.deliveryRecoveryAction ?? "从断点重试") {
                                resuming = true
                                Task {
                                    await store.control(run, action: "resume")
                                    resuming = false
                                }
                            }
                            .buttonStyle(SoftPillStyle(tint: .clay))
                            .disabled(resuming || store.sending)
                        }
                    }
                }
                .padding(12)
                .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 12))
            }
        }
        .font(.callout)
        .foregroundStyle(Color.inkSecondary)
    }

    private func thinking(_ review: TurnReview) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if !review.notes.isEmpty {
                Text("思考")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(Color.inkSecondary)
                ForEach(review.notes.indices, id: \.self) { i in
                    Text(review.notes[i])
                        .font(.system(size: 14.5))
                        .lineSpacing(3.5)
                        .foregroundStyle(Color.ink.opacity(0.85))
                        .textSelection(.enabled)
                }
            }
            ForEach(past.indices, id: \.self) { i in
                attempt(past[i])
            }
        }
    }

    @ViewBuilder private func attempt(_ item: TurnReview.Attempt) -> some View {
        if !item.partial.isEmpty {
            Text(item.partial)
                .font(.system(size: 14.5))
                .foregroundStyle(Color.ink)
                .textSelection(.enabled)
        }
        Label(item.error, systemImage: "exclamationmark.circle")
            .foregroundStyle(Color.statusDanger)
            .textSelection(.enabled)
    }
}

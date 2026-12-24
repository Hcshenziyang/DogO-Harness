import SwiftUI

/// 检查器里的“子助手”面板：集中展示本会话分配出去的子 agent 任务与交接内容。
struct DelegationsView: View {
    @EnvironmentObject private var store: Workspace
    let chat: Chat
    let children: [Chat]

    private struct Delegation: Identifiable {
        let id: String
        let agentName: String
        let task: String
        let status: String?
        let error: String?
        let child: Chat?
    }

    private var delegateSteps: [TimelineStep] {
        var steps = [TimelineStep]()
        if let history = store.history {
            for message in history.messages { steps += message.timeline ?? [] }
            for turn in history.progress.turns { steps += turn.timeline ?? [] }
        }
        return steps.filter { $0.name == "delegate_task" }
    }

    private var delegations: [Delegation] {
        let steps = delegateSteps
        var list = [Delegation]()
        var claimed = Set<Int>()

        for (index, child) in children.enumerated() {
            var step: TimelineStep?
            if index < steps.count, !claimed.contains(index), steps[index].label == child.title {
                step = steps[index]
                claimed.insert(index)
            } else if let match = steps.enumerated().first(where: { !claimed.contains($0.offset) && $0.element.label == child.title }) {
                step = match.element
                claimed.insert(match.offset)
            } else if index < steps.count, !claimed.contains(index) {
                step = steps[index]
                claimed.insert(index)
            }
            list.append(Delegation(
                id: child.parent_call_id ?? "chat-\(child.id)",
                agentName: store.agentName(child.default_agent_id) ?? "子助手",
                task: step?.label ?? child.title,
                status: step?.status,
                error: step?.error,
                child: child
            ))
        }
        if list.isEmpty {
            for (index, step) in steps.enumerated() where !claimed.contains(index) {
                list.append(Delegation(
                    id: "step-\(step.id)",
                    agentName: store.agentName(step.agent_id) ?? "子助手",
                    task: step.label ?? "只读咨询",
                    status: step.status,
                    error: step.error,
                    child: nil
                ))
            }
        }
        return list.reversed()
    }

    var body: some View {
        let list = delegations
        VStack(alignment: .leading, spacing: 12) {
            if list.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("本会话还没有分配子助手。")
                        .font(.callout)
                        .foregroundStyle(Color.inkSecondary)
                    Text("主助手调用 delegate_task 做只读咨询或拆分任务时，子 agent 会出现在这里。")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                }
                .padding(12)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 10) {
                        ForEach(list) { item in card(item) }
                    }
                }
            }
            Spacer(minLength: 0)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
    }

    private func card(_ item: Delegation) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(alignment: .top, spacing: 9) {
                ZStack {
                    Circle().fill(Color.claySoft)
                    Circle().stroke(Color.clayBorder, lineWidth: 1)
                    Image(systemName: "person.fill")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(Color.clay)
                }
                .frame(width: 24, height: 24)

                VStack(alignment: .leading, spacing: 2) {
                    Text(item.agentName)
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(Color.ink)
                        .lineLimit(1)
                    Text(item.task)
                        .font(.callout)
                        .foregroundStyle(Color.inkSecondary)
                        .lineLimit(3)
                        .textSelection(.enabled)
                }
                Spacer(minLength: 6)
                if let status = item.status {
                    StatusPill(text: runStatusLabel(status), tint: tint(status))
                } else {
                    StatusPill(text: "已分配", tint: .inkSecondary)
                }
            }

            if let error = item.error, !error.isEmpty {
                Text(error)
                    .font(.caption)
                    .foregroundStyle(Color.statusDanger)
                    .textSelection(.enabled)
                    .padding(.leading, 33)
            }

            if let child = item.child {
                ChildResult(api: store.api, id: child.id)
                    .padding(.leading, 33)
            }
        }
        .padding(11)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 11))
        .overlay(RoundedRectangle(cornerRadius: 11).stroke(Color.hairline, lineWidth: 1))
    }

    private func tint(_ status: String) -> Color {
        if ["succeeded", "completed"].contains(status) { return .statusSuccess }
        if ["failed", "unknown", "interrupted"].contains(status) { return .statusDanger }
        if ["started", "running", "awaiting_approval"].contains(status) { return .clay }
        return .inkSecondary
    }
}

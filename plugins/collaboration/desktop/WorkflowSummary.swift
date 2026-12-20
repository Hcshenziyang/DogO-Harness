import SwiftUI

struct WorkflowSummary: View {
    @EnvironmentObject private var store: Workspace
    let profile: Agent
    var body: some View {
        HStack(spacing: 6) {
            Image(systemName: "arrow.triangle.branch").font(.caption2)
            Text(flowLabel(profile)).lineLimit(2)
        }
        .font(.caption)
        .foregroundStyle(Color.clay)
        .padding(.horizontal, 10)
        .padding(.vertical, 5)
        .background(Color.claySoft.opacity(0.6), in: RoundedRectangle(cornerRadius: 8))
    }

    private func flowLabel(_ profile: Agent) -> String {
        if profile.preferences?.auto_split == true { return "自动拆分 → 独立执行与合并 → " + profile.name + " 复核" }
        var groups: [String] = []
        for stage in profile.preferences?.workflow ?? [] {
            let name = (stage.temporary?.role ?? store.agents.first { $0.id == stage.agent_id }?.name ?? "未知助手") + (stage.read_only ? "（只读）" : "")
            if stage.parallel == true && !groups.isEmpty { groups[groups.count - 1] += " + " + name }
            else { groups.append(name) }
        }
        return (groups + [profile.name]).joined(separator: "  →  ")
    }
}

import SwiftUI

/// Keep the normal transcript inexpensive. Only an open disclosure fetches attempts.
struct CollaborationCard: View {
    let chat: Int
    let summary: Collaboration
    @LocalState private var expanded = false

    private var statusColor: Color {
        if summary.unknown == true || summary.question == true || summary.status == "paused" { return .statusWarning }
        switch summary.status {
        case "succeeded": return .statusSuccess
        case "failed", "interrupted": return .statusDanger
        case "running": return .clay
        default: return .inkSecondary
        }
    }

    @Environment(\.accessibilityReduceMotion) private var reduced
    var body: some View {
        SurfaceCard(padding: 14, radius: 14, background: .surface, border: summary.live ? Color.clayBorder : Color.hairline) {
            VStack(alignment: .leading, spacing: 11) {
                HStack(spacing: 10) {
                    Button {
                        withAnimation(Motion.disclosure.animation(reduced: reduced)) { expanded.toggle() }
                    } label: {
                        HStack(spacing: 9) {
                            ZStack {
                                RoundedRectangle(cornerRadius: 7).fill(statusColor.opacity(0.12))
                                Image(systemName: "person.2")
                                    .font(.caption.weight(.semibold))
                                    .foregroundStyle(statusColor)
                            }
                            .frame(width: 26, height: 26)

                            Text(summary.title)
                                .font(.callout.weight(.semibold))
                                .foregroundStyle(Color.ink)

                            GeometryReader { proxy in
                                let ratio = summary.total > 0 ? min(1, max(0, CGFloat(summary.done) / CGFloat(summary.total))) : 0
                                ZStack(alignment: .leading) {
                                    Capsule().fill(Color.mist)
                                    Capsule().fill(statusColor).frame(width: proxy.size.width * ratio)
                                        .motion(.state, value: ratio)
                                }
                            }
                            .frame(width: 78, height: 5)
                            .accessibilityHidden(true)

                            Text("\(summary.done)/\(summary.total)")
                                .font(.caption.monospacedDigit())
                                .foregroundStyle(Color.inkSecondary)

                            Image(systemName: "chevron.right")
                                .font(.caption2.bold())
                                .foregroundStyle(Color.inkSecondary)
                                .rotationEffect(.degrees(expanded ? 90 : 0))

                            // 空白也属于按钮：整行都能展开/收起协作卡。
                            Spacer(minLength: 0)
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("\(summary.title)，\(summary.done)/\(summary.total)")
                    .accessibilityHint(expanded ? "收起协作详情" : "展开协作详情")
                }

                if summary.unknown == true {
                    Text("有操作结果未知，请先核对会话执行记录。")
                        .font(.callout)
                        .foregroundStyle(Color.clay)
                } else if let error = summary.error, summary.status != "paused" {
                    Text(verbatim: error)
                        .font(.callout)
                        .lineLimit(expanded ? nil : 2)
                        .textSelection(.enabled)
                        .foregroundStyle(Color.clay)
                }

                if expanded {
                    Divider().overlay(Color.hairline)
                    Text("协作未构建，保留历史记录。").font(.caption)
                }
            }
        }
        .font(.callout)
        .controlSize(.small)
        .shadow(color: .black.opacity(0.03), radius: 8, y: 2)
        .onChange(of: summary.question, initial: true) { _, asking in
            if asking == true && summary.live { expanded = true }
        }
    }
}

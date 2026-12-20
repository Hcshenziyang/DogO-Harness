import SwiftUI

/// Keep the normal transcript inexpensive. Only an open disclosure fetches attempts.
struct CollaborationCard: View {
    let chat: Int
    let summary: Collaboration
    @EnvironmentObject private var store: Workspace
    @LocalState private var expanded = false
    @LocalState private var savingWorkflow = false
    private var readOnly: Bool { !ClientFeatures.isVisible(.collaboration) }

    private var statusColor: Color {
        if summary.unknown == true || summary.question == true || summary.status == "paused" { return .statusWarning }
        switch summary.status {
        case "succeeded": return .statusSuccess
        case "failed", "interrupted": return .statusDanger
        case "running": return .clay
        default: return .inkSecondary
        }
    }

    var body: some View {
        SurfaceCard(padding: 14, radius: 14, background: .surface, border: summary.live ? Color.clayBorder : Color.hairline) {
            VStack(alignment: .leading, spacing: 11) {
                HStack(spacing: 10) {
                    Button {
                        withAnimation(.easeInOut(duration: 0.16)) { expanded.toggle() }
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
                        }
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityLabel("\(summary.title)，\(summary.done)/\(summary.total)")
                    .accessibilityHint(expanded ? "收起协作详情" : "展开协作详情")

                    Spacer()

                    if !readOnly {
                        if summary.live {
                            Button("暂停") { Task { await store.control(summary.id, action: "pause") } }
                                .buttonStyle(SoftPillStyle(tint: .inkSecondary))
                                .disabled(summary.pausing == true)
                                .help("在下一步暂停")
                            if let turn = store.history?.progress.turns.first(where: { $0.id == summary.id }) {
                                Button("停止", role: .destructive) { Task { await store.stop(turn) } }
                                    .buttonStyle(SoftPillStyle(tint: .statusDanger))
                            }
                        } else if summary.unknown != true {
                            RunRecoveryActions(status: summary.status) {
                                Task { await store.control(summary.id, action: "resume") }
                            }
                        }
                    }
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
                    #if DOGO_PLUGIN_COLLABORATION
                    if ClientFeatures.isVisible(.collaboration) {
                        TaskGraphView(api: store.api, chat: chat, run: summary.id, live: summary.live, inline: true,
                                      canRework: !readOnly && summary.canRework, readOnly: readOnly)
                    } else {
                        Text("协作已关闭，保留历史记录。").font(.caption)
                    }
                    #else
                    Text("协作未构建，保留历史记录。").font(.caption)
                    #endif
                    #if DOGO_PLUGIN_EXPERIENCE
                    if !readOnly, ClientFeatures.isVisible(.experience),
                       summary.status == "succeeded" && store.selectedSpace != nil {
                        Button {
                            savingWorkflow = true
                        } label: {
                            Label("保存为流程技能", systemImage: "book.closed")
                        }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .help("先检查分工、依赖和验收条件，确认后才会安装")
                    }
                    #endif
                    #if DOGO_PLUGIN_CHANGE_REVIEW
                    if ClientFeatures.isVisible(.changeReview), summary.changes == true {
                        ChangeSelection(api: store.api, path: "conversations/\(chat)/runs/\(summary.id)/changes")
                    }
                    #endif
                }
            }
        }
        .font(.callout)
        .controlSize(.small)
        .shadow(color: .black.opacity(0.03), radius: 8, y: 2)
        #if DOGO_PLUGIN_EXPERIENCE
        .sheet(isPresented: $savingWorkflow) {
            SkillManager(source: "conversations/\(chat)/runs/\(summary.id)/skill?format=workflow")
                .frame(width: 680, height: 520)
                .padding(24)
                .background(Color.paper)
        }
        #endif
        .onChange(of: summary.question, initial: true) { _, asking in
            if asking == true && summary.live { expanded = true }
        }
    }
}

import SwiftUI

struct LiveProgressView: View {
    @EnvironmentObject var store: Workspace
    let turn: Turn
    let onOpenTrace: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let note = turn.command == nil ? turn.commentary : turn.partial ?? turn.commentary {
                Text(verbatim: note)
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)
                    .textSelection(.enabled)
                    .lineLimit(5)
                    .help(note)
                    .padding(.vertical, 8)
                    .padding(.horizontal, 12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color.claySoft.opacity(0.45), in: RoundedRectangle(cornerRadius: 10))
                    .overlay(alignment: .leading) {
                        RoundedRectangle(cornerRadius: 2)
                            .fill(Color.clay.opacity(0.6))
                            .frame(width: 3)
                            .padding(.vertical, 5)
                    }
            }

            HStack(spacing: 10) {
                if turn.collaboration == nil {
                    ProgressView().controlSize(.small)
                    Text(progressTitle(turn))
                        .font(.callout.weight(.medium))
                        .foregroundStyle(Color.inkSecondary)
                        .lineLimit(1)
                }
                Button {
                    onOpenTrace()
                } label: {
                    Label("执行追踪", systemImage: "chart.bar.xaxis")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))

                if turn.collaboration == nil && turn.command == nil && turn.pausing != true {
                    Button {
                        Task { await store.control(turn.id, action: "pause") }
                    } label: {
                        Label("暂停", systemImage: "pause.circle")
                    }
                    .buttonStyle(SoftPillStyle(tint: .inkSecondary))
                    .help("当前步骤结束后暂停")
                }
            }
            .font(.caption)
        }
        .padding(.leading, 32)
    }

    private func progressTitle(_ turn: Turn) -> String {
        if turn.pausing == true { return "当前步骤结束后暂停" }
        if turn.command?.pending == true { return "等待审批" }
        if let action = turn.activity {
            if action.kind == "model" { return turn.partial == nil ? "正在思考" : "正在回复" }
            return runStepTitle(action.kind, action.name)
        }
        return "正在处理"
    }
}

struct CommandResultCard: View {
    let command: String
    let result: CommandResult
    @LocalState private var expanded = false

    private var statusText: String {
        result.exit_code.map { "退出码 \($0)" } ?? (result.error == nil ? "已终止" : "命令未完成")
    }
    private var statusColor: Color {
        if let code = result.exit_code { return code == 0 ? .statusSuccess : .statusDanger }
        return result.error == nil ? .inkSecondary : .statusWarning
    }

    var body: some View {
        SurfaceCard(padding: 12, radius: 12, background: Color.surfaceMuted) {
            DisclosureGroup(isExpanded: $expanded) {
                VStack(alignment: .leading, spacing: 8) {
                    Divider().overlay(Color.hairline)
                    if let error = result.error {
                        Text(verbatim: error).foregroundStyle(Color.statusDanger)
                    }
                    if let out = result.stdout, !out.isEmpty {
                        Text(verbatim: out)
                    }
                    if let err = result.stderr, !err.isEmpty {
                        Text(verbatim: err).foregroundStyle(Color.clay)
                    }
                    if result.truncated == true {
                        Text("输出已截断").foregroundStyle(Color.inkSecondary)
                    }
                }
                .font(.system(size: 12.5, design: .monospaced))
                .textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.top, 6)
            } label: {
                HStack(spacing: 8) {
                    Image(systemName: "terminal")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                    Text(verbatim: command)
                        .lineLimit(1)
                        .font(.system(size: 13, weight: .medium, design: .monospaced))
                    Spacer()
                    StatusPill(text: statusText, tint: statusColor)
                }
            }
        }
    }
}

struct ApprovalCard: View {
    @EnvironmentObject var store: Workspace
    let command: ApprovalRequest
    let turn: Turn

    var body: some View {
        let agent = store.agents.first { $0.id == (command.agent_id ?? turn.agent_id) }
        let actor = command.temporary_role.map { "临时助手「\($0)」" } ?? agent?.name ?? "当前助手"
        let recipient = actor + " · " + (command.model ?? turn.inference?.model ?? agent?.model ?? "")
        let payloadText = command.arguments ?? command.command ?? ""

        SurfaceCard(padding: 16, radius: 14, background: .surface, border: Color.clayBorder) {
            VStack(alignment: .leading, spacing: 11) {
                HStack(spacing: 8) {
                    ZStack {
                        RoundedRectangle(cornerRadius: 7).fill(Color.claySoft)
                        Image(systemName: command.kind == .tool ? "wrench.and.screwdriver" : "terminal")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(Color.clay)
                    }
                    .frame(width: 26, height: 26)
                    Text(command.title).font(.headline)
                    if !command.pending { ProgressView().controlSize(.small) }
                    Spacer()
                    if let rule = command.rule {
                        Text("策略 · \(rule)").font(.caption).foregroundStyle(Color.clay).textSelection(.enabled)
                    }
                }

                if let target = command.target {
                    Text(verbatim: target)
                        .font(.callout.weight(.medium))
                        .foregroundStyle(Color.clay)
                        .textSelection(.enabled)
                }

                if let directory = command.directory {
                    Label("工作目录  " + directory, systemImage: "folder")
                        .font(.caption)
                        .foregroundStyle(Color.inkSecondary)
                        .textSelection(.enabled)
                }

                ZStack(alignment: .topTrailing) {
                    let payload = Text(verbatim: payloadText)
                        .font(.system(size: 13.5, design: .monospaced))
                        .textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .padding(12)
                        .padding(.trailing, 24)
                    ViewThatFits(in: .vertical) {
                        payload
                        ScrollView { payload }.frame(height: 210)
                    }
                    .frame(maxHeight: 210)
                    .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 9))
                    .overlay(RoundedRectangle(cornerRadius: 9).stroke(Color.hairline, lineWidth: 1))

                    CopyButton(text: payloadText).padding(6)
                }

                if command.pending {
                    if command.temporary_role != nil && !command.once {
                        Text("共用核心助手「\(agent?.name ?? "当前助手")」的授权，重复放行也适用于该助手。")
                            .font(.caption)
                            .foregroundStyle(Color.clay)
                    }
                    Text(verbatim: command.notice + "输出返回给 " + recipient + "。")
                        .font(.callout)
                        .foregroundStyle(Color.inkSecondary)
                    HStack(spacing: 8) {
                        Spacer()
                        Button("拒绝") { Task { await store.decide(turn, allow: false) } }
                        if !command.once {
                            Menu("临时允许相同命令") {
                                Button("本次任务 · 最长 30 分钟") { Task { await store.decide(turn, allow: true, scope: "task") } }
                                Button("此会话 · 1 小时") { Task { await store.decide(turn, allow: true, scope: "session") } }
                                Button("当前目录 · 24 小时") { Task { await store.decide(turn, allow: true, scope: "workspace") } }
                            }.fixedSize()
                        }
                        Button("允许这一次") { Task { await store.decide(turn, allow: true) } }
                            .buttonStyle(.borderedProminent)
                    }
                    .disabled(store.deciding != nil)
                }
            }
        }
        .shadow(color: .black.opacity(0.04), radius: 10, y: 3)
    }
}

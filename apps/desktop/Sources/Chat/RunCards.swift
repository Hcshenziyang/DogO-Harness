import SwiftUI

struct LiveProgressView: View {
    @EnvironmentObject var store: Workspace
    let turn: Turn
    let onOpenTrace: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let note = turn.command == nil ? turn.commentary : turn.partial ?? turn.commentary {
                // 进度陈述按正文样式显示，不再塞进小字号色块里。
                Text(verbatim: note)
                    .font(.system(size: 15))
                    .lineSpacing(4.5)
                    .foregroundStyle(Color.ink.opacity(0.75))
                    .textSelection(.enabled)
                    .lineLimit(6)
                    .help(note)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }

            if let task = turn.task {
                if let label = task.permissionLabel, task.limit != nil {
                    Text(label).font(.caption).foregroundStyle(Color.statusWarning)
                    if let reason = task.limitReason {
                        Text(verbatim: reason).font(.caption).foregroundStyle(Color.inkSecondary)
                            .lineLimit(2).help(reason)
                    }
                }
                if let policy = task.policyLabel, task.supervisor_enabled == false || task.round > 1 {
                    Text(verbatim: task.title + " · " + policy).font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }
            HStack(spacing: 10) {
                ProgressView().controlSize(.small)
                let title = progressTitle(turn)
                Text(title)
                    .contentTransition(.opacity)
                    .motion(.state, value: title)
                    .font(.callout.weight(.medium))
                    .foregroundStyle(Color.inkSecondary)
                    .lineLimit(1)
                Button {
                    onOpenTrace()
                } label: {
                    Label("执行追踪", systemImage: "chart.bar.xaxis")
                }
                .buttonStyle(SoftPillStyle(tint: .clay))
                .help(turn.task?.resources?.summary ?? "查看当前任务的调度与执行记录")
                if turn.pausing != true {
                    Button("暂停") { Task { await store.control(turn.id, action: "pause") } }
                        .buttonStyle(SoftPillStyle())
                }
            }
            .font(.caption)
        }
        .padding(.leading, 28)
    }

    private func progressTitle(_ turn: Turn) -> String {
        if turn.pausing == true { return "当前步骤结束后暂停" }
        if turn.command?.pending == true { return "等待审批" }
        if let action = turn.activity {
            if action.kind == "model" {
                return turn.partial == nil ? "正在思考" : "正在回复"
            }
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
            RowDisclosure(expanded: $expanded) {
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
            } content: {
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
            }
        }
    }
}

struct ApprovalCard: View {
    @EnvironmentObject var store: Workspace
    let command: ApprovalRequest
    let turn: Turn

    var body: some View {
        let actor = command.actor
        let model = command.model ?? turn.executionModel ?? turn.inference?.model ?? store.receiver?.model ?? ""
        let modelName = store.models.first { $0.id == model }?.sourcedName ?? model
        let recipient = modelName.isEmpty ? actor : actor + " · " + modelName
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

                VStack(alignment: .leading, spacing: 4) {
                    let worker = command.worker_step.map { " · 步骤 #\($0)" } ?? ""
                    let task = turn.task.map { " · " + $0.title } ?? ""
                    Text(actor + worker + task).font(.callout.weight(.medium))
                    if let mode = command.effective_mode {
                        let ceiling = turn.permission_mode.map { " · 主任务上限 " + $0.title } ?? ""
                        Text("申请时权限 " + mode.title + ceiling)
                    }
                    if let goal = turn.task?.goal {
                        Text(verbatim: goal).lineLimit(2).help(goal)
                    }
                }
                .font(.caption).foregroundStyle(Color.inkSecondary)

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
                    Text(verbatim: command.notice + "输出返回给 " + recipient + "。")
                        .font(.callout)
                        .foregroundStyle(Color.inkSecondary)
                    HStack(spacing: 8) {
                        Spacer()
                        Button("拒绝") { Task { await store.decide(turn, allow: false) } }
                            .buttonStyle(SoftPillStyle())
                        if !command.once {
                            Menu("临时允许相同命令") {
                                Button("本轮运行 · 最长 30 分钟") { Task { await store.decide(turn, allow: true, scope: "task") } }
                                Button("此会话 · 1 小时") { Task { await store.decide(turn, allow: true, scope: "session") } }
                                Button("当前目录 · 24 小时") { Task { await store.decide(turn, allow: true, scope: "workspace") } }
                            }
                            .buttonStyle(SoftPillStyle())
                            .fixedSize()
                        }
                        Button("允许这一次") { Task { await store.decide(turn, allow: true) } }
                            .buttonStyle(PrimaryPillStyle())
                    }
                    .disabled(store.deciding != nil)
                }
            }
        }
        .shadow(color: .black.opacity(0.04), radius: 10, y: 3)
    }
}

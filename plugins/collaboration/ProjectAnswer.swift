import SwiftUI
import AppKit

struct ProjectAnswer: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var desk: RoomController
    let plan: ProjectPlan
    let index: Int
    let close: () -> Void
    @LocalState private var retry = false
    private var node: ProjectNode { plan.nodes[index] }
    private var member: ProjectMember { plan.members[node.seat] }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 11) {
                RoomSeal(index: node.seat, size: 31, mask: plan.anonymous ? "?" : nil)
                VStack(alignment: .leading, spacing: 3) {
                    Text(plan.name(index) + " · " + node.step.title).font(.headline)
                    if !plan.anonymous {
                        Text(desk.label(for: member.model)).font(.caption).foregroundStyle(Color.inkSecondary)
                    }
                }
                Spacer()
                Text(node.stateLabel).foregroundStyle(node.status.tint)
            }
            if !plan.anonymous {
                if !node.question.isEmpty { Text(node.question).textSelection(.enabled) }
                if node.step == .develop {
                    Label(member.paths.joined(separator: "、"), systemImage: "folder")
                        .textSelection(.enabled).foregroundStyle(Color.statusInfo).font(.callout)
                }
                if !node.deps.isEmpty {
                    Text("前置  " + node.deps.map { plan.name($0) + " · " + plan.nodes[$0].step.title }.joined(separator: "，"))
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                }
                if let n = node.run {
                    Text("运行 #\(n)   ·   尝试 \(node.attempt)").font(.caption.monospacedDigit()).foregroundStyle(Color.inkSecondary)
                }
            }
            if let trace = node.result?.steps, !trace.isEmpty {
                DisclosureGroup("工具记录 · 最近 \(trace.count) 步") {
                    ForEach(trace.indices, id: \.self) { i in
                        HStack {
                            let step = trace[i]
                            Text(step.name).monospaced()
                            Text(step.path ?? "").lineLimit(2).truncationMode(.middle).textSelection(.enabled)
                            Spacer()
                            Image(systemName: step.state == "completed" ? "checkmark" : "circle.dotted").help(step.state)
                        }.font(.caption).padding(.top, 3)
                    }
                }.foregroundStyle(Color.inkSecondary)
            }
            if let approval = node.approval {
                VStack(alignment: .leading, spacing: 10) {
                    Label(approval.title, systemImage: "lock").font(.headline)
                    Text(approval.notice).font(.callout)
                    Text(verbatim: approval.arguments ?? approval.command ?? "")
                        .font(.system(.callout,design: .monospaced)).textSelection(.enabled)
                    HStack {
                        Button("拒绝") { decide(approval, allow: false) }
                        Button("仅允许本次") { decide(approval, allow: true) }
                    }.disabled(work.busy)
                }.padding(12).frame(maxWidth: .infinity,alignment: .leading)
                    .background(Color.claySoft, in: RoundedRectangle(cornerRadius: 10))
            }
            if let error = node.error {
                Text(error).foregroundStyle(Color.statusDanger).textSelection(.enabled)
            } else if node.state == "blocked" {
                Text("等待上游任务完成。请先处理失败的任务。").foregroundStyle(Color.inkSecondary)
            } else if node.result?.progress?.waiting == true {
                Label("等待其他任务或用户交还桌面", systemImage: "hourglass")
            } else if let note = node.result?.progress?.note {
                Text(note).foregroundStyle(Color.inkSecondary)
            }
            if !node.answer.isEmpty {
                Divider()
                if node.step == .verify {
                    commandOutput
                } else if node.step == .plan, let suggestion = SuggestedPlan.parse(node.answer) {
                    ForEach(suggestion.tasks.indices, id: \.self) { i in
                        Text("第 \(i + 1) 席").font(.headline)
                        Text(suggestion.tasks[i].task).textSelection(.enabled)
                        Text(suggestion.tasks[i].paths.joined(separator: "、")).font(.callout.monospaced()).textSelection(.enabled)
                    }
                    Text(suggestion.acceptance ?? "").textSelection(.enabled)
                    Text(suggestion.command ?? "").font(.callout.monospaced()).textSelection(.enabled)
                } else {
                    MarkdownText(source: node.answer)
                }
                HStack {
                    CopyButton(text: node.answer)
                    if plan.owner == desk.chat?.id && node.state == "done" && !plan.anonymous {
                        Button("带回会话") {
                            Task { if await desk.persist(), work.bringBack(node.answer) { close() } }
                        }.buttonStyle(.plain).foregroundStyle(Color.clay)
                    }
                }
            }
            if ![.running,.paused,.cancelled,.applied].contains(plan.phase) &&
                (node.state == "failed" || node.step == .develop && node.state == "done") {
                Button(node.step == .develop ? "返工此任务" : "单独重试") { retry = true }.disabled(work.busy)
                    .sheet(isPresented: $retry) { RetryTask(plan: plan, index: index) }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    @ViewBuilder private var commandOutput: some View {
        if let result = try? JSONDecoder().decode(CommandResult.self, from: Data(node.answer.utf8)) {
            Label("退出码 \(result.exit_code ?? 0)", systemImage: "checkmark.circle").foregroundStyle(Color.statusSuccess)
            Text(verbatim: [result.stdout,result.stderr].compactMap { $0 }.joined(separator: "\n"))
                .font(.callout.monospaced()).textSelection(.enabled)
            if result.truncated == true { Text("输出已节选").foregroundStyle(Color.inkSecondary) }
        } else {
            Text(verbatim: node.answer).textSelection(.enabled)
        }
    }

    private func decide(_ card: ApprovalRequest, allow: Bool) {
        Task { await work.action("decide",["index":index,"id":card.id,"allow":allow]) }
    }
}

private struct RetryTask: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var desk: RoomController
    @Environment(\.dismiss) private var dismiss
    let plan: ProjectPlan
    let index: Int
    @LocalState private var note = ""
    @LocalState private var replacement: Int?
    private var node: ProjectNode { plan.nodes[index] }

    var body: some View {
        VStack(alignment: .leading, spacing: 15) {
            Text(plan.name(index) + " · " + node.step.title).font(.headline)
            if node.step == .develop || node.step == .research {
                TextField("补充说明", text: $note, axis: .vertical).lineLimit(3...6).textFieldStyle(.roundedBorder)
                if node.seat != 0 && !plan.anonymous {
                    Picker("执行助手", selection: $replacement) {
                        Text("保留原成员").tag(Int?.none)
                        ForEach(desk.people.filter { !$0.model.hasPrefix("cli/") }) { a in
                            Text(a.name + " · " + a.model).tag(Optional(a.id))
                        }
                    }
                }
            }
            Text(node.step == .develop ? "从该任务的输入重新执行，下游候选、测试和复核需重新生成。其他独立任务的修改保留。" : "只重试该节点及受影响的后续任务。")
                .foregroundStyle(Color.inkSecondary)
            HStack {
                Spacer()
                Button("取消") { dismiss() }
                Button("确认重试") {
                    var data: [String:Any] = ["index":index,"note":note]
                    if let a = desk.people.first(where: { $0.id == replacement }) {
                        data["replacement"] = ["agent":a.id,"name":a.name,"model":a.model] as [String:Any]
                    }
                    Task { await work.action("retry",data) }
                    dismiss()
                }.keyboardShortcut(.defaultAction)
            }
        }.padding(22).frame(width: 430)
    }
}

struct WindowReview: View {
    @EnvironmentObject private var work: ProjectController
    @Environment(\.dismiss) private var dismiss
    let plan: ProjectPlan
    @LocalState private var seat = 0
    @LocalState private var target = 0
    @LocalState private var windows: [Window] = []
    @LocalState private var question = ""

    struct Window: Identifiable {
        let id, pid: Int
        let title: String
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("单独授权界面核对").font(.title3.weight(.semibold))
            Picker("核对成员", selection: $seat) {
                ForEach(plan.members.indices, id: \.self) { i in Text(plan.members[i].name + " · " + plan.members[i].model).tag(i) }
            }
            Picker("目标窗口", selection: $target) {
                Text("请选择正在运行的测试窗口").tag(0)
                ForEach(windows) { win in Text(win.title).tag(win.id) }
            }
            TextField("需要核对哪些可见结果？", text: $question, axis: .vertical).lineLimit(3...6).textFieldStyle(.roundedBorder)
            Text("只允许读取指定窗口。内容和截图可能发往所选模型。请先打开测试版本并隐藏敏感信息，核对结果仅供参考。")
                .foregroundStyle(Color.inkSecondary)
            HStack {
                Button("刷新窗口") { list() }
                Spacer()
                Button("取消") { dismiss() }
                Button("授权本次观察") {
                    guard let window = windows.first(where: { $0.id == target }) else { return }
                    Task { await work.action("observe", ["seat":seat,"pid":window.pid,"window":window.id,"question":question]) }
                    dismiss()
                }.disabled(target == 0 || question.isEmpty)
            }
        }.padding(24).frame(width: 460).onAppear { list() }
    }

    private func list() {
        let info = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String:Any]] ?? []
        windows = info.compactMap { row -> Window? in
            guard let pid = row[kCGWindowOwnerPID as String] as? Int, let id = row[kCGWindowNumber as String] as? Int,
                  row[kCGWindowLayer as String] as? Int == 0, pid != Int(ProcessInfo.processInfo.processIdentifier),
                  let app = row[kCGWindowOwnerName as String] as? String else { return nil }
            let name = row[kCGWindowName as String] as? String ?? ""
            return Window(id: id, pid: pid, title: "\(app) · \(name) #\(id)")
        }
        if !windows.contains(where: { $0.id == target }) { target = 0 }
    }
}

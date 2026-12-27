import SwiftUI
import AppKit

struct ProjectRun: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var store: Workspace
    let plan: ProjectPlan
    let close: () -> Void
    @LocalState private var cancelling = false
    @LocalState private var observing = false

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            if let issue = plan.issue {
                Text(issue).foregroundStyle(Color.statusDanger).textSelection(.enabled).padding(12)
            }
            if work.page == .compare {
                comparison
            } else if work.page == .changes {
                CandidateChanges(plan: plan)
            } else {
                GeometryReader { geo in
                    HStack(spacing: 0) {
                        overview.frame(width: min(660, geo.size.width * 0.45))
                        Divider()
                        detail.frame(maxWidth: .infinity)
                    }
                }
            }
        }
        .confirmationDialog("取消本次任务？", isPresented: $cancelling, titleVisibility: .visible) {
            Button("停止剩余任务", role: .destructive) { Task { await work.action("cancel") } }
            Button("返回", role: .cancel) {}
        } message: { Text("停止投递后续任务。保留已收集的结果和原项目。") }
        .sheet(isPresented: $observing) { WindowReview(plan: plan) }
    }

    private var header: some View {
        HStack(spacing: 13) {
            Label(work.title, systemImage: "folder").lineLimit(1)
            Text(plan.phase.title).foregroundStyle(plan.phase == .failed ? Color.statusDanger : Color.statusSuccess).fixedSize()
            if !plan.context.isEmpty { RoomQuotes(fixed: plan.context) }
            Spacer(minLength: 2)
            Picker("项目视图", selection: $work.page) {
                Text("任务").tag(ProjectPage.tasks)
                if plan.kind == .execution {
                    Text("变更 \(plan.paths.count)").tag(ProjectPage.changes)
                    Text("验收").tag(ProjectPage.checks)
                } else if plan.kind == .research {
                    Text("对照").tag(ProjectPage.compare)
                }
            }
            .labelsHidden().pickerStyle(.segmented).frame(width: plan.kind == .execution ? 195 : 120)
            .onChange(of: work.page) { _, page in
                if page == .checks {
                    work.selection = plan.nodes.lastIndex { $0.step == .review && $0.state != "blocked" } ??
                        plan.nodes.firstIndex { $0.step == .verify }
                }
            }
            Spacer(minLength: 2)
            if plan.phase == .running {
                Button("暂停") { Task { await work.action("pause") } }
                Button("取消") { cancelling = true }
            } else if plan.phase == .paused {
                Button("继续") { Task { await work.action("resume") } }
                Button("取消") { cancelling = true }
            } else if plan.anonymous {
                Button("揭晓作者") { Task { await work.action("reveal") } }
            } else if plan.kind == .proposal {
                Button("载入并编辑计划") { work.prepareExecution(plan) }
            } else if plan.kind == .research {
                if plan.nodes.last?.step != .summary || plan.phase == .failed {
                    Button(plan.phase == .failed ? "综合已有回答" : "主持人综合") { Task { await work.action("summarize") } }
                }
                Button("按此方案执行") { work.prepareExecution(plan) }.disabled(!canTransfer)
            } else if plan.phase == .ready {
                #if DOGO_CUA
                Button("核对窗口") { observing = true }
                #endif
                Button("审阅并写回") { work.page = .changes }.disabled(work.page == .changes)
            }
            if ![.running, .paused].contains(plan.phase) {
                Button { work.prepareExecution(plan, reuse: true) } label: { Image(systemName: "doc.on.doc") }
                    .help("保留分工，在最新工作目录重新发起").accessibilityLabel("按最新版本重新发起")
            }
        }
        .padding(.horizontal, 18).frame(height: 48).background(Color.surface)
        .disabled(work.busy)
    }

    private var canTransfer: Bool {
        if !work.picked.isEmpty { return true }
        guard let i = work.selection, plan.nodes.indices.contains(i) else { return false }
        return plan.nodes[i].state == "done"
    }

    private var overview: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    Text(plan.kind.title).foregroundStyle(Color.clay).fontWeight(.medium)
                    Text(plan.scope.shortVersion).monospaced().foregroundStyle(Color.inkSecondary)
                    Spacer()
                    if let record = work.records.first(where: { $0.id == plan.id }) {
                        Button("来源会话") {
                            Task {
                                let list: Chats? = try? await store.api.read("conversations?project_id=\(plan.scope.project)")
                                if let source = list?.conversations.first(where: { $0.id == plan.owner }) {
                                    close()
                                    if store.active?.id != source.id { store.select(source) }
                                } else { work.message = "未找到来源会话" }
                            }
                        }.buttonStyle(.plain).foregroundStyle(Color.clay).help(record.origin ?? "来源会话")
                    }
                }.font(.callout)
                Text(plan.goal).font(.system(size: 19, weight: .medium, design: .serif)).lineLimit(5).textSelection(.enabled).help(plan.goal)
                Text(plan.scope.root).lineLimit(2).truncationMode(.middle).textSelection(.enabled).foregroundStyle(Color.inkSecondary).font(.caption)
                if work.page == .checks {
                    Text("验收标准").font(.headline)
                    Text(plan.acceptance).textSelection(.enabled)
                    Text(plan.command).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                    if let version = plan.candidate {
                        Text("合并候选 · \(version.suffix(10))").foregroundStyle(Color.statusInfo)
                    }
                } else {
                    ProjectFlow(items: graph, selection: work.selection) { work.selection = $0 }
                }
                HStack {
                    Text(work.page == .checks ? "验证记录" : "执行记录").font(.headline)
                    Spacer()
                    if !work.picked.isEmpty { Text("已选 \(work.picked.count) 份结论").foregroundStyle(Color.clay) }
                }
                ForEach(plan.order, id: \.self) { index in
                    let n = plan.nodes[index]
                    if work.page != .checks || [.verify,.review,.observe,.discussCandidate].contains(n.step) {
                        nodeRow(index, n)
                    }
                }
            }.padding(18).frame(maxWidth: .infinity, alignment: .leading)
        }.background(Color.surfaceMuted)
    }

    private var graph: [ProjectFlow.Item] {
        plan.order.compactMap { i in
            let n = plan.nodes[i]
            if [.follow, .observe, .discussCandidate].contains(n.step) || i > 6 { return nil }
            let title = [.research,.develop].contains(n.step) ? plan.name(i) : n.step.title
            let deps = plan.mode == .relay && n.step == .summary ? Array(n.deps.suffix(1)) : n.deps
            return .init(id: i, seat: n.seat, title: title, detail: n.approval == nil ? n.stateLabel : "待审批",
                         deps: deps, status: n.status, masked: plan.anonymous)
        }
    }

    private func nodeRow(_ i: Int, _ n: ProjectNode) -> some View {
        HStack(spacing: 8) {
            Button { work.selection = i } label: {
                HStack(spacing: 9) {
                    RoomSeal(index: n.seat, size: 26, mask: plan.anonymous ? "?" : nil)
                    VStack(alignment: .leading, spacing: 4) {
                        Text(plan.name(i) + " · " + n.step.title).lineLimit(1).fontWeight(.medium)
                        if !plan.anonymous {
                            Text(n.question.isEmpty ? plan.members[n.seat].model : n.question)
                                .font(.caption).lineLimit(1).foregroundStyle(Color.inkSecondary)
                        }
                    }
                    Spacer()
                    if n.state == "running" { ProgressView().controlSize(.small) }
                    Text(n.approval != nil ? "待审批" : n.stateLabel).font(.caption).foregroundStyle(n.status.tint)
                }
            }.buttonStyle(RailButton(selected: work.selection == i))
            if plan.kind == .research && n.state == "done" && !plan.anonymous {
                Toggle("选用这份结论", isOn: Binding(get: { work.picked.contains(i) }, set: { value in
                    if value { work.picked.insert(i) } else { work.picked.remove(i) }
                })).labelsHidden().help("勾选一份或多份结论用于执行")
            }
        }
    }

    private var detail: some View {
        VStack(spacing: 0) {
            ScrollView {
                if let index = work.selection, plan.nodes.indices.contains(index) {
                    ProjectAnswer(plan: plan, index: index, close: close).id(index)
                        .padding(21).frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            if !plan.anonymous && plan.kind != .proposal && (plan.phase == .complete || plan.phase == .ready || (plan.phase == .failed && plan.candidate != nil)) {
                Divider()
                HStack(alignment: .bottom) {
                    VStack(alignment: .leading, spacing: 10) {
                        TextField(plan.kind == .execution ? "就这份候选改动发起只读研讨…" : "继续追问…", text: $work.question, axis: .vertical)
                            .lineLimit(2...6).textFieldStyle(.plain)
                        Picker("追问对象", selection: $work.target) {
                            Text("全体成员").tag(Int?.none)
                            ForEach(plan.members.indices, id: \.self) { i in
                                Text("\(i+1) · \(plan.members[i].name)").tag(Optional(i))
                            }
                        }.labelsHidden().frame(maxWidth: 174)
                    }
                    Button {
                        var fields: [String:Any] = ["question":work.question]
                        if let target = work.target { fields["seat"] = target }
                        Task { await work.action("ask",fields) }
                    } label: { Label(plan.kind == .execution ? "研讨" : "追问", systemImage: "arrow.up") }
                        .disabled(work.busy || work.question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }.padding(18)
            }
        }.background(Color.surface)
    }

    private var comparison: some View {
        GeometryReader { geo in
            ScrollView(.horizontal) {
                HStack(spacing: 12) {
                    ForEach(plan.order.filter { plan.nodes[$0].step == .research }, id: \.self) { i in
                        ScrollView {
                            ProjectAnswer(plan: plan, index: i, close: close)
                                .padding(18).frame(maxWidth: .infinity, alignment: .leading)
                        }.frame(width: max(325,(geo.size.width-32)/CGFloat(plan.members.count)-12), height: geo.size.height-32)
                            .background(Color.surface, in: RoundedRectangle(cornerRadius: 14))
                    }
                }.padding(16)
            }
        }.background(Color.surfaceMuted)
    }
}

import SwiftUI

/// 对话、对照、变更和验收共用同一组工具。流程和分工按需展开，不挤占正文宽度。
struct ProjectToolbar: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var store: Workspace
    @EnvironmentObject private var desk: RoomController
    let plan: ProjectPlan
    let close: () -> Void
    @LocalState private var cancelling = false
    @LocalState private var observing = false

    var body: some View {
        HStack(spacing: 10) {
            Label(work.title, systemImage: plan.kind == .execution ? "square.on.square" : "lock")
                .lineLimit(1).truncationMode(.middle).font(.callout)
                .foregroundStyle(Color.inkSecondary).help(plan.scope.root)
            Text(plan.phase.title).font(.callout)
                .foregroundStyle(plan.phase == .failed ? Color.statusDanger : .inkSecondary).fixedSize()
            if plan.free_discussion == true {
                Text("自由讨论").font(.caption).foregroundStyle(Color.clay).fixedSize()
            }
            Spacer(minLength: 0)
            if plan.kind == .execution {
                Picker("项目视图", selection: $work.page) {
                    Text("对话").tag(ProjectPage.tasks)
                    Text("变更 \(plan.paths.count)").tag(ProjectPage.changes)
                    Text("验收").tag(ProjectPage.checks)
                }
                .labelsHidden().pickerStyle(.segmented).frame(width: 185)
            } else if work.page == .compare {
                Button { work.page = .tasks } label: {
                    Label("回到对话", systemImage: "arrow.uturn.backward")
                }.buttonStyle(.plain).foregroundStyle(Color.clay).fixedSize()
            }
            controls
            RoomPanelButton(title: "流程", symbol: "point.3.connected.trianglepath.dotted") { dismiss in
                flow(dismiss)
            }
            RoomPanelButton(title: "成员与分工", symbol: "slider.horizontal.3", iconOnly: true) { dismiss in
                settings(dismiss)
            }
        }
        .confirmationDialog("取消本次任务？", isPresented: $cancelling) {
            Button("停止剩余任务", role: .destructive) { Task { await work.action("cancel") } }
            Button("返回", role: .cancel) {}
        } message: { Text("停止投递后续任务。保留已收集的结果和原项目。") }
        .sheet(isPresented: $observing) { WindowReview(plan: plan) }
    }

    @ViewBuilder private var controls: some View {
        Group {
            if plan.phase == .running || plan.phase == .paused {
                let paused = plan.phase == .paused
                Button(paused ? "继续" : "暂停") { Task { await work.action(paused ? "resume" : "pause") } }
                Button("取消") { cancelling = true }
            } else if plan.anonymous && plan.phase != .cancelled {
                Button("揭晓作者") { Task { await work.action("reveal") } }
            } else if plan.kind == .proposal && plan.phase == .complete {
                Button("载入并编辑计划") { work.prepareExecution(plan) }
            } else if plan.kind == .execution && plan.phase == .ready {
                #if DOGO_CUA
                Button("核对窗口") { observing = true }
                #endif
                if work.page != .changes { Button("审阅并写回") { work.page = .changes } }
            }
        }.disabled(work.busy).fixedSize()
    }

    /// 主图只展示任务本身的依赖。后续追问和再次综合按实际顺序列出，避免把同层任务画成一条长链。
    private var graph: [ProjectFlow.Item] {
        var items = [ProjectFlow.Item]()
        for i in plan.order {
            let node = plan.nodes[i]
            if [.follow, .observe, .discussCandidate].contains(node.step) { break }
            if node.step == .summary && items.contains(where: { plan.nodes[$0.id].step == .summary }) { break }
            let title = [.research,.develop,.exchange].contains(node.step) ? plan.name(i) : node.step.title
            var deps = plan.mode == .relay && node.step == .summary ? Array(node.deps.suffix(1)) : node.deps
            var detail = node.stateLabel
            // 连线表示谁唤醒了谁，取证资料仍按实际任务依赖授权。
            if node.step == .exchange, let wave = node.wave {
                if wave > 0 {
                    deps = deps.filter { plan.nodes[$0].wave == wave - 1 && plan.nodes[$0].result?.addressedTo == node.seat }
                }
                let action = "第 \(wave) 轮回应"
                detail = action + " · " + (node.result?.passed == true ? "无补充" : node.stateLabel)
            } else if plan.free_discussion == true && node.step == .summary,
                      let wave = deps.compactMap({ plan.nodes[$0].wave }).max(), wave > 0 {
                deps = deps.filter { plan.nodes[$0].wave == wave }
            }
            items.append(.init(id: i, seat: node.seat, title: title, detail: detail,
                               deps: deps, status: node.status, masked: plan.anonymous))
        }
        return items
    }

    @ViewBuilder private func flow(_ dismiss: @escaping () -> Void) -> some View {
        let items = graph
        let extra = plan.order.dropFirst(items.count)
        Text((plan.free_discussion == true ? "圆桌 · 自由讨论" : plan.kind == .research ? plan.mode.title : plan.kind.title) + " · \(plan.members.count) 位成员")
            .foregroundStyle(Color.inkSecondary).font(.callout)
        ProjectFlow(items: items, selection: work.reading.highlight) { index in
            dismiss()
            work.showNode(index)
        }
        if !extra.isEmpty {
            Text("后续记录").font(.headline)
            ForEach(extra, id: \.self) { i in
                let node = plan.nodes[i]
                Button {
                    dismiss()
                    work.showNode(i)
                } label: {
                    HStack {
                        Text("\(plan.name(i)) · \(node.step.title)").lineLimit(1)
                        Text(node.question).font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                        Spacer(minLength: 0)
                        Text(node.stateLabel).foregroundStyle(node.status.tint).font(.caption).fixedSize()
                    }
                }.buttonStyle(RailButton())
            }
        }
    }

    @ViewBuilder private func settings(_ dismiss: @escaping () -> Void) -> some View {
        let scope = plan.scope
        let seats = Array(plan.order.prefix(plan.members.count))
        HStack {
            Text(plan.kind == .execution ? "隔离副本" : "只读快照")
            Text(scope.shortVersion).monospaced()
            Spacer()
            if let record = work.records.first(where: { $0.id == plan.id }) {
                Button("来源会话") {
                    dismiss()
                    Task {
                        let list: Chats? = try? await store.api.conversations("project_id=\(scope.project)&chat_id=\(plan.owner)", limit: 1)
                        guard let source = list?.conversations.first(where: { $0.id == plan.owner }) else {
                            work.message = "未找到来源会话"
                            return
                        }
                        guard work.plan?.id == plan.id, await desk.persist() else { return }
                        close()
                        if store.active?.id != source.id { store.select(source) }
                    }
                }.buttonStyle(.plain).foregroundStyle(Color.clay).help(record.origin ?? "来源会话")
            }
        }.font(.callout)
        Text(scope.root).font(.callout).textSelection(.enabled).foregroundStyle(Color.inkSecondary)
        if !plan.context.isEmpty { RoomQuotes(fixed: plan.context) }
        Divider()
        ForEach(plan.anonymous ? seats : Array(plan.members.indices), id: \.self) { i in
            let member = plan.members[i]
            let name = plan.anonymous ? plan.name(i) : member.name
            let role = member.review_only ? (member.task.isEmpty ? "仅复核" : "仅复核 · \(member.task)")
                : member.task.isEmpty ? plan.mode.role(i) : member.task
            RoomMemberLine(seat: i, name: name, role: plan.anonymous ? "" : role,
                           model: plan.anonymous ? "" : desk.label(for: member.model),
                           mask: plan.anonymous ? String(name.suffix(1)) : nil)
            if plan.kind == .execution && !member.paths.isEmpty {
                Text(member.paths.joined(separator: "、")).font(.caption.monospaced()).textSelection(.enabled)
                    .padding(.leading, 41)
            }
        }
        if ![.running, .paused].contains(plan.phase) && !plan.anonymous {
            Divider()
            Button {
                dismiss()
                work.prepareExecution(plan, reuse: true)
            } label: {
                Label("按最新版本重新发起", systemImage: "doc.on.doc")
            }.disabled(work.busy).help("保留分工，在最新工作目录重新发起")
        }
    }
}

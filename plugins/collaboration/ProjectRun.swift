import SwiftUI

/// 按议题展示所有成员的交付。权限请求和失败入口始终在对话、对照与差异页之外。
struct ProjectRun: View {
    @EnvironmentObject private var work: ProjectController
    let plan: ProjectPlan
    let close: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            if let issue = plan.issue {
                Text(issue).foregroundStyle(Color.statusDanger).textSelection(.enabled).padding(12)
            }
            attention
            switch work.page {
            case .changes:
                CandidateChanges(plan: plan)
            case .compare:
                comparison
                if plan.kind == .research && !plan.anonymous && [.complete, .failed].contains(plan.phase) {
                    researchActions.padding(14)
                }
            case .checks:
                checks
            case .tasks:
                conversation
            }
        }
    }

    @ViewBuilder private var attention: some View {
        if let i = plan.needsApproval {
            let count = plan.nodes.filter { $0.approval != nil }.count
            RoomAttention(title: "\(plan.name(i)) 等待授权 · \(count) 项待确认", action: "查看请求") {
                work.showNode(i)
            }
        } else if let i = plan.order.first(where: { plan.nodes[$0].state == "failed" }) {
            RoomAttention(title: "\(plan.name(i)) · \(plan.nodes[i].step.title)未完成", action: "查看原因") {
                work.showNode(i)
            }
        } else if let i = plan.nodes.firstIndex(where: { $0.state == "running" && $0.result?.progress?.waiting == true }) {
            RoomAttention(title: "\(plan.name(i)) 等待交还桌面", action: "查看任务") { work.showNode(i) }
        }
    }

    @ViewBuilder private var conversation: some View {
        RoomTranscript(reading: $work.reading) {
            RoomQuestion(text: plan.goal)
            ForEach(plan.rounds) { group in
                turn(group)
            }
        }
        if plan.canAsk {
            RoomComposer(reply: $work.reply, seats: plan.members.indices.map { i in
                "\(i + 1) · \(plan.members[i].name)"
            }, placeholder: plan.kind == .execution ? "就这份候选改动发起只读研讨…" : "继续追问…",
               enabled: !work.busy, send: { Task { await work.ask() } }) {
                if plan.free_discussion == true && work.reply.target == nil {
                    Text("按 @ 接话 · 自动综合").font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                }
                if plan.kind == .research { researchActions }
            }.disabled(work.busy)
        } else if plan.kind == .research && !plan.anonymous && plan.phase == .failed {
            researchActions.padding(14)
        }
    }

    @ViewBuilder private func turn(_ group: ProjectPlan.Round) -> some View {
        let start = plan.nodes[group.id]
        let indices = group.indices
        let isOpen = work.reading.isOpen(group.id, canFold: group.canFold, summarized: group.summarized)
        if [.follow, .discussCandidate, .observe].contains(start.step) && !start.question.isEmpty {
            RoomQuestion(text: start.question)
        }
        if start.step == .summary, let reason = start.reason {
            Label(reason + " · 主持人综合", systemImage: "arrow.triangle.merge")
                .font(.callout).foregroundStyle(Color.inkSecondary)
        }
        if indices.count > 1 || start.step == .exchange {
            let done = indices.filter { plan.nodes[$0].state == "done" }.count
            let label = start.step == .develop ? "项开发任务" : "份发言"
            let count = indices.filter { plan.nodes[$0].result?.passed != true }.count
            let title = start.step == .exchange
                ? RoomContinuation.status(wave: start.wave ?? 1, done: done, total: indices.count,
                                          responder: indices.count == 1 ? plan.name(group.id) : nil)
                : (done == indices.count ? "\(count) \(label)" : "已完成 \(done) / \(indices.count)")
            RoomRoundBar(seats: indices.map { plan.nodes[$0].seat }, anonymous: plan.anonymous,
                         title: title, opened: isOpen, toggle: group.canFold ? {
                work.reading.expanded[group.id] = !isOpen
            } : nil, compare: start.step == .develop || indices.count < 2 ? nil : { work.compare(group.id) })
        }
        if isOpen {
            ForEach(indices, id: \.self) { i in
                ProjectAnswer(plan: plan, index: i, close: close)
                    .roomHighlight(work.reading.highlight == i).id(i)
            }
        }
    }

    private var researchActions: some View {
        let selected = plan.conclusions(picked: work.picked)
        return HStack(spacing: 12) {
            if plan.nodes.last?.step != .summary || plan.phase == .failed {
                Button(plan.phase == .failed ? "综合已有回答" : "主持人综合") {
                    Task { await work.action("summarize") }
                }
                .disabled(!plan.nodes.contains { [.research, .follow].contains($0.step) && $0.state == "done" })
            }
            if !work.picked.isEmpty {
                Button("已选 \(work.picked.count) 份 ×") { work.picked.removeAll() }
                    .help("清空所选结论")
            }
            Button("按此方案执行") { work.prepareExecution(plan) }
                .foregroundStyle(Color.clay).disabled(selected.isEmpty)
                .help(selected.isEmpty ? "请先勾选回答" : "带入待确认计划：" +
                    selected.map { plan.name($0) + " · " + plan.nodes[$0].step.title }.joined(separator: "、"))
        }
        .buttonStyle(.plain).font(.callout).disabled(work.busy)
    }

    private var checks: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 20) {
                Text("验收标准").font(.headline)
                Text(verbatim: plan.acceptance).textSelection(.enabled)
                Text(verbatim: plan.command).font(.system(.callout, design: .monospaced)).textSelection(.enabled)
                if let version = plan.candidate {
                    Text("合并候选 · \(version.suffix(10))").foregroundStyle(Color.statusInfo)
                }
                Divider()
                ForEach(plan.order, id: \.self) { i in
                    let node = plan.nodes[i]
                    if [.verify, .review, .observe, .discussCandidate].contains(node.step) {
                        if [.observe, .discussCandidate].contains(node.step) { RoomQuestion(text: node.question) }
                        ProjectAnswer(plan: plan, index: i, close: close)
                    }
                }
            }
            .frame(maxWidth: RoomLayout.measure).padding(RoomLayout.inset).frame(maxWidth: .infinity)
        }
    }

    @ViewBuilder private var comparison: some View {
        // 匿名首轮依照盲评顺序。后续多席追问各自独立对照。
        let rounds = plan.rounds
        if let round = rounds.first(where: { $0.id == work.reading.comparison }) ?? rounds.first {
            let node = plan.nodes[round.id]
            let question = node.step == .exchange ? RoomContinuation.heading(node.wave ?? 1) : node.question
            Text(question.isEmpty ? plan.goal : question)
                .font(.headline).lineLimit(2).textSelection(.enabled).padding(.top, 14).padding(.horizontal, 24)
            GeometryReader { geo in
                let width = max(325, (geo.size.width - 32 + 12) / CGFloat(round.indices.count) - 12)
                ScrollView(.horizontal) {
                    HStack(spacing: 12) {
                        ForEach(round.indices, id: \.self) { i in
                            ScrollView {
                                ProjectAnswer(plan: plan, index: i, close: close)
                                    .padding(18).frame(maxWidth: .infinity, alignment: .leading)
                            }
                            .frame(width: width, height: max(1, geo.size.height - 32))
                            .background(Color.surface, in: RoundedRectangle(cornerRadius: 14))
                        }
                    }.padding(16)
                }
            }
        }
    }
}

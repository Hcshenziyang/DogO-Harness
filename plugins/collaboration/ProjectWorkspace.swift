import SwiftUI
import AppKit

struct ProjectCommands: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var store: Workspace
    var body: some View {
        if store.project != nil {
            if work.busy { ProgressView().controlSize(.small) }
            Button {
                work.showHistory.toggle()
            } label: { Image(systemName: "clock.arrow.circlepath") }
            .buttonStyle(ToolbarIconStyle()).accessibilityLabel("项目记录").help("项目记录")
            .popover(isPresented: $work.showHistory, arrowEdge: .bottom) {
                VStack(alignment: .leading, spacing: 12) {
                    Text(work.title + " · 全部任务").font(.headline).padding(.horizontal, 8)
                    if work.records.isEmpty {
                        Text("本项目还没有研讨或协作记录。").foregroundStyle(Color.inkSecondary)
                    } else {
                        ScrollView {
                            LazyVStack(spacing: 2) {
                                ForEach(work.records) { entry in
                                    Button { Task { await work.open(entry) } } label: {
                                        VStack(alignment: .leading, spacing: 5) {
                                            HStack {
                                                if entry.active { Circle().fill(Color.clay).frame(width: 6, height: 6) }
                                                Text(entry.title).lineLimit(1)
                                                Spacer()
                                                Text(Date(timeIntervalSince1970: Double(entry.modified) / 1000), style: .date)
                                                    .foregroundStyle(Color.inkSecondary)
                                            }
                                            Text("来自 " + (entry.origin ?? "会话 #\(entry.owner)")).font(.caption)
                                                .foregroundStyle(Color.inkSecondary).lineLimit(1)
                                        }
                                    }.buttonStyle(RailButton(selected: work.plan?.id == entry.id))
                                }
                            }
                        }.frame(height: min(390, CGFloat(work.records.count * 62)))
                    }
                }.padding(14).frame(width: 385)
                .task { await work.history() }
            }
            if work.plan != nil {
                Button { work.newTask() } label: { Image(systemName: "plus") }
                    .buttonStyle(ToolbarIconStyle()).accessibilityLabel("新任务").help("新任务").disabled(work.busy)
            }
        }
    }
}

struct ProjectWorkspace: View {
    @EnvironmentObject private var store: Workspace
    @EnvironmentObject private var desk: RoomController
    @EnvironmentObject private var work: ProjectController
    let close: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            if let message = work.message {
                HStack {
                    Image(systemName: "exclamationmark.triangle")
                    Text(message).textSelection(.enabled).lineLimit(4).help(message)
                    Spacer()
                    if let p = work.plan {
                        Button("刷新") { Task { await work.refresh(p) } }
                    }
                    Button { work.message = nil } label: { Image(systemName: "xmark") }.buttonStyle(.plain)
                }.padding(12).foregroundStyle(Color.statusWarning).background(Color.surfaceMuted)
            }
            if store.project == nil {
                ProjectChooser()
            } else if !desk.ready {
                ProgressView("正在读取项目成员…").frame(maxWidth: .infinity, maxHeight: .infinity)
            } else if let p = work.plan {
                ProjectRun(plan: p, close: close)
                    .id(p.id)
                    .task(id: p.id) { await work.observe(p.id) }
            } else {
                editor
            }
        }
        .task(id: desk.ready) { if store.project != nil { await work.prepare() } }
        .onChange(of: store.selectedSpace) { _, value in
            if work.workspace == nil { work.workspace = value }
        }
    }

    private var editor: some View {
        VStack(spacing: 0) {
            HStack(spacing: 12) {
                Label(work.title, systemImage: "folder").font(.headline).lineLimit(1).frame(maxWidth: 185, alignment: .leading)
                if store.loadingSpaces {
                    ProgressView().controlSize(.small)
                } else if store.spaces.isEmpty {
                    Text("请在项目设置里添加工作目录").foregroundStyle(Color.statusWarning)
                } else {
                    Picker("工作目录", selection: $work.workspace) {
                        if work.workspace == nil { Text("选择工作目录").tag(Int?.none) }
                        ForEach(store.spaces) { s in Text(s.root).tag(Optional(s.id)) }
                    }.labelsHidden().lineLimit(1).truncationMode(.middle).help(work.root ?? "选择本次工作目录")
                }
                Spacer(minLength: 4)
                Label(work.executing ? "隔离副本" : "只读快照", systemImage: work.executing ? "square.on.square" : "lock")
                    .fixedSize().foregroundStyle(Color.statusInfo)
                if !desk.excerpts.isEmpty { RoomQuotes(fixed: nil) }
            }
            .padding(.horizontal, 22).frame(height: 48).background(Color.paper)
            Divider()
            GeometryReader { geo in
                HStack(alignment: .top, spacing: 0) {
                    ProjectAssignments().frame(width: geo.size.width * 0.55)
                    Divider()
                    ProjectBrief()
                }
            }
            .disabled(work.busy || desk.starting)
        }
    }
}

private struct ProjectAssignments: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var desk: RoomController
    @LocalState private var selected: Int?
    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    HStack {
                        Text(work.executing ? "任务依赖" : "研讨流程").font(.headline)
                        Spacer()
                        if !work.executing {
                            Picker("研讨方式", selection: $work.mode) {
                                ForEach(RoomMode.allCases, id: \.self) { Text($0.title).tag($0) }
                            }.labelsHidden().pickerStyle(.segmented).frame(width: 261)
                        }
                    }
                    if work.members.count >= 2 {
                        ProjectFlow(items: graph, selection: selected) { id in
                            guard work.members.indices.contains(id) else { return }
                            selected = id
                            withAnimation { proxy.scrollTo(id, anchor: .center) }
                        }
                    }
                    HStack {
                        Text("成员与分工").font(.headline)
                        Text("\(work.members.count) 位").foregroundStyle(Color.inkSecondary)
                        Spacer()
                        Button { work.addMember() } label: { Label("添加成员", systemImage: "plus") }
                            .buttonStyle(.plain).foregroundStyle(Color.clay).disabled(work.members.count >= 4)
                    }
                    ForEach(work.members.indices, id: \.self) { index in
                        ProjectMemberRow(index: index, selected: selected == index).id(index)
                    }
                }.frame(maxWidth: 720).padding(22).frame(maxWidth: .infinity)
            }.background(Color.surfaceMuted)
        }
    }

    private var graph: [ProjectFlow.Item] {
        var items = [ProjectFlow.Item]()
        let last = work.members.count - 1
        for (i, m) in work.members.enumerated() {
            if work.executing && m.review_only { continue }
            let deps = work.executing ? ProjectMember.dependencies(work.members, i) : (work.mode == .relay && i > 0 ? [i - 1] : [])
            let label = work.executing ? (deps.isEmpty ? "独立开发" : "接续开发") : work.mode.role(i)
            items.append(.init(id: i, seat: i, title: m.name, detail: label, deps: deps, status: .waiting))
        }
        if work.executing {
            items.append(.init(id: 4, seat: 0, title: "合并与测试", detail: "仅在副本运行", deps: items.map(\.id), status: .waiting))
            items.append(.init(id: 5, seat: last, title: "独立复核", detail: work.members[last].name, deps: [4], status: .waiting))
        } else {
            var deps = work.mode == .relay ? [last] : items.map(\.id)
            if work.mode == .discuss && work.freeDiscussion {
                items.append(.init(id: 5, seat: 0, title: "点名接话", detail: "只邀请被 @ 的成员", deps: deps, status: .waiting))
                deps = [5]
            }
            items.append(.init(id: 4, seat: 0, title: work.mode == .compare ? "匿名对照" : "主持人综合",
                               detail: work.mode == .compare ? "揭晓后综合" : work.members[0].name, deps: deps, status: .waiting))
        }
        return items
    }
}

private struct ProjectMemberRow: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var desk: RoomController
    let index: Int
    let selected: Bool
    @LocalState private var permissions: AssistantTools?

    /// 只展示当前开关。任务提交和真正使用工具时仍由本地服务检查权限。
    private func missing(_ member: ProjectMember) -> [String] {
        guard let tools = permissions else { return [] }
        var result = [String]()
        if !tools.read_file { result.append("读取文件") }
        if index == 0 && !tools.delegate_task && work.members.contains(where: { $0.agent != member.agent }) {
            result.append("委派子任务")
        }
        if work.executing && !member.review_only && !tools.write_file { result.append("写入文件") }
        if work.executing && index == 0 && !tools.run_command { result.append("运行测试命令") }
        return result
    }

    var body: some View {
        if work.members.indices.contains(index) {
            let member = work.members[index]
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 9) {
                    RoomSeal(index: index, size: 25)
                    Text(index == 0 ? "主持人" : "席位 \(index + 1)").font(.callout.weight(.medium))
                    Spacer()
                    if work.executing && index == work.members.count - 1 {
                        Toggle("仅复核", isOn: $work.members[index].review_only)
                    }
                    if work.members.count > 2 {
                        Button { work.removeMember(index) } label: { Image(systemName: "minus.circle") }
                            .buttonStyle(.plain).help("移除席位")
                    }
                }
                HStack {
                    Picker("助手 \(index + 1)", selection: Binding(get: { member.agent }, set: { id in
                        if let a = desk.people.first(where: { $0.id == id }) {
                            work.members[index].agent = a.id; work.members[index].name = a.name
                            work.members[index].model = a.model; work.preview = nil
                        }
                    })) {
                        ForEach(desk.people) { a in Text(a.name).tag(a.id) }
                    }.labelsHidden().frame(maxWidth: 138)
                    Picker("模型 \(index + 1)", selection: $work.members[index].model) {
                        if !desk.models.contains(where: { $0.id == member.model }) {
                            Text("请选择可用模型").tag(member.model)
                        }
                        ForEach(desk.models) { model in Text(model.sourcedName).tag(model.id) }
                    }.labelsHidden()
                }
                let needed = missing(member)
                if !needed.isEmpty {
                    Label("未开启 " + needed.joined(separator: "、"), systemImage: "lock")
                        .font(.callout).foregroundStyle(Color.statusWarning)
                        .help("在助手管理中打开「工具权限」，或换用已有相应权限的助手。")
                }
                if work.executing || work.mode != .compare {
                    TextField(member.review_only && work.executing ? "复核重点" : "任务分工", text: $work.members[index].task, axis: .vertical)
                        .lineLimit(1...5).textFieldStyle(.roundedBorder)
                }
                if work.executing && !member.review_only {
                    TextField("可修改路径，每行一项，. 表示整个副本", text: $work.members[index].pathText, axis: .vertical)
                        .lineLimit(1...4).font(.system(.callout, design: .monospaced)).textFieldStyle(.roundedBorder)
                    if index > 0 {
                        HStack {
                            Text("依赖").foregroundStyle(Color.inkSecondary)
                            ForEach(0..<index, id: \.self) { i in
                                let forced = forced(i)
                                Toggle("第 \(i + 1) 席", isOn: Binding(get: {
                                    forced || member.depends.contains(i)
                                }, set: { value in
                                    work.members[index].depends.removeAll { $0 == i }
                                    if value { work.members[index].depends.append(i) }
                                })).disabled(forced).help(forced ? "文件范围有重叠，自动串行" : "等待本席完成后再开始")
                            }
                        }.font(.caption)
                    }
                }
            }.padding(14).background(Color.surface, in: RoundedRectangle(cornerRadius: 12))
                .overlay(RoundedRectangle(cornerRadius: 12).stroke(selected ? Color.clay : Color.hairline))
                .task(id: member.agent) {
                    permissions = nil
                    let current: AssistantTools? = try? await desk.store.api.read("agents/\(member.agent)/tools")
                    if !Task.isCancelled { permissions = current }
                }
        }
    }

    private func forced(_ i: Int) -> Bool {
        var seats = work.members
        seats[index].depends = []
        return ProjectMember.dependencies(seats, index).contains(i)
    }
}

private struct ProjectBrief: View {
    @EnvironmentObject private var work: ProjectController
    @EnvironmentObject private var store: Workspace
    @EnvironmentObject private var desk: RoomController
    @LocalState private var confirming: ProjectKind?

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    HStack {
                        Rectangle().fill(Color.clay).frame(width: 18, height: 2)
                        Text(work.executing ? "执行目标" : "研讨议题").font(.headline)
                        Spacer()
                        if !store.draft.isEmpty && work.goal.isEmpty {
                            Button("带入草稿") { work.goal = store.draft }.buttonStyle(.plain).foregroundStyle(Color.clay)
                        }
                    }
                    TextField(work.executing ? "希望交付什么改动？" : "想结合项目查清什么问题？", text: $work.goal, axis: .vertical)
                        .font(.system(size: 16)).lineLimit(5...12).textFieldStyle(.plain)
                        .padding(13).background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                    if work.goal.unicodeScalars.count > 8000 {
                        Text("议题最多 8000 字，请精简。").foregroundStyle(Color.statusDanger)
                    }
                    if work.executing {
                        Text("验收标准").font(.headline)
                        TextField("具体行为、不能改变的内容、失败条件", text: $work.acceptance, axis: .vertical)
                            .lineLimit(2...5).textFieldStyle(.roundedBorder)
                        Text("测试命令").font(.headline)
                        TextField("例如 cargo test --offline", text: $work.command, axis: .vertical)
                            .lineLimit(2...5).font(.system(.callout, design: .monospaced)).textFieldStyle(.roundedBorder)
                        Text("在合并后的临时副本内隔离运行，禁用网络。生成物不写回。最后一席在独立会话复核。")
                            .font(.callout).foregroundStyle(Color.inkSecondary)
                        if store.permissionMode == .readOnly {
                            Text("当前会话只读，可以拟定计划。开发前需返回会话调整权限。").foregroundStyle(Color.statusWarning)
                        }
                    } else if work.mode == .discuss {
                        FreeDiscussionToggle(enabled: $work.freeDiscussion, count: work.members.count)
                        if !work.freeDiscussion {
                            Text("各席独立取证，收齐后综合一次。可继续追问一位或全体。").foregroundStyle(Color.inkSecondary)
                        }
                    } else {
                        Text(work.mode == .compare ? "先匿名查阅各份回答，揭晓后由首席综合。" :
                             "成员依次审阅上一稿，最后由主持人综合。")
                            .foregroundStyle(Color.inkSecondary)
                    }
                    Divider()
                    Text("共享与权限").font(.headline)
                    Label("文件检索仅限本次项目快照", systemImage: "doc.text.magnifyingglass")
                    Label("默认不开放桌面、外部 CLI 与 MCP", systemImage: "lock")
                    Text("勾选的摘录、检索正文和成员回答可能发送给所选远程模型。跨助手协作需主持人已授权委派。")
                        .foregroundStyle(Color.inkSecondary)
                    Text("快照限 20,000 项、64 MiB，跳过常见依赖、构建目录和部分凭据。请确认目录中无其他敏感信息。").font(.caption).foregroundStyle(Color.inkSecondary)
                }
                .font(.callout).padding(22).frame(maxWidth: 600, alignment: .leading).frame(maxWidth: .infinity)
            }
            Divider()
            VStack(alignment: .leading, spacing: 8) {
                if let scope = work.preview {
                    HStack {
                        Text(scope.coverage + "  ·  " + scope.shortVersion)
                        if scope.skipped > 0 {
                            Text("跳过 \(scope.skipped) 项").help(scope.examples.joined(separator: "\n"))
                        }
                    }.font(.caption).foregroundStyle(Color.statusInfo)
                }
                HStack {
                    Button("预检目录") { Task { _ = await work.preflight() } }.disabled(work.root == nil)
                    Spacer(minLength: 4)
                    if work.executing {
                        Button("主持人拟计划") { prepare(.proposal) }.disabled(!work.available)
                        Button("确认执行") { prepare(.execution) }.buttonStyle(RoomPrimary()).disabled(!work.canExecute)
                    } else {
                        Button("开始研讨") { prepare(.research) }.buttonStyle(RoomPrimary()).disabled(!work.available)
                    }
                }
            }.padding(16)
        }.background(Color.surface)
        .confirmationDialog(confirming?.title ?? "核对任务", isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
                            titleVisibility: .visible, presenting: confirming) { kind in
            Button(kind == .execution ? "在副本执行" : kind == .proposal ? "只读拟定计划" : "开始只读研讨") {
                Task { await work.start(kind) }
            }
            Button("取消", role: .cancel) {}
        } message: { kind in
            Text(confirmation(kind))
        }
    }

    private func prepare(_ kind: ProjectKind) {
        Task { if await work.preflight() { confirming = kind } }
    }

    private func confirmation(_ kind: ProjectKind) -> String {
        let names = work.members.map { $0.name + " · " + $0.model }.joined(separator: "\n")
        var info = "\(work.root ?? "")\n\(work.preview?.coverage ?? "")\n\(names)\n"
        if let scope = work.preview, scope.skipped > 0 {
            info += "\n跳过 \(scope.skipped) 项，含 " + scope.examples.prefix(4).joined(separator: "、") + "\n"
        }
        if kind == .execution {
            info += "\n允许修改的路径\n" + work.members.filter { !$0.review_only }.map { $0.name + " · " + $0.normalized.paths.joined(separator: "、") }.joined(separator: "\n")
            info += "\n\n隔离测试\n" + work.command + "\n\n写回原目录前需另行确认。"
        } else {
            info += "\n只读检索项目，不修改文件。"
            if kind == .research && work.mode == .discuss && work.freeDiscussion {
                info += "\n已开启自由讨论，" + RoomContinuation.budget(work.members.count) + "。每个任务可能多次调用模型。"
            }
        }
        return info + "\n相关正文可能发送给所选模型。"
    }
}

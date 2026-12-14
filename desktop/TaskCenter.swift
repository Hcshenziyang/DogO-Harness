import SwiftUI

private struct Board: Decodable {
    struct Item: Decodable, Identifiable {
        let id: Int, chat: Chat, agent: Int, message: String, status: String, created: String, pending: Bool
        let error: String?
    }
    struct Job: Decodable, Identifiable {
        struct Spec: Decodable {
            let message: String, watch: String, agent_id: Int
            let interval: Int
            enum CodingKeys: String, CodingKey { case message, watch, agent_id, interval = "repeat" }
        }
        let id: Int, chat: Int, spec: Spec, due: Int, last_run: Int?, error: String?
    }
    let runs: [Item], jobs: [Job], allocation: [[Int]], slots: Int
}

struct TaskCenter: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var board: Board?
    @LocalState private var page = [Int]()
    @LocalState private var tab = 0
    @LocalState private var status = ""
    @LocalState private var onlyProject = false
    @LocalState private var slots = 1
    @LocalState private var priority = 2
    @LocalState private var extra = 8
    @LocalState private var issue: String?
    @LocalState private var busy = false
    @LocalState private var instruction = ""
    @LocalState private var watch = ""
    @LocalState private var trigger = 0
    @LocalState private var minutes = 60
    @LocalState private var start = Date()
    private let labels = ["running":"执行中","queued":"排队","paused":"暂停","succeeded":"成功","failed":"失败","cancelled":"取消","interrupted":"中断","stopping":"停止中"]
    private var path: String {
        var query = [String]()
        if let cursor = page.last { query.append("before=\(cursor)") }
        if !status.isEmpty { query.append("status=\(status)") }
        if onlyProject, let pid = store.project { query.append("project=\(pid)") }
        return "tasks?" + query.joined(separator:"&")
    }
    var body: some View {
        VStack(alignment:.leading, spacing:14) {
            HStack {
                Text("任务中心").font(.title2.bold())
                Spacer()
                Button("刷新") { Task { await reload() } }
                Button("完成") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            Picker("", selection:$tab) {
                Text("任务记录").tag(0)
                Text("计划与触发器").tag(1)
                Text("项目资源").tag(2)
            }.pickerStyle(.segmented)
            if let issue { Text(issue).foregroundStyle(.red).textSelection(.enabled) }
            if let board {
                switch tab {
                case 1: schedules(board)
                case 2: resources(board)
                default: timeline(board)
                }
            } else { ProgressView() }
            Spacer(minLength:0)
        }.padding(24).frame(width:740,height:570)
        .task(id:path) {
            while !Task.isCancelled {
                await reload()
                try? await Task.sleep(for:.seconds(2))
            }
        }
    }
    private func timeline(_ data: Board) -> some View {
        VStack {
            HStack {
                Picker("状态",selection:$status) {
                    Text("全部").tag("")
                    ForEach(labels.keys.sorted(),id:\.self) { Text(labels[$0]!).tag($0) }
                }.frame(width:150).onChange(of:status) { page=[] }
                Toggle("当前项目",isOn:$onlyProject).disabled(store.project==nil).onChange(of:onlyProject) { page=[] }
                Spacer()
                Stepper("恢复时追加 \(extra) 步",value:$extra,in:0...256)
            }
            List(data.runs) { run in
                HStack {
                    VStack(alignment:.leading,spacing:4) {
                        Text("#\(run.id) · \(store.agents.first{$0.id==run.agent}?.name ?? "助手") · \(run.chat.title)").fontWeight(.medium).lineLimit(1)
                        Text(run.message).lineLimit(2).textSelection(.enabled)
                        if let error = run.error { Text(error).foregroundStyle(.red).lineLimit(2).help(error) }
                        Text(run.created + " UTC").font(.caption).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Text(run.pending ? "待审批" : labels[run.status] ?? run.status).foregroundStyle(Color.clay)
                    actions(run)
                    Button(run.pending ? "去审批" : "打开") { store.select(run.chat); dismiss() }
                }.padding(.vertical,4)
            }.overlay { if data.runs.isEmpty { Text("没有符合条件的任务").foregroundStyle(.secondary) } }
            HStack {
                Button("上一页") { page.removeLast() }.disabled(page.isEmpty)
                Text("第 \(page.count+1) 页")
                Button("下一页") { if let id=data.runs.last?.id { page.append(id) } }.disabled(data.runs.count<60)
            }
        }
    }
    @ViewBuilder private func actions(_ run: Board.Item) -> some View {
        let chat = "conversations/\(run.chat.id)"
        if run.status=="running" {
            Button("暂停") { act(chat+"/runs/\(run.id)/pause") }
        }
        if ["paused","failed","interrupted"].contains(run.status) {
            Button("恢复") { act(chat+"/runs/\(run.id)/resume","POST",["extra_steps":extra]) }
        }
        if ["queued","running"].contains(run.status) {
            Button("停止") { act(chat+"/turns/\(run.id)","DELETE") }
        }
    }
    private func schedules(_ data:Board) -> some View {
        VStack(alignment:.leading,spacing:10) {
            if let chat = store.active, let agent=store.receiver {
                Text("\(chat.title) · \(agent.name) · \(store.useWorkflow ? "协作流程" : "普通任务")").lineLimit(1)
                TextField("任务指令",text:$instruction,axis:.vertical).lineLimit(1...4)
                HStack {
                    Picker("触发",selection:$trigger) {
                        Text("一次").tag(0); Text("周期").tag(1); Text("文件变化").tag(2)
                    }.frame(width:145)
                    if trigger==2 { TextField("已存在的文本文件相对路径",text:$watch) }
                    else { DatePicker("",selection:$start).labelsHidden() }
                    if trigger==1 { Stepper("每 \(minutes) 分钟",value:$minutes,in:1...525600) }
                    Spacer()
                    Button("添加") {
                        var body:[String:Any]=["chat":chat.id,"agent_id":agent.id,"message":instruction,
                            "workflow":store.useWorkflow,"start":trigger==2 ? 0 : Int(start.timeIntervalSince1970),
                            "repeat":trigger==1 ? minutes*60 : 0,"watch":trigger==2 ? watch : ""]
                        if let id=store.selectedSpace { body["workspace_id"]=id }
                        act("tasks","POST",body)
                    }.disabled(busy || instruction.isEmpty || (trigger==2 && watch.isEmpty) || store.missingSpace)
                }
            } else { Text("先打开一个会话，再添加计划。") }
            Text("使用所选会话、助手和工作目录。服务在线时运行，离线错过的周期合并执行一次。").font(.caption).foregroundStyle(.secondary)
            List(data.jobs) { job in
                HStack {
                    VStack(alignment:.leading) {
                        Text("会话 \(job.chat) · " + job.spec.message).lineLimit(2)
                        if let error = job.error { Text(error).foregroundStyle(.red) }
                        if job.due == 0 { Text(job.last_run.map { "已提交任务 #\($0)" } ?? "已停止") }
                        else if !job.spec.watch.isEmpty { Text("监测 " + job.spec.watch) }
                        else { Text("下次 " + Date(timeIntervalSince1970:TimeInterval(job.due)).formatted() + (job.spec.interval>0 ? " · 每 \(job.spec.interval/60) 分钟" : "")) }
                    }
                    Spacer()
                    Button("移除计划") { act("tasks/\(job.id)","DELETE") }
                }
            }
        }
    }
    @ViewBuilder private func resources(_ data:Board) -> some View {
        if let project=store.folder {
            let rule=data.allocation.first { $0.first==project.id }
            Text("\(project.name) · 全局最多 \(data.slots) 个任务").font(.headline)
            Stepper("当前项目最多并发 \(slots) 项",value:$slots,in:1...max(1,data.slots))
            Stepper("优先级 \(priority) / 5",value:$priority,in:0...5)
            Text("队列优先执行级别高的项目。每等待 30 秒提高一级，同一会话仍按提交顺序运行。").foregroundStyle(.secondary)
            Button("保存资源设置") { act("tasks","PUT",["project":project.id,"slots":slots,"priority":priority]) }
                .disabled(busy).onAppear { slots=min(rule?[1] ?? data.slots,data.slots); priority=rule?[2] ?? 2 }
        } else { Text("请先选择项目") }
    }
    private func reload() async {
        let wanted=path
        do {
            let result:Board=try await store.api.read(wanted)
            if !Task.isCancelled && path==wanted { board=result }
        } catch { if !Task.isCancelled { issue=error.localizedDescription } }
    }
    private func act(_ path:String,_ method:String="POST",_ body:[String:Any]=[:]) {
        guard !busy else { return }
        busy=true
        Task {
            defer { busy=false }
            do {
                _=try await store.api.request(path,method,body)
                issue=nil
                if path=="tasks" && method=="POST" { instruction="" }
                await reload()
            } catch { issue=error.localizedDescription }
        }
    }
}

import SwiftUI

private struct Board: Decodable {
    struct Job: Decodable, Identifiable {
        struct Spec: Decodable {
            let message: String, watch: String, agent_id: Int
            let interval: Int
            enum CodingKeys: String, CodingKey { case message, watch, agent_id, interval = "repeat" }
        }
        let id: Int, chat: Int, spec: Spec, due: Int, last_run: Int?, error: String?
    }
    let jobs: [Job]
}

struct ConversationSchedule: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var board: Board?
    @LocalState private var issue: String?
    @LocalState private var busy = false
    @LocalState private var instruction = ""
    @LocalState private var watch = ""
    @LocalState private var trigger = 0
    @LocalState private var minutes = 60
    @LocalState private var start = Date()
    private var path: String { "tasks?chat=\(store.active?.id ?? 0)" }
    var body: some View {
        VStack(alignment:.leading, spacing:14) {
            HStack {
                Text("会话计划").font(.title2.bold())
                Spacer()
                Button("刷新") { Task { await reload() } }
                Button("完成") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            if let issue { Text(issue).foregroundStyle(.red).textSelection(.enabled) }
            if let board { schedules(board) } else { ProgressView() }
            Spacer(minLength:0)
        }.padding(24).frame(width:700, height:510)
        .task(id:path) {
            repeat {
                await reload()
                try? await Task.sleep(for:.seconds(3))
            } while !Task.isCancelled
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
            List(data.jobs.filter { $0.chat == store.active?.id }) { job in
                HStack {
                    VStack(alignment:.leading) {
                        Text(job.spec.message).lineLimit(2)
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

struct ProjectPriority: View {
    let api: API
    let project: Project
    @Environment(\.dismiss) private var dismiss
    @LocalState private var priority: Int?
    @LocalState private var issue: String?
    @LocalState private var saving = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("\(project.name) · 排队优先级").font(.headline).lineLimit(1)
            if let value = Binding($priority) {
                Picker("排队优先级", selection: value) {
                    ForEach(0...5, id: \.self) { Text("\($0)").tag($0) }
                }.labelsHidden().pickerStyle(.segmented).disabled(saving)
                Text("默认 2，数值越大越优先。同一会话仍按提交顺序执行。")
                    .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                HStack {
                    Spacer()
                    Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                    Button("保存") { Task { await save(value.wrappedValue) } }.keyboardShortcut(.defaultAction)
                }.disabled(saving)
            } else if issue == nil { ProgressView() }
            if let issue { Text(issue).foregroundStyle(.red) }
        }.padding(16).frame(width: 300)
        .task(id: project.id) {
            struct Settings: Decodable { let priorities: [String: Int] }
            do {
                let result: Settings = try await api.read("tasks?project=\(project.id)")
                priority = result.priorities[String(project.id)] ?? 2
            } catch { issue = error.localizedDescription }
        }
    }

    private func save(_ value: Int) async {
        saving = true
        defer { saving = false }
        do {
            _ = try await api.request("tasks", "PUT", ["project": project.id, "priority": value])
            dismiss()
        } catch { issue = error.localizedDescription }
    }
}

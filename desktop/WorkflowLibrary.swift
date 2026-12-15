import SwiftUI

/// Shared templates include task instructions and dependencies only. Resolve local identities on import.
struct WorkflowLibrary: View {
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @Binding var stages: [WorkflowStage]
    let members: [Agent]
    @LocalState private var library = [String:String]()
    @LocalState private var title = ""
    @LocalState private var source = ""
    @LocalState private var issue: String?
    @LocalState private var loaded = false
    private var location:URL { store.service.root.appendingPathComponent("workflows.json") }
    private struct Step:Codable {
        let member:String?, task:String, read_only:Bool
        let parallel:Bool?, depends_on:[Int]?
        let temporary:TemporaryRole?, check:OutputCheck?
    }
    var body:some View {
        VStack(alignment:.leading,spacing:12) {
            HStack {
                Text("流程模板").font(.title2.bold())
                Spacer()
                Menu("已保存 · \(library.count)") {
                    ForEach(library.keys.sorted(),id:\.self) { key in
                        Button(key) { title=key;source=library[key] ?? "";issue=nil }
                    }
                }
                Button("复制分享") {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(source,forType:.string)
                }
                Button("粘贴") { source=NSPasteboard.general.string(forType:.string) ?? "" }
            }
            Text("固定助手按名称匹配，临时角色保留职责、技能和模型。载入后请核对每步的目录和授权。")
            Text("可选成员  " + members.map(\.name).joined(separator:"、")).foregroundStyle(.secondary)
            TextField("模板名称",text:$title)
            TextEditor(text:$source).font(.body.monospaced()).border(Color.mist)
            if let issue { Text(issue).foregroundStyle(.red) }
            HStack {
                Button("删除模板") { save(true) }.disabled(!loaded || library[title]==nil)
                Button(library[title]==nil ? "保存模板" : "更新模板") { save(false) }
                    .disabled(!loaded || title.trimmingCharacters(in:.whitespaces).isEmpty)
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button("载入步骤") {
                    do { stages=try decode();dismiss() }
                    catch { issue=error.localizedDescription }
                }.keyboardShortcut(.defaultAction)
            }
        }.padding(22).frame(width:610,height:480)
        .onAppear {
            do {
                let steps=stages.map { s in
                    Step(member:members.first{$0.id==s.agent_id}?.name,task:s.task,read_only:s.read_only,
                         parallel:s.parallel,depends_on:s.depends_on,temporary:s.temporary,check:s.check)
                }
                let encoder=JSONEncoder()
                encoder.outputFormatting=[.prettyPrinted,.sortedKeys]
                source=String(decoding:try encoder.encode(steps),as:UTF8.self)
                if FileManager.default.fileExists(atPath:location.path) {
                    library=try JSONDecoder().decode([String:String].self,from:Data(contentsOf:location))
                }
                loaded=true
            } catch { issue=error.localizedDescription }
        }
    }

    private func decode() throws -> [WorkflowStage] {
        let steps=try JSONDecoder().decode([Step].self,from:Data(source.utf8))
        guard (1...8).contains(steps.count) else { throw Problem(error:"请提供 1 至 8 个步骤") }
        return try steps.enumerated().map { index,step in
            let matching=members.filter { $0.name==step.member }
            let deps=step.depends_on ?? []
            let valid = step.temporary == nil ? matching.count == 1 : step.member == nil
            guard valid,!step.task.trimmingCharacters(in:.whitespaces).isEmpty,step.task.count<=2000,
                  Set(deps).count==deps.count, deps.allSatisfy({$0>0 && $0<=index}),
                  step.parallel != true || (index>0 && step.depends_on==nil)
            else { throw Problem(error:"请检查步骤 \(index+1) 的成员、任务与依赖") }
            return WorkflowStage(agent_id:matching.first?.id,task:step.task,read_only:step.read_only,parallel:step.parallel,depends_on:step.depends_on,temporary:step.temporary,check:step.check)
        }
    }
    private func save(_ removing:Bool) {
        do {
            var latest=[String:String]()
            if FileManager.default.fileExists(atPath:location.path) {
                latest=try JSONDecoder().decode([String:String].self,from:Data(contentsOf:location))
            }
            guard latest[title]==library[title] else { throw Problem(error:"模板已在其他窗口改变，请重新打开") }
            if !removing { _=try decode() }
            latest[title]=removing ? nil : source
            try JSONEncoder().encode(latest).write(to:location,options:.atomic)
            library=latest
            issue=nil
        } catch { issue=error.localizedDescription }
    }
}

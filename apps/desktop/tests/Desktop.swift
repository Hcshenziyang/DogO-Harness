import AppKit
import Combine
import UniformTypeIdentifiers

@main
struct DesktopTests {
    private static func checkEffortScale() {
        let flash = ModelChoice(id: "flash", label: "Flash", efforts: ["low", "high", "max"])
        let scale = EffortScale(flash)
        precondition(scale.values == flash.efforts && scale.selected == nil)
        precondition(scale.level(at: -0.2) == "low" && scale.level(at: 0.5) == "high" && scale.level(at: 1.3) == "max")
        precondition(scale.adjacent(direction: 1) == "low")
        precondition(EffortScale(flash, effort: "max").adjacent(direction: 1) == nil)
        precondition(EffortScale(flash, effort: "max").adjacent(direction: -1) == "high")
        precondition(EffortScale(flash, effort: "low").adjacent(direction: -1) == nil)
        precondition(EffortScale(flash, effort: "medium").selected == nil)
        let onOff = EffortScale(ModelChoice(id: "switch", label: "Switch", efforts: ["off", "on"], default_effort: "on"))
        precondition(onOff.values == ["off", "on"] && onOff.selected == "on")
        let other = EffortScale(ModelChoice(id: "other", label: "Other", efforts: ["low", "ultra", "auto", "persistent"]))
        precondition(other.values == ["low", "ultra"] && effortName("ultra") == "ultra")
        let one = EffortScale(ModelChoice(id: "only", label: "Only", efforts: ["high"]))
        precondition(one.selected == nil && one.level(at: 0.9) == "high")
        precondition(EffortScale(nil).level(at: 0) == nil)
        precondition(EffortScale(ModelChoice(id: "none", label: "None", efforts: [])).values.isEmpty)
        print("PASS declared effort levels, unset and explicit defaults, discrete slider and keyboard selection")
    }

    @MainActor private static func checkAssistance() throws {
        precondition(HomeGreeting.title(hour: 9, first: true, project: nil) == "你好，我是 DogO。")
        precondition(HomeGreeting.title(hour: 9, first: false, project: nil).hasPrefix("早上好"))
        precondition(HomeGreeting.title(hour: 17, first: false, project: "工程").contains("工程"))
        precondition(HomeGreeting.title(hour: 21, first: false, project: nil).hasPrefix("晚上好"))
        let store = Workspace(root: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        store.agent = 1
        let worker = Agent(id: 2, name: "同事", model: "second")
        store.agents = [Agent(id: 1, name: "主助手", model: "lead"), worker,
                        Agent(id: 3, name: "命令行", model: "cli/test"), Agent(id: 4, name: "其他", model: "second")]
        store.models = [ModelChoice(id: "second", label: "Second", efforts: [])]
        store.receiverProfile = store.agents[0]
        store.receiverProfile?.preferences = AssistantPreferences(teammates: [2,3])
        store.receiverTools = AssistantTools(delegate_task: true)
        store.conversationMode = .workspace
        precondition(store.assistanceCandidates.map(\.id) == [2])
        let member = InvitedMember(agent_id: worker.id, model: worker.model, task: "核对")
        store.invite(member)
        store.invite(member)
        precondition(!store.draftEmpty && store.invitation.members.count == 1)
        let group = try store.invitation.payload(lead: 1, mode: .workspace, run: nil)
        precondition((group?["members"] as? [[String:Any]])?.first?["task"] as? String == "核对")
        precondition((try? store.invitation.payload(lead: 1, mode: .readOnly, run: nil)) == nil)
        precondition((try? store.invitation.payload(lead: 2, mode: .workspace, run: nil)) == nil)
        precondition((try? store.invitation.payload(lead: 1, mode: .workspace, run: 42)) == nil)
        let fresh = try JSONDecoder().decode(ChatInvitation.self, from: JSONEncoder().encode(store.invitation))
        precondition(fresh == store.invitation)
        let message = try JSONDecoder().decode(Message.self, from: Data(#"""
        {"id":"m","role":"user","content":"问题","trace_id":57,"assistance":[{"id":24,"background":true,
          "member":{"agent_id":2,"role":"","task":"核对","model":"second"},"supplement":"补充",
          "status":"succeeded","name":"同事","answer":"证据"}]}
        """#.utf8))
        let item = try JSONDecoder().decode(Message.self, from: JSONEncoder().encode(message))
        precondition(item.assistance?.first?.answer == "证据")
        store.invitation = ChatInvitation()
        store.draftSummary(question: item.content, results: item.assistance!)
        precondition(store.draft.contains("补充") && store.draft.contains("证据"))
        let original = store.draft
        store.reviewAnswer("不覆盖草稿")
        precondition(store.draft == original)
        store.draft = ""
        store.reviewAnswer("一句原文")
        precondition(store.draft.contains("一句原文") && store.invitationOpen)
        store.closeWindow()
        print("PASS local welcome, invitation permissions and target binding, persisted opinions and review draft")
    }

    private static func checkCLIModels() {
        let route = "cli/workbuddy"
        let choices = [
            ModelChoice(id: route, label: "WorkBuddy · 默认", efforts: []),
            ModelChoice(id: route + "/glm-5.3", label: "WorkBuddy · glm-5.3", efforts: [])
        ]
        let original = Agent(id: 1, name: "WorkBuddy", model: route)
        let custom = Agent(id: 2, name: "编辑", model: choices[1].id)
        let unrelated = Agent(id: 3, name: "其他", model: route + "-other")
        precondition([original,custom,unrelated].filter { $0.usesCLI(route) }.map(\.id) == [1,2])
        precondition(original.displayName(in: choices) == "WorkBuddy · 默认")
        precondition(original.displayName(in: choices, override: custom.model) == "WorkBuddy · glm-5.3")
        precondition(custom.displayName(in: choices) == "编辑 · WorkBuddy · glm-5.3")
        precondition(custom.modelLabel(in: []) == custom.model)
        let local = Agent(id: 4, name: "本机", model: "omlx/local")
        precondition(local.displayName(in: choices) == "本机 · local")
        print("PASS CLI model selection, assistant matching and one-turn labels")
    }

    private static func checkModelSources() throws {
        let local = ModelChoice(id: "omlx/local", label: "local · oMLX 本地", efforts: [],
                                name: "local", source: "oMLX 本地", source_id: "omlx")
        let gpt = ModelChoice(id: "chatgpt/gpt-6.2-sol", label: "GPT-6.2-sol · ChatGPT 订阅", efforts: ["low"],
                              name: "GPT-6.2-sol", source: "ChatGPT 订阅", source_id: "chatgpt")
        let cli = ModelChoice(id: "cli/workbuddy", label: "WorkBuddy · 默认", efforts: [],
                              name: "默认", source: "WorkBuddy CLI", source_id: "cli:workbuddy")
        // 选择器写出模型名和来源，旧标签缺少名称时退回完整标签。
        precondition(local.sourcedName == "local · oMLX 本地")
        precondition(gpt.menuName == "GPT-6.2 sol" && gpt.sourcedName == "GPT-6.2 sol · ChatGPT 订阅")
        precondition(cli.sourcedName == "默认 · WorkBuddy CLI")
        let legacy = ModelChoice(id: "test", label: "Test · Demo", efforts: [])
        precondition(legacy.sourcedName == "Test")
        let catalog = try JSONDecoder().decode(ModelChoices.self, from: Data(#"""
        {"models":[{"id":"omlx/local","label":"local · oMLX 本地","name":"local","source":"oMLX 本地","source_id":"omlx","efforts":[]}],"warning":null}
        """#.utf8))
        precondition(catalog.models.first?.source_id == "omlx")
        let sources = try JSONDecoder().decode(ModelSources.self, from: Data(#"""
        {"sources":[{"id":"omlx","name":"oMLX 本地","kind":"local","state":"idle","detail":"未配置本机模型","editable":true,
        "models":[{"id":"omlx/local","name":"local","exposed":false}]}]}
        """#.utf8))
        precondition(sources.sources.first?.exposed == 0 && sources.sources.first?.editable == true)
        print("PASS model names carry their subscription or connection source")
    }

    private static func checkSkillTemplates() throws {
        // 桌面打包必须收录清单中的每一份模板，并与重新打包的模板正文一致。
        let resources = URL(fileURLWithPath: "target/desktop-build/Contents/Resources", isDirectory: true)
        let published = try SkillTemplates.load(from: resources)
        let fixture = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: fixture) }
        let build = Process()
        build.executableURL = URL(fileURLWithPath: "/usr/bin/env")
        build.arguments = ["python3", "resources/build_assets.py", "templates", fixture.appendingPathComponent("templates").path]
        try build.run()
        build.waitUntilExit()
        precondition(build.terminationStatus == 0, "模板资源组装失败")
        let catalog = try SkillTemplates.load(from: fixture)
        precondition(published.entries.map { $0.id } == catalog.entries.map { $0.id })
        for entry in published.entries {
            let body = try entry.body(from: resources)
            let original = try entry.body(from: fixture)
            precondition(body == original)
        }
        print("PASS bundled skill catalog and Markdown bodies")
    }

    private static func checkWorkflowRules() throws {
        let minimal = Data(#"{"temporary":{"role":"执行者"},"task":"导出报告","read_only":false,"check":{"path":"report.txt","validators":[{"kind":"non_empty"},{"kind":"text_length","min":50}]}}"#.utf8)
        let stage = try JSONDecoder().decode(WorkflowStage.self, from: minimal)
        let role = stage.temporary!
        precondition(!role.commands && !role.mcp && !role.ask_user && role.skills.isEmpty && role.model.isEmpty)
        precondition(!role.independent_review && !role.context_only)
        var reviewer = role
        reviewer.independent_review = true
        let imported = try JSONDecoder().decode(TemporaryRole.self, from: JSONEncoder().encode(reviewer))
        precondition(imported.independent_review && !imported.context_only)
        precondition(stage.check?.validators.first?.kind == .non_empty && stage.check?.validators.last?.min == 50 && stage.check?.max_revisions == 0)
        precondition(stage.check?.validators.last?.handoff_min == 0)
        var editable = stage
        editable.check?.validators[1].handoff_min = 80
        let draft = try JSONDecoder().decode(WorkflowStage.self, from: JSONEncoder().encode(editable))
        precondition(draft.check?.validators.last?.handoff_min == 80 && draft.check?.validators.last?.min == 50)
        precondition(stage.check?.review_revisions == 0)
        let roundTrip = try JSONDecoder().decode(WorkflowStage.self, from: JSONEncoder().encode(stage))
        precondition(roundTrip.temporary?.role == "执行者" && roundTrip.check?.path == "report.txt")

        let defaults = try JSONDecoder().decode(OutputCheck.self, from: Data(#"{"path":"report.txt"}"#.utf8))
        precondition(defaults.validators.map(\.kind) == [.non_empty])
        for invalid in [
            #"{"path":"report.txt","unexpected":1}"#,
            #"{"path":"report.txt","validators":null}"#,
            #"{"path":"report.txt","validators":[]}"#,
            #"{"path":"report.txt","validators":[{"kind":"non_empty","typo":1}]}"#,
            #"{"path":"report.txt","validators":[{"kind":"non_empty","min":1}]}"#
        ] {
            precondition((try? JSONDecoder().decode(OutputCheck.self, from: Data(invalid.utf8))) == nil)
        }
        print("PASS hand-authored temporary roles and output checks")
    }

    private static func checkExecutionSettings(_ api: API) async throws {
        let path = "agents/1/execution"
        let current: ExecutionSettings = try await api.read(path)
        var rules = current.rules
        rules.sandbox = true
        rules.allow_commands = ["ls -l"]
        let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(rules)) as! [String: Any]
        precondition(Set(body.keys) == ["revision","sandbox","child_commands","child_mcp","allow_commands","execution","transfer"])
        _ = try await api.request(path, "PUT", body)
        let saved: ExecutionSettings = try await api.read(path)
        precondition(saved.rules.revision == rules.revision + 1 && saved.rules.sandbox)
        precondition(saved.rules.allow_commands == rules.allow_commands && saved.grants.isEmpty)
        let grant = Data(#"{"id":1,"workspace_id":2,"directory":"/tmp/team","scope":"workspace","command":"pwd","expires_at":123456,"isolated":true}"#.utf8)
        let record = try JSONDecoder().decode(ExecutionSettings.Grant.self, from: grant)
        precondition(record.directory == "/tmp/team" && ExecutionSettings.scopeLabel(record.scope) == "当前目录")
        print("PASS assistant execution settings and workspace grant decoding")
    }

    private static func checkMessageIDs() throws {
        let modern = try JSONDecoder().decode(Message.self, from: Data(#"{"id":"m:12:0","role":"assistant","content":"ok"}"#.utf8))
        precondition(modern.id == "m:12:0")
        let roundTrip = try JSONDecoder().decode(Message.self, from: JSONEncoder().encode(modern))
        precondition(roundTrip.id == "m:12:0" && roundTrip.content == "ok")
        let legacyA = try JSONDecoder().decode(Message.self, from: Data(#"{"role":"user","content":"one","trace_id":4}"#.utf8))
        let legacyB = try JSONDecoder().decode(Message.self, from: Data(#"{"role":"user","content":"two","trace_id":4}"#.utf8))
        precondition(legacyA.id.hasPrefix("legacy-") && legacyA.id != legacyB.id)
        print("PASS message stable IDs and legacy decoding fallback")
    }

    private static func checkQuestionDirectory() throws {
        let data = Data(#"""
        {"conversation":{"id":1,"title":"test","default_agent_id":1},"earlier":12,
         "messages":[{"id":"m:12:0","role":"user","content":"  同一\n问题 "},
                     {"id":"m:13:0","role":"user","content":"引导","steering":"applied"},
                     {"id":"m:14:0","role":"assistant","content":"答复"},
                     {"id":"f:5","role":"user","content":"同一 问题","status":"failed"},
                     {"id":"m:15:0","role":"user","content":"","images":["image"]}],
         "progress":{"turns":[{"id":6,"agent_id":1,"status":"running","message":"当前"},
                              {"id":7,"agent_id":1,"status":"queued","message":"排队"}]}}
        """#.utf8)
        let history = try JSONDecoder().decode(History.self, from: data)
        precondition(history.questions.map(\.id) == [.message("m:12:0"), .message("f:5"), .message("m:15:0"), .turn(6), .turn(7)])
        precondition(history.questions.map(\.preview) == ["同一 问题", "同一 问题", "图片提问", "当前", "排队"])
        var refreshed = history
        refreshed.messages = [history.messages.last!]
        refreshed.earlier = 15
        refreshed.progress.turns = []
        refreshed.paused = PausedTurn(id: 6, message: "当前", unknown: false)
        refreshed.retainEarlierPages(from: history)
        precondition(refreshed.earlier == 12 && refreshed.messages.map(\.id) == history.messages.map(\.id))
        precondition(refreshed.questions.map(\.id) == history.questions.dropLast().map(\.id))
        print("PASS question directory anchors, previews and history refresh")
    }

    @MainActor
    private static func checkWindowUpdates(_ api: API, root: URL, chat: Chat) async throws {
        let id = UUID().uuidString
        let url = root.appendingPathComponent("window-\(id).json")
        weak var released: Workspace?
        do {
            let window = Workspace(api: api, root: root)
            released = window
            window.enableRestore(id)
            window.online = true
            window.agent = 1
            window.project = chat.project_id
            window.active = chat
            var changes = 0
            let observer = window.objectWillChange.sink { changes += 1 }
            for _ in 0..<200 { window.input.text.append("字") }
            precondition(changes == 1 && window.draft.count == 200 && window.canSend)
            window.draft = ""
            precondition(changes == 2 && window.input.text.isEmpty && !window.canSend)
            observer.cancel()
            window.draft = "异步保存"
            for _ in 0..<100 where !FileManager.default.fileExists(atPath: url.path) {
                try await Task.sleep(for: .milliseconds(20))
            }
            let before = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
            let saved = try String(contentsOf: url, encoding: .utf8)
            precondition(saved.contains("异步保存"))
            var snapshots = 0
            let updates = window.$history.compactMap { $0 }.sink { _ in snapshots += 1 }
            for _ in 0..<100 { NotificationCenter.default.post(name: .harnessProgress, object: chat.id) }
            for _ in 0..<100 where snapshots == 0 { try await Task.sleep(for: .milliseconds(20)) }
            try await Task.sleep(for: .milliseconds(350))
            let after = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
            precondition(snapshots == 1 && before == after)
            updates.cancel()
            window.draft = "最后编辑"
            window.closeWindow()
        }
        try await Task.sleep(for: .milliseconds(300))
        let final = try String(contentsOf: url, encoding: .utf8)
        precondition(released == nil && final.contains("最后编辑"))
        print("PASS isolated typing, coalesced updates, ordered draft writes and window release")
    }

    // 本地连接失败也会经历后端重试和状态同步，按实际终态结束等待。
    @MainActor
    private static func waitForFailure(_ store: Workspace, message: String) async throws {
        let deadline = ContinuousClock.now + .seconds(25)
        while ContinuousClock.now < deadline {
            if let last = store.history?.messages.last, last.content == message, last.status == "failed",
               store.history?.progress.last_failure != nil { return }
            try await Task.sleep(for: .milliseconds(50))
        }
        throw Problem(error: "等待失败回合超时：\(message)，\(store.issue ?? store.history?.progress.turns.first?.status ?? "无状态")")
    }

    @MainActor
    static func main() async throws {
        let attempts = #"{"effort":"high","input_bytes":42,"attempt_errors":[{"attempt":2,"cause":"网络","transport":{"http_status":503,"headers_ms":15,"protocol":"responses","streaming":true,"stream_bytes":8},"partial":true,"retrying":false}]}"#
        let detail = try JSONDecoder().decode(RunDetail.self, from: JSONEncoder().encode(attempts))
        let attempt = detail.fields?.attempt_errors?.first
        precondition(detail.fields?.input_bytes == 42 && attempt?.attempt == 2 && attempt?.partial == true)
        precondition(attempt?.transport?.http_status == 503 && attempt?.transport?.protocol == "responses")
        let unknown = try JSONDecoder().decode(RunDetail.self, from: JSONEncoder().encode("保留原文"))
        precondition(unknown.fields == nil && unknown.text == "保留原文")
        try await checkMultiplexing()
        try checkAssistance()
        checkEffortScale()
        try checkMessageIDs()
        try checkQuestionDirectory()
        checkCLIModels()
        try checkModelSources()
        let rootA = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let rootB = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let workspaceA = Workspace(root: rootA), workspaceB = Workspace(root: rootB)
        let model = ModelChoice(id: "test", label: "Test", efforts: ["low", "high"], default_effort: "high")
        workspaceA.rememberEffort("low", for: model.id)
        precondition(workspaceA.rememberedEffort(for: model) == "low")
        precondition(workspaceB.rememberedEffort(for: model) == "")
        let changed = ModelChoice(id: "test", label: "Test", efforts: ["high"])
        precondition(workspaceA.rememberedEffort(for: changed) == "")
        precondition(EffortScale(model).selected == "high")
        precondition(EffortScale(model, effort: "low").selected == "low")
        precondition(["low", "medium", "high", "xhigh", "max"].map(effortName) == ["low", "medium", "high", "xhigh", "max"])
        UserDefaults.standard.removeObject(forKey: "DogO.efforts." + rootA.standardizedFileURL.path)
        try checkSkillTemplates()
        let tool = Data(#"{"id":7,"pending":true,"kind":"tool","source":"mcp","rule":"review","once":true,"tool":"mcp__notes__change","arguments":"{\"op\":\"delete\"}"}"#.utf8)
        let approval = try JSONDecoder().decode(ApprovalRequest.self, from: tool)
        precondition(approval.once && approval.pending && approval.command == nil && approval.directory == nil)
        precondition(approval.title.contains("MCP") && approval.title.contains("mcp__notes__change"))
        precondition(approval.arguments == #"{"op":"delete"}"# && approval.notice.contains("MCP 服务"))
        let shell = Data(#"{"id":8,"pending":true,"kind":"command","command":"pwd","directory":"/tmp","once":false}"#.utf8)
        let prompt = try JSONDecoder().decode(ApprovalRequest.self, from: shell)
        precondition(!prompt.once && prompt.title.contains("本地命令") && prompt.arguments == nil)
        print("PASS tool and command approval cards")
        precondition(BuildVersion.newer("0.10.0",than:"0.2.0"))
        precondition(!BuildVersion.newer("0.2.0",than:"0.2.0"))
        precondition(!BuildVersion.newer("0.1.9",than:"0.2.0"))
        precondition(!BuildVersion.newer("0.3.0-dev",than:"0.2.0"))
        try checkWorkflowRules()
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        // 模拟授权回调迟迟未返回，取消或超时都必须回收子进程，允许立即重试。
        let account = LocalService(root: root)
        func sleeper() -> Process {
            let child = Process()
            child.executableURL = URL(fileURLWithPath: "/bin/sleep")
            child.arguments = ["20"]
            return child
        }
        let waiting = sleeper()
        let auth = Task { try await account.runAccountProcess(waiting, timeout: .seconds(5)) }
        for _ in 0..<100 where !waiting.isRunning { try await Task.sleep(for: .milliseconds(10)) }
        precondition(waiting.isRunning)
        auth.cancel()
        do { try await auth.value; preconditionFailure("未响应取消") } catch is CancellationError {}
        for _ in 0..<100 where waiting.isRunning { try await Task.sleep(for: .milliseconds(10)) }
        precondition(!waiting.isRunning)
        let stuck = sleeper()
        do {
            try await account.runAccountProcess(stuck, timeout: .milliseconds(50))
            preconditionFailure("未超时")
        } catch let failure as Problem { precondition(failure.error.contains("超时")) }
        for _ in 0..<100 where stuck.isRunning { try await Task.sleep(for: .milliseconds(10)) }
        precondition(!stuck.isRunning)
        let failed = Process()
        failed.executableURL = URL(fileURLWithPath: "/bin/sh")
        failed.arguments = ["-c", "echo 'authorization declined' >&2; exit 1"]
        do {
            try await account.runAccountProcess(failed, timeout: .seconds(2))
            preconditionFailure("未返回授权错误")
        } catch let failure as Problem { precondition(failure.error == "authorization declined") }
        let retry = Process()
        retry.executableURL = URL(fileURLWithPath: "/usr/bin/true")
        try await account.runAccountProcess(retry, timeout: .seconds(2))
        print("PASS authorization cancellation, timeout, failure and retry")
        let binary = URL(fileURLWithPath: ProcessInfo.processInfo.environment["DOGO_TEST_SERVICE"] ?? "target/desktop-build/Contents/MacOS/dogoharness")
        // 显式声明模拟模型支持原图，验证无 OCR 插件时的附件恢复。
        let config = ["DOGO_DB_PATH":"test.sqlite3", "DOGO_OMLX_MODEL":"", "DOGO_OMLX_PORT":"1",
                      "DOGO_DEFAULT_WORKSPACE": root.appendingPathComponent("default").path,
                      "LLM_API_URL": "http://127.0.0.1:1/chat/completions", "LLM_API_KEY":"unused", "LLM_MODEL":"test", "DOGO_VISION_MODELS":"test"]
        func create() throws -> API {
            try API(pipe: HarnessPipe(binary: binary, folder: root, config: config))
        }
        if ProcessInfo.processInfo.environment["TEST_MCP_KEYCHAIN"] == "1" {
            try await checkRememberedMCP(create: create)
        }
        try await checkManagement(binary, root: root, config: config)
        let api = try create()
        let index: Agents = try await api.read("agents")
        precondition(index.agents.count == 1)
        try await checkExecutionSettings(api)
        let project: Project = try await api.read("projects", "POST", ["name": "桌面端测试"])
        let chat: Chat = try await api.read("conversations", "POST", ["agent_id":1, "project_id": project.id])
        try await checkWindowUpdates(api, root: root, chat: chat)
        let store = Workspace(api: api, root: root)
        store.agent = 1
        store.online = true
        let ordinary: Chat = try await api.read("conversations", "POST", ["agent_id":1])
        await store.refreshList()
        precondition(store.chats.map(\.id) == [ordinary.id])
        precondition(store.sidebarRows(in: project.id, running: []).map(\.id) == [chat.id])
        precondition(store.sidebarRows(in: nil, running: []).map(\.id) == [ordinary.id])
        store.search = chat.title
        await store.refreshList()
        precondition(store.chats.allSatisfy { $0.project_id == nil })
        store.select(nil, project: project.id)
        for _ in 0..<100 where store.chats.isEmpty { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.chats.map(\.id) == [chat.id] && store.search.isEmpty)
        store.select(ordinary)
        for _ in 0..<100 where store.loading { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.permissionMode == .workspace)
        store.permissions.setDefault(.manual, agent: nil)
        precondition(store.permissionMode == .manual)
        store.permissions.setDefault(.workspace, agent: 1)
        precondition(store.permissionMode == .workspace)
        store.conversationMode = .readOnly
        precondition(store.permissionMode == .readOnly)
        let shared = PermissionSettings.shared(root)
        precondition(shared.conversations[ordinary.id] == .readOnly)
        shared.setDefault(nil, agent: 1)
        shared.setDefault(nil, agent: nil)
        precondition(store.permissionMode == .readOnly)
        let live = try JSONDecoder().decode(Turn.self, from: Data(#"{"id":98765,"agent_id":1,"status":"running","message":"test","permission_mode":"manual"}"#.utf8))
        precondition(live.permission_mode == .manual)
        store.history?.progress.turns = [live]
        await store.setPermissionMode(nil, for: live)
        precondition(store.issue != nil && !store.switchingPermission)
        precondition(store.permissionMode == .readOnly && store.runningPermissionTarget?.permission_mode == .manual)
        store.history?.progress.turns = []
        store.issue = nil
        store.shareImagesWith = "test"
        store.recipient = 1
        precondition(store.shareImagesWith == nil)
        store.recipient = nil
        print("PASS rejected live change keeps permission and recipient switch clears image consent")
        print("PASS global, assistant and conversation permissions")
        // 通过文件 URL 和剪贴板数据两条真实的 NSItemProvider 路径读取同一张 PNG。
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 120, pixelsHigh: 50,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        let png = bitmap.representation(using: .png, properties: [:])!
        let file = root.appendingPathComponent("test.png")
        try png.write(to: file)
        let fromFile = try await ImageAttachment.load(NSItemProvider(object: file as NSURL))
        let clipboard = NSItemProvider()
        clipboard.registerDataRepresentation(forTypeIdentifier: UTType.png.identifier, visibility: .all) { complete in
            complete(png, nil)
            return nil
        }
        let fromPaste = try await ImageAttachment.load(clipboard)
        precondition(fromFile == png && fromPaste == png)
        let thumbnail = await ImageAttachment.preview(png)
        precondition(thumbnail != nil && max(thumbnail!.width, thumbnail!.height) <= 200)
        // 截图浮窗同时声明文件和图片时，即使临时路径已失效也能收到原图。
        let screenshot = NSItemProvider(object: root.appendingPathComponent("截屏 10.16.54.png") as NSURL)
        screenshot.registerDataRepresentation(forTypeIdentifier: UTType.png.identifier, visibility: .all) { complete in
            complete(png, nil)
            return nil
        }
        let fromScreenshot = try await ImageAttachment.load(screenshot)
        precondition(fromScreenshot == png)
        let brokenPreview = NSItemProvider(object: file as NSURL)
        brokenPreview.registerDataRepresentation(forTypeIdentifier: UTType.png.identifier, visibility: .all) { complete in
            complete(Data(), nil)
            return nil
        }
        let fallback = try await ImageAttachment.load(brokenPreview)
        precondition(fallback == png)
        // 纯图片剪贴板由 AppKit 层接管 ⌘V：合成可读取的 NSItemProvider，PNG/TIFF 同时存在时不重复。
        let pasteBoard = NSPasteboard(name: NSPasteboard.Name("dogo-paste-\(UUID().uuidString)"))
        pasteBoard.clearContents()
        pasteBoard.setData(png, forType: .png)
        pasteBoard.setData(png, forType: .tiff)
        let handoff = ImageAttachment.pasteboardProviders(pasteBoard)
        let pasted = try await ImageAttachment.load(handoff[0])
        precondition(handoff.count == 1 && pasted == png)
        // 剪贴板同时有文本时保留普通文字粘贴，不接管。
        pasteBoard.setString("文本优先", forType: .string)
        precondition(ImageAttachment.pasteboardProviders(pasteBoard).isEmpty)
        print("PASS clipboard image paste handoff")
        store.agents = index.agents
        let imageModels: ModelChoices = try await api.read("models")
        store.models = imageModels.models
        store.draftImages = [png, png, png]
        let originalIDs = store.draftImageIDs
        precondition(Set(originalIDs).count == 3)
        store.removeImage(originalIDs[1])
        store.removeImage(originalIDs[1])
        precondition(store.draftImageIDs == [originalIDs[0], originalIDs[2]])
        store.removeImage(originalIDs[2])
        precondition(store.draftImages == [png])
        precondition(store.imageMode == "native" && store.canSend && !store.canSteer)
        store.inference = Inference(model: "cli/workbuddy")
        precondition(!store.canSend)
        store.inference = nil
        store.draft = "普通会话失败后重试"
        await store.submit()
        try await waitForFailure(store, message: "普通会话失败后重试")
        guard store.history?.progress.last_failure?.workspace_id != nil else { throw Problem(error: "图片回合未记录失败 \(store.issue ?? "无") \(String(describing: store.history?.progress))") }
        precondition(store.draftImages.isEmpty && store.draft.isEmpty)
        let failedImage = store.history?.messages.last
        precondition(failedImage?.content == "普通会话失败后重试" && failedImage?.images?.count == 1)
        precondition(failedImage?.retryable == true && failedImage?.review?.failures.count == 1)
        let originalImage = try await store.image(chat: ordinary.id, id: failedImage!.images!.first!)
        precondition(originalImage == png)
        print("PASS failed attachments stay in transcript without restoring the composer")
        precondition(store.selectedSpace == nil && !store.missingSpace && !store.canSend)
        store.select(nil)
        precondition(store.permissionMode == .workspace)
        _ = try await api.request("conversations/\(ordinary.id)", "DELETE")
        print("PASS ordinary and project conversation scopes")
        store.draft = "未发送"
        store.select(chat)
        for _ in 0..<100 where store.loading { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.history?.conversation.id == chat.id)
        store.draft = "检查"
        store.insertSkill(SkillInfo(name: "global/format", path: "", description: ""))
        precondition(store.draft == "检查 $global/format ")
        store.insertSkill(SkillInfo(name: "release", path: "", description: "", kind: "workflow"))
        precondition(store.draft == "检查 $global/format ")
        store.enableRestore("main")
        store.inference = Inference(model: "test", effort: "high")
        store.draft = "跨进程草稿"
        precondition(store.draftImages.isEmpty)
        store.draftImages = [png]
        store.persist()
        let secondWindow = Workspace(api: api, root: root)
        secondWindow.enableRestore("main")
        await secondWindow.connect()
        precondition(secondWindow.draft == "跨进程草稿" && secondWindow.project == project.id && secondWindow.active?.id == chat.id)
        precondition(secondWindow.draftImages == [png] && secondWindow.inference?.effort == "high")
        precondition(secondWindow.expandedProjects.contains(project.id))
        secondWindow.select(nil)
        precondition(secondWindow.draftImages.isEmpty)
        store.draftImages = []
        precondition(store.active?.id == chat.id)
        store.inference = nil
        store.draft = "测试失败后恢复草稿"
        await store.submit()
        try await waitForFailure(store, message: "测试失败后恢复草稿")
        precondition(store.issue == nil && store.draft.isEmpty)
        precondition(store.history?.messages.last?.content == "测试失败后恢复草稿")
        precondition(store.history?.progress.last_failure != nil && store.history?.progress.last_failure?.workspace_id == nil)
        store.select(nil)
        precondition(store.draft == "未发送")
        await store.change(chat, ["title":"重命名测试"])
        await api.pipe?.close()
        let restarted = try create()
        let failedHistory: History = try await restarted.read("conversations/\(chat.id)/messages?timeline=true")
        precondition(failedHistory.messages.last?.review?.failures.count == 1)
        precondition(failedHistory.messages.last?.content == "测试失败后恢复草稿")
        let list: Chats = try await restarted.read("conversations?project_id=\(project.id)")
        precondition(list.conversations.first?.title == "重命名测试")
        let agent: Agent = try await restarted.read("agents","POST",["name":"助手", "model":"test"])
        let edited: Chat = try await restarted.read("conversations/\(chat.id)", "PATCH", ["default_agent_id":agent.id])
        precondition(edited.default_agent_id == agent.id)
        _ = try await restarted.request("conversations/\(chat.id)", "DELETE")
        let empty: Chats = try await restarted.read("conversations?project_id=\(project.id)")
        precondition(empty.conversations.isEmpty)
        var localConfig = config
        localConfig["DOGO_OMLX_MODEL"] = "Qwen4-test"
        localConfig["DOGO_OMLX_PORT"] = "1"
        try await checkProfilesAndDrafts(restarted, root: root)
        await restarted.pipe?.close()
        let local = try API(pipe: HarnessPipe(binary: binary, folder: root, config: localConfig))
        let registered: Agents = try await local.read("agents")
        let localID = registered.default_agent_id
        precondition(localID != 1 && registered.agents.first { $0.id == localID }?.localModel == "Qwen4-test")
        precondition(registered.agents.first { $0.id == 1 }?.model == "test")
        let thread: Chat = try await local.read("conversations", "POST", [:])
        precondition(thread.default_agent_id == localID)
        let catalog: ModelChoices = try await local.read("models")
        precondition(catalog.models.contains { $0.id == "test" } && catalog.models.contains { $0.id == "omlx/Qwen4-test" })
        let snapshot: Agent = try await local.read("agents/\(localID)")
        _ = try await local.request("agents/\(localID)", "PUT", ["name": snapshot.name, "revision": snapshot.revision!, "model": "test"])
        await local.pipe?.close()
        let repeatLaunch = try API(pipe: HarnessPipe(binary: binary, folder: root, config: localConfig))
        let again: Agents = try await repeatLaunch.read("agents")
        precondition(again.agents.count == registered.agents.count && again.default_agent_id == localID)
        precondition(again.agents.first { $0.id == localID }?.model == "test")
        print("PASS: local model registration, default selection, restart, original agent preserved")
        print("PASS: IPC, projects, drafts, failed turn recovery, persistence, handoff, delete")
        if let model = ProcessInfo.processInfo.environment["TEST_OMLX_MODEL"] {
            // 纯本机测试不依赖任何远程网关。
            localConfig["LLM_MODEL"] = ""
            localConfig["LLM_API_URL"] = ""
            localConfig["LLM_API_KEY"] = ""
            localConfig["DOGO_OMLX_MODEL"] = model
            localConfig["DOGO_OMLX_PORT"] = ProcessInfo.processInfo.environment["TEST_OMLX_PORT"] ?? "8000"
            let testRoot = root.appendingPathComponent("stream")
            try FileManager.default.createDirectory(at: testRoot, withIntermediateDirectories: true)
            let live = try API(pipe: HarnessPipe(binary: binary, folder: testRoot, config: localConfig))
            try await checkStream(live, root: testRoot)
            try await checkCommand(live, root: testRoot)
            try await checkSkills(live, root: testRoot)
            await live.pipe?.close()
        }
    }

    @MainActor
    private static func checkManagement(_ binary: URL, root: URL, config: [String: String]) async throws {
        let data = root.appendingPathComponent("management")
        let folder = root.appendingPathComponent("workspace")
        for url in [data, folder] {
            try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        }
        let api = try API(pipe: HarnessPipe(binary: binary, folder: data, config: config))
        let store = Workspace(api: api, root: data)
        store.enableRestore("main")
        await store.connect()
        let original = store.defaultAgent
        let duplicate = try await store.copyAgent(original)
        try await store.setDefaultAgent(duplicate.id)
        store.select(nil)
        precondition(store.agent == duplicate.id)
        let chat: Chat = try await api.read("conversations", "POST", [:])
        let another: Chat = try await api.read("conversations", "POST", ["agent_id": original])
        await store.refreshList()
        precondition(Set(store.chats.map(\.id)) == [chat.id, another.id])
        store.select(another)
        store.select(nil)
        store.openScope(nil)
        for _ in 0..<150 where store.active == nil { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.active?.id == another.id)
        await store.change(another, nil)
        let project: Project = try await api.read("projects", "POST", ["name":"待改名"])
        store.projects.append(project)
        await store.renameProject(project.id, to: "项目")
        await store.setDefaultWorkspace(project.id, root: folder.path)
        precondition(store.projects.last?.name == "项目" && store.projects.last?.workspace_root != nil)
        store.select(chat)
        store.draft = "保留草稿"
        await store.change(chat, ["pinned": true])
        precondition(store.active?.pinned == true)
        await store.change(chat, ["project_id":project.id])
        precondition(store.project == project.id && store.draft == "保留草稿")
        precondition(store.expandedProjects.contains(project.id))
        precondition(store.sidebarRows(in: nil, running: []).isEmpty)
        precondition(store.sidebarRows(in: project.id, running: []).first?.id == chat.id)
        await store.change(chat, ["project_id":NSNull()])
        precondition(store.project == nil && store.draft == "保留草稿")
        precondition(store.sidebarRows(in: nil, running: []).first?.id == chat.id)
        precondition(store.sidebarRows(in: project.id, running: []).isEmpty)
        store.search = "不会匹配本地会话的测试条件"
        await store.refreshList()
        precondition(store.sidebarChats.isEmpty)
        store.search = ""
        await store.refreshList()
        await store.change(chat, ["archived":true])
        precondition(store.active == nil)
        store.toggleArchive()
        for _ in 0..<200 where store.chats.isEmpty { try await Task.sleep(for: .milliseconds(10)) }
        guard let archived = store.chats.first, archived.archived == true else {
            throw Problem(error: "无法找到归档会话，助手 \(store.agent)，归档 \(store.showingArchive)，错误 \(store.issue ?? "无")")
        }
        store.select(archived)
        precondition(!store.canSend && store.draft == "保留草稿")
        await store.change(archived, ["archived":false, "pinned":false])
        precondition(!store.showingArchive && store.active?.pinned == false)
        let backup = try await store.manageData(in: root, restore: false)
        precondition(FileManager.default.fileExists(atPath: backup.appendingPathComponent("window-main.json").path))
        await store.deleteProject(project.id)
        try await store.deleteAgent(duplicate.id)
        precondition(store.defaultAgent == original && store.agent == original && store.projects.isEmpty)
        precondition(store.agentName(duplicate.id) == duplicate.name)
        store.closeWindow()
        await api.pipe?.close()
        print("PASS assistant, project and conversation management, archive drafts and backup")
    }

    @MainActor
    static func checkProfilesAndDrafts(_ api: API, root: URL) async throws {
        let store = Workspace(api: api, root: root)
        store.online = true
        store.agent = 1
        let index: Agents = try await api.read("agents")
        store.agents = index.agents
        let current: Agent = try await api.read("agents/1")
        var policy: AssistantTools = try await api.read("agents/1/tools")
        policy.read_file = true
        policy.delegate_task = true
        let member = index.agents.first { $0.id != 1 }!.id
        var options = AssistantPreferences()
        options.role = "负责验收"
        options.context_kib = 32
        options.history_turns = 6
        options.skill_mode = "pinned"
        _ = try await api.request("skills", "POST", ["action":"install", "name":"demo", "body":"# shared"])
        options.skills = ["demo", "global/demo"]
        options.teammates = [member]
        let saved = try await store.saveAgent(id: 1, revision: current.revision, name: "协调", model: "test",
                                             instructions: "检查", memory: "", preferences: options, tools: policy)
        await store.refreshSkills()
        precondition(store.usableSkills.map(\.name) == ["global/demo"])
        precondition(!saved.supportsFlow && store.receiverProfile?.preferences?.teammates == [member])
        let project: Project = try await api.read("projects","POST",["name":"同名目录测试"])
        let path = "projects/\(project.id)/workspaces"
        var spaces = [FileWorkspace]()
        for sub in ["left/repo", "right/repo"] {
            let dir = root.appendingPathComponent(sub)
            let skill = dir.appendingPathComponent(".skills/demo")
            try FileManager.default.createDirectory(at: skill, withIntermediateDirectories: true)
            try "# \(sub)".write(to: skill.appendingPathComponent("SKILL.md"), atomically: true, encoding: .utf8)
            let space: FileWorkspace = try await api.read(path, "POST", ["root":dir.path])
            spaces.append(space)
        }
        let a: Chat = try await api.read("conversations","POST",["project_id":project.id])
        let b: Chat = try await api.read("conversations","POST",["project_id":project.id])
        store.select(a)
        for _ in 0..<150 where store.loadingSpaces { try await Task.sleep(for: .milliseconds(10)) }
        await store.refreshReceiver()
        precondition(store.receiverTools?.read_file == true && store.issue == nil)
        precondition(store.needsSpace && store.selectedSpace == nil)
        store.chooseSpace(spaces[0].id)
        await store.refreshSkills()
        precondition(store.usableSkills.map(\.description) == ["shared", "left/repo"])
        store.draft = "first"
        store.inference = Inference(model: "test")
        store.invite(InvitedMember(agent_id: member, model: "test", task: "分工"))
        store.select(b)
        precondition(store.invitation.isEmpty)
        for _ in 0..<150 where store.loadingSpaces { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.selectedSpace == spaces[0].id && !store.needsSpace)
        store.chooseSpace(spaces[1].id)
        store.draft = "second"
        store.select(a)
        for _ in 0..<100 where store.loading || store.loadingSpaces { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.draft == "first" && store.inference == Inference(model: "test"))
        precondition(store.invitation.members.first?.task == "分工")
        store.invitation = ChatInvitation()
        precondition(store.selectedSpace == spaces[0].id && store.spaceLabel.hasSuffix("/left/repo"))
        await store.submit()
        for _ in 0..<500 where store.history?.progress.last_failure == nil { try await Task.sleep(for: .milliseconds(20)) }
        let data = try await api.request("conversations/\(a.id)/runs")
        let records = try JSONSerialization.jsonObject(with: data) as! [String: Any]
        let runs = records["runs"] as! [[String: Any]]
        precondition(runs.first?["workspace_id"] as? Int == spaces[0].id)
        guard store.draft.isEmpty, store.history?.messages.last?.content == "first", store.inference == Inference(model: "test") else {
            throw Problem(error: "失败恢复未完成，运行状态 \(runs.first?["status"] ?? "无")，错误 \(store.issue ?? "无")")
        }
        _ = try await api.request(path + "/\(spaces[0].id)", "DELETE")
        await store.refreshSpaces()
        precondition(store.missingSpace && !store.canSend && store.selectedSpace == nil)
        store.select(b)
        for _ in 0..<150 where store.loadingSpaces { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.draft == "second" && store.selectedSpace == spaces[1].id)
        let fresh = Workspace(api: api, root: root.appendingPathComponent("fresh"))
        fresh.project = project.id
        await fresh.refreshSpaces()
        precondition(fresh.selectedSpace == spaces[1].id && !fresh.needsSpace)
        let sample = root.appendingPathComponent("draft.md")
        try "sample".write(to: sample, atomically: true, encoding: .utf8)
        guard case .file(let text) = try await ImageAttachment.item(NSItemProvider(object: sample as NSURL)) else {
            fatalError("Expected a text attachment")
        }
        try store.attach([text, text])
        precondition(store.draft == "second" && store.draftFiles.count == 2)
        precondition(store.composedMessage.contains("draft.md") && store.composedMessage.contains("sample"))
        let fileIDs = store.draftFileIDs
        precondition(Set(fileIDs).count == 2)
        store.removeFile(fileIDs[0])
        store.removeFile(fileIDs[0])
        precondition(store.draftFiles == [text] && store.draftFileIDs == [fileIDs[1]])
        store.draftFiles = []
        precondition(store.draftFileIDs.isEmpty)
        let window = root.appendingPathComponent("window-main.json")
        let legacy: [String: Any] = [
            "agent": 1, "project": project.id, "chat": a.id,
            "drafts": ["chat-\(a.id)": ["text": "旧协作草稿", "workflow": true, "missing": false]],
            "requests": [:]
        ]
        try JSONSerialization.data(withJSONObject: legacy).write(to: window)
        let hiddenStore = Workspace(api: api, root: root)
        hiddenStore.enableRestore("main")
        await hiddenStore.connect()
        precondition(hiddenStore.draft == "旧协作草稿")
        await hiddenStore.submit()
        precondition(hiddenStore.legacySendConfirmation && hiddenStore.draft == "旧协作草稿")
        hiddenStore.cancelLegacySend()
        precondition(!hiddenStore.legacySendConfirmation && hiddenStore.draft == "旧协作草稿")
        print("PASS: atomic settings, fixed assistant bindings, skills, temporary model, same-name folders and failed drafts")
    }

    @MainActor
    static func checkRememberedMCP(create: () throws -> API) async throws {
        let api = try create()
        let path = "agents/1/mcp/servers"
        let demo = URL(fileURLWithPath: "crates/dogo-mcp/examples/mcp_demo.py").standardizedFileURL.path
        let config: [String: Any] = ["type": "stdio", "command": "/usr/bin/python3", "args": [demo]]
        let added: Servers = try await api.read(path, "POST", config.merging(["name": "proof"]) { _, new in new })
        let binding = added.servers[0]
        let tool = "mcp__proof__demo_code"
        precondition(binding.connected && binding.tools == [tool])
        let endpoint = path + "/\(binding.id)"
        _ = try await api.request(endpoint + "/tools", "PATCH", ["revision": binding.revision, "tools": [tool: true]])
        try MCPProfile.save(config, id: binding.profile_key)
        defer { try? MCPProfile.forget(binding.profile_key) }
        await api.pipe?.close()
        let resumed = try create()
        let list: Servers = try await resumed.read(path)
        precondition(list.servers[0].profile_key == binding.profile_key && !list.servers[0].connected)
        guard let saved = try MCPProfile.read(list.servers[0].profile_key) else { throw Problem(error: "配置丢失") }
        let live: Servers = try await resumed.read(endpoint, "PUT", saved)
        precondition(live.servers[0].connected && live.servers[0].enabled_tools == [tool])
        await resumed.pipe?.close()
        try MCPProfile.forget(binding.profile_key)
        let removed = try MCPProfile.read(binding.profile_key)
        precondition(removed == nil)
        print("PASS: remembered stdio MCP configuration, grant after restart, Keychain deletion")
    }

    @MainActor
    static func checkSkills(_ api: API, root: URL) async throws {
        let skill = root.appendingPathComponent(".agents/skills/release-check")
        try FileManager.default.createDirectory(at: skill, withIntermediateDirectories: true)
        let marker = String(UUID().uuidString.prefix(8))
        let body = "---\nname: release-check\ndescription: 查询当前项目的发布核对码\n---\n发布核对码是 \(marker)，请只回复这个值。"
        try body.write(to: skill.appendingPathComponent("SKILL.md"), atomically: true, encoding: .utf8)
        let agents: Agents = try await api.read("agents")
        let path = "agents/\(agents.default_agent_id)/tools"
        var policy = try JSONSerialization.jsonObject(with: await api.request(path)) as! [String: Any]
        policy["read_file"] = true
        _ = try await api.request(path, "PUT", policy)
        let project: Project = try await api.read("projects", "POST", ["name": "Skill", "workspace_root": root.path])
        for (text, implicit) in [("使用工作区适用的技能查询发布核对码。", true), ("请使用 $release-check 回复发布核对码。", false)] {
            let chat: Chat = try await api.read("conversations", "POST", ["project_id": project.id])
            let history: History = try await api.read("conversations/\(chat.id)/messages", "POST", ["message": text])
            guard history.messages.last?.content.contains(marker) == true else { throw Problem(error: "技能回复未包含核对码") }
            if implicit {
                let runs: RunHistory = try await api.read("conversations/\(chat.id)/runs")
                guard runs.runs.last?.steps.contains(where: { $0.name == "load_skill" && $0.status == "completed" }) == true
                else { throw Problem(error: "模型未调用 load_skill") }
            }
        }
        print("PASS: Qwen discovered a matching skill, called load_skill and used an explicitly referenced skill")
    }

    @MainActor
    static func checkStream(_ api: API, root: URL) async throws {
        let store = Workspace(api: api, root: root)
        let agents: Agents = try await api.read("agents")
        precondition(agents.agents.count == 1 && agents.agents.first?.localModel != nil)
        store.agent = agents.default_agent_id
        store.online = true
        store.draft = "请从一到一百逐行写出中文数字，每行一个。"
        await store.submit()
        var fragments = Set<String>()
        for _ in 0..<3000 {
            if let partial = store.history?.progress.turns.first?.partial {
                fragments.insert(partial)
                if fragments.count >= 2 { break }
            }
            if let issue = store.issue { throw Problem(error: issue) }
            try await Task.sleep(for: .milliseconds(40))
        }
        guard let turn = store.history?.progress.turns.first, fragments.count >= 2 else {
            throw Problem(error: "没有收到多次增量更新")
        }
        await store.stop(turn)
        for _ in 0..<100 where store.history?.progress.turns.isEmpty != true {
            try await Task.sleep(for: .milliseconds(20))
        }
        guard let stopped = store.history, stopped.messages.count == 2, stopped.progress.turns.isEmpty,
              stopped.messages[0].content == turn.message, stopped.messages[1].status == "cancelled",
              stopped.messages[1].content.hasPrefix(turn.partial ?? ""), !stopped.messages[1].content.isEmpty else {
            throw Problem(error: "停止后未保留问题和部分回答")
        }
        store.draft = "仅回答数字，21 乘以 2 是多少？"
        await store.submit()
        for _ in 0..<3000 {
            if let issue = store.issue { throw Problem(error: issue) }
            if store.history?.messages.count == 4 { break }
            try await Task.sleep(for: .milliseconds(40))
        }
        guard let history = store.history, history.messages.count == 4,
              history.messages.last?.content.contains("42") == true else {
            throw Problem(error: "停止后重发未得到预期结果")
        }
        print("PASS: oMLX streamed multiple updates and saved both stopped and completed turns")
    }

    @MainActor
    static func checkCommand(_ api: API, root: URL) async throws {
        let store = Workspace(api: api, root: root)
        await store.connect()
        let project: Project = try await api.read("projects", "POST", ["name": "命令测试", "workspace_root": root.path])
        guard let directory = project.workspace_root,
              URL(fileURLWithPath: directory).resolvingSymlinksInPath().path == root.resolvingSymlinksInPath().path else {
            throw Problem(error: "项目工作目录与临时目录不一致")
        }
        let path = "agents/\(store.agent)/tools"
        let data = try await api.request(path)
        var policy = try JSONSerialization.jsonObject(with: data) as! [String: Any]
        precondition(policy["run_command"] as? Bool == false)
        policy["run_command"] = true
        _ = try await api.request(path, "PUT", policy)
        store.select(nil, project: project.id)
        store.conversationMode = .manual
        store.draft = "请调用 run_command 工具执行 pwd 获取工作目录，命令只写 pwd。拿到结果后原样回复绝对路径。"
        await store.submit()
        guard store.active != nil else { throw Problem(error: store.issue ?? "目录加载后未能发送测试请求") }
        var approved = false
        for _ in 0..<1500 {
            if let issue = store.issue { throw Problem(error: issue) }
            if let turn = store.history?.progress.turns.first, let request = turn.command, request.pending {
                guard !approved, request.command == "pwd", request.directory == directory else {
                    await store.stop(turn)
                    throw Problem(error: "收到非预期命令或目录 \(request)，预期 \(directory)，已批准 \(approved)")
                }
                await store.decide(turn, allow: true)
                approved = true
            }
            if approved, let history = store.history, history.progress.turns.isEmpty,
               history.messages.last?.content.contains(directory) == true {
                let item = history.messages.first { $0.role == "command" }
                precondition(item?.content == "pwd" && item?.result?.exit_code == 0)
                precondition(item?.result?.stdout == directory + "\n")
                print("PASS: Qwen requested pwd, Swift approved once, Rust returned the project path to Qwen")
                return
            }
            if !store.loading, store.history?.progress.turns.isEmpty == true { break }
            try await Task.sleep(for: .milliseconds(80))
        }
        throw Problem(error: "命令审批后没有收到预期结果")
    }
}

extension DesktopTests {
    /// 使用两根真实管道而非串行 mock。对端先回第二个请求，随后分块推送一条大响应。
    private static func checkMultiplexing() async throws {
        let input = Pipe(), output = Pipe()
        let client = try PipeTransport(input: input.fileHandleForWriting, output: output.fileHandleForReading)
        defer { client.close() }
        let reader = input.fileHandleForReading, writer = output.fileHandleForWriting
        let payload = String(repeating: "正文", count: 200_000)
        let (ready, signal) = AsyncStream<Void>.makeStream()
        let server = Task.detached {
            defer { signal.finish() }
            var buffer = Data()
            func frame() throws -> [String: Any] {
                while !buffer.contains(10) {
                    let chunk = reader.availableData
                    guard !chunk.isEmpty else { throw Problem(error: "缺少管道测试请求") }
                    buffer.append(chunk)
                }
                let end = buffer.firstIndex(of: 10)!
                defer { buffer.removeSubrange(...end) }
                return try JSONSerialization.jsonObject(with: buffer[..<end]) as! [String: Any]
            }
            let requests = try [frame(), frame()]
            precondition(Set(requests.compactMap { $0["request_id"] as? Int }) == [1, 2])
            let accepted = "{\"request_id\":1,\"task_id\":1}\n"
            let second = "{\"request_id\":2,\"response\":{\"value\":2}}\n"
            try writer.write(contentsOf: Data((accepted + second).utf8))
            let large = "{\"request_id\":1,\"response\":{\"text\":\"\(payload)\"}}\n"
            try writer.write(contentsOf: Data(large.utf8))
            let slow = try frame()
            precondition(slow["request_id"] as? Int == 3)
            let timeout = try frame()
            precondition(timeout["cancel"] as? Int == 3)
            let cancelled = try frame()
            precondition(cancelled["request_id"] as? Int == 4)
            try writer.write(contentsOf: Data("{\"request_id\":4,\"task_id\":4}\n".utf8))
            signal.yield(())
            let cancellation = try frame()
            precondition(cancellation["cancel"] as? Int == 4)
            _ = try frame()
            let late = "{\"request_id\":3,\"response\":{\"value\":0}}\n"
            let failed = "{\"request_id\":5,\"response\":{\"error\":\"目标错误\"}}\n"
            try writer.write(contentsOf: Data((late + failed).utf8))
            _ = try frame()
            _ = try frame()
            try writer.close()
        }
        @Sendable func request(_ id: UInt64, timeout: TimeInterval = 5) async throws -> Data {
            try await client.exchange(Data(#"{"path":"activity","method":"GET","body":{}}"#.utf8), id: id,
                                      policy: .init(path: "activity", method: "GET", timeout: timeout))
        }
        async let first = request(1)
        async let second = request(2)
        let replies = try await (first, second)
        precondition(replies.1 == Data(#"{"value":2}"#.utf8))
        precondition(replies.0 == Data("{\"text\":\"\(payload)\"}".utf8))
        do { _ = try await request(3, timeout: 0.08); preconditionFailure("缺少超时") }
        catch let e as Problem { precondition(e.error.contains("超时")) }
        let cancelled = Task { try await request(4) }
        for await _ in ready { break }
        cancelled.cancel()
        do { _ = try await cancelled.value; preconditionFailure("缺少取消") } catch is CancellationError {}
        do { _ = try await request(5); preconditionFailure("缺少业务错误") }
        catch let e as Problem { precondition(e.error == "目标错误") }
        async let l = try? request(6)
        async let r = try? request(7)
        let disconnected = await (l, r)
        precondition(disconnected.0 == nil && disconnected.1 == nil && !client.connected)
        try await server.value
        print("PASS multiplexed responses, partial reads, timeout, cancellation, late frames and EOF")
    }
}

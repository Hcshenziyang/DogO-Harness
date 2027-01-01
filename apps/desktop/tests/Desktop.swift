import AppKit
import Combine
import UniformTypeIdentifiers

@main
struct DesktopTests {
    private static func checkEffortScale() {
        let flash = ModelChoice(id: "flash", label: "Flash", efforts: ["low", "high", "max"])
        let scale = EffortScale(flash)
        precondition(scale.values == [""] + flash.efforts && scale.selected == "" && effortName("") == "自动")
        precondition(scale.level(at: -0.2) == "" && scale.level(at: 0.5) == "high" && scale.level(at: 1.3) == "max")
        precondition(scale.adjacent(direction: 1) == "low")
        precondition(EffortScale(flash, effort: "max").adjacent(direction: 1) == nil)
        precondition(EffortScale(flash, effort: "max").adjacent(direction: -1) == "high")
        precondition(EffortScale(flash, effort: "low").adjacent(direction: -1) == "")
        precondition(EffortScale(flash, effort: "medium").selected == nil)
        let onOff = EffortScale(ModelChoice(id: "switch", label: "Switch", efforts: ["off", "on"]))
        precondition(onOff.values == ["", "off", "on"] && onOff.selected == "")
        let other = EffortScale(ModelChoice(id: "other", label: "Other", efforts: ["low", "ultra", "auto", "persistent"]))
        precondition(other.values == ["", "low", "ultra"] && effortName("ultra") == "ultra")
        let one = EffortScale(ModelChoice(id: "only", label: "Only", efforts: ["high"]))
        precondition(one.selected == "" && one.level(at: 0.9) == "high")
        precondition(EffortScale(nil).level(at: 0) == nil)
        precondition(EffortScale(ModelChoice(id: "none", label: "None", efforts: [])).values.isEmpty)
        print("PASS automatic and explicit initial effort, supported levels, discrete slider and keyboard selection")
    }

    private static func checkModelInputTrace() throws {
        func step(_ detail: String, input: Int? = nil, kind: String = "model") throws -> SavedStep {
            var data: [String: Any] = ["kind": kind, "name": "test", "status": "completed", "detail": detail]
            var usage: [String: Any] = ["model": "test", "estimated": true, "tokens": 8200, "retries": 0]
            usage["input"] = input
            data["usage"] = usage
            return try JSONDecoder().decode(SavedStep.self, from: JSONSerialization.data(withJSONObject: data))
        }
        let detail = #"{"compacted_batches":3,"calibrated_input_tokens":7400,"resources":{"context_tokens":6010}}"#
        let current = try step(detail, input: 6234)
        precondition(current.detail?.fields?.compactedBatchLabel == "已整理本轮 3 批工具记录")
        precondition(current.detail?.fields?.resources?.contextLabel == "上下文约 6010 tokens")
        precondition(current.reportedInputLabel == "前次实际输入 7400 tokens（用于校准） · 本次实际输入 6234 tokens")
        let pending = try step(detail)
        precondition(pending.reportedInputLabel == "前次实际输入 7400 tokens（用于校准）")
        let first = try step(#"{"compacted_batches":0,"calibrated_input_tokens":null}"#, input: 7400)
        precondition(first.detail?.fields?.compactedBatchLabel == nil && first.reportedInputLabel == "本次实际输入 7400 tokens")
        let legacy = try step(#"{"omitted":2}"#)
        precondition(legacy.detail?.fields?.omitted == 2 && legacy.reportedInputLabel == nil)
        let unavailable = try step(#"{"calibrated_input_tokens":0}"#, input: 0)
        precondition(unavailable.reportedInputLabel == nil)
        let other = try step(detail, input: 55, kind: "control")
        precondition(other.reportedInputLabel == nil)
        print("PASS current-turn tool batches, prior calibration, reported input and context estimate")
    }

    private static func checkRunOutcomes() throws {
        func control(_ name: String, _ result: String, status: String = "completed") throws -> SavedStep {
            let data = try JSONEncoder().encode(["kind": "control", "name": name, "status": status, "result": result])
            return try JSONDecoder().decode(SavedStep.self, from: data)
        }
        let name = "supervisor_parallel_result"
        let collision = #"{"jobs":[{"id":"a","status":"conflict"},{"id":"b","status":"conflict"},{"id":"verify","status":"skipped"}],"uncertain":false}"#
        let result = try control(name, collision)
        precondition(Supervision.labels[name] == "并行分工结果")
        precondition(result.outcome == RunOutcome(label: "合并冲突", tone: .failure))
        precondition(Supervision.summary(name: name, result: collision) == "a · 合并冲突\nb · 合并冲突\nverify · 已跳过")
        let staged = try JSONDecoder().decode(SavedStep.self, from: Data(#"""
        {"kind":"tool","name":"write_file","status":"completed","detail":"{\"staged\":true}"}
        """#.utf8))
        precondition(staged.outcome == RunOutcome(label: "已暂存", tone: .neutral))
        for (status, label) in [("merged", "已合并"), ("staged", "已暂存修改"), ("done", "已完成，无需合并"), ("obsolete", "已合并，结果已过期"),
                                ("stale", "结果已过期"), ("blocked", "受阻"), ("failed", "失败"), ("skipped", "已跳过")] {
            let json = #"{"jobs":[{"id":"x","status":"\#(status)"}],"uncertain":false}"#
            let item = try control(name, json)
            precondition((item.outcome?.tone == .success) == ["done", "merged"].contains(status))
            precondition(Supervision.summary(name: name, result: json) == "x · " + label)
        }
        let uncertain = #"{"jobs":[{"id":"a","status":"merged"}],"uncertain":true}"#
        let pending = try control(name, uncertain)
        precondition(pending.outcome?.tone == .warning && Supervision.summary(name: name, result: uncertain)?.contains("请核对实际文件") == true)
        let failed = #"{"status":"failed","evidence_batches":[1]}"#
        let unverified = #"{"status":"unverified","evidence_batches":[]}"#
        let stage = try control("executor_stage", failed)
        let final = try control("executor_verification", unverified)
        let active = try control("executor_stage", "", status: "started")
        let invalid = try control("executor_verification", "unexpected")
        precondition(stage.outcome == RunOutcome(label: "验收未通过", tone: .failure))
        precondition(final.outcome == RunOutcome(label: "未能核验", tone: .warning))
        precondition(active.outcome == nil && invalid.outcome?.tone == .warning)
        let task = try JSONDecoder().decode(TaskSnapshot.self, from: Data(#"""
        {"id":3,"run":4,"round":2,"goal":"修复","status":"succeeded","can_continue":true,"automatic":false,
         "acceptance":"核对结果","supervisor_enabled":false,"supervisor_reason":"调度已停用"}
        """#.utf8))
        precondition(task.limitReason == nil && task.policyLabel == "调度已停用")
        precondition(task.execution == nil && task.acceptanceOutcome?.label == "尚未核验" && task.delivery == nil)
        print("PASS staged writes, parallel conflicts and uncertainty, verification outcomes and disabled supervision")
    }

    private static func checkWebSearch() throws {
        let decoder = JSONDecoder()
        let legacy = #"{"revision":4,"memory_update":false,"read_file":false,"write_file":false,"run_command":false,"auto_directory_queries":false,"computer_use":false}"#
        let old = try decoder.decode(AssistantTools.self, from: Data(legacy.utf8))
        precondition(!old.webSearchEnabled && old.web_search == nil)
        var permissions = old
        permissions.web_search_configured = true
        precondition(permissions.webSearchEnabled)
        permissions.webSearchEnabled = false
        let edited = try JSONSerialization.jsonObject(with: JSONEncoder().encode(permissions.editablePolicy)) as! [String: Any]
        precondition(edited["web_search"] as? Bool == false && edited["web_search_configured"] == nil)
        permissions.webSearchEnabled = true
        permissions.web_search_configured = false
        precondition(!permissions.webSearchEnabled && permissions.editablePolicy.web_search == true)
        let approval = try decoder.decode(ApprovalRequest.self, from: Data(#"""
        {"id":1,"kind":"tool","tool":"web_search","source":"builtin","pending":true,"once":true}
        """#.utf8))
        precondition(approval.title == "请求联网搜索" && approval.notice.contains("外部搜索服务"))
        func summary(_ detail: String, name: String = "web_search") throws -> String? {
            let raw = try JSONEncoder().encode(["kind":"tool", "name":name, "detail":detail, "status":"completed"])
            return try decoder.decode(SavedStep.self, from: raw).webSearchSummary
        }
        let request = try summary(#"{"query":"不得回显","query_chars":4,"limit":3}"#)
        let invalid = try summary(#"{"query":"不得回显"#)
        let local = try summary(#"{"query_chars":4}"#, name: "search_files")
        precondition(request == "搜索词 4 字符 · 最多 3 条结果" && invalid == "联网搜索" && local == nil)
        print("PASS web search permission, external search approval notice and redacted trace")
    }

    private static func checkKnowledgeSync() throws {
        let decoder = JSONDecoder()
        let absent = try decoder.decode(KnowledgeSyncStatus.self, from: Data(#"{"available":false}"#.utf8))
        precondition(!absent.available && !absent.paired && !absent.enabled)
        let data = Data(#"""
        {"available":true,"paired":true,"enabled":false,"device_id":"mac-a","last_sync":1798601234,
         "pending":3,"received":9,"last_error":"离线","projects":{"5":"A"}}
        """#.utf8)
        let paired = try decoder.decode(KnowledgeSyncStatus.self, from: data)
        precondition(paired.paired && !paired.enabled && paired.device_id == "mac-a")
        precondition(paired.pending == 3 && paired.received == 9 && paired.projects == ["5":"A"])
        precondition(paired.last_sync == 1798601234 && paired.last_error == "离线")
        let endpoint = "https://example.net/dogo/sync"
        precondition(KnowledgeSyncStatus.accepts(endpoint: endpoint))
        for invalid in ["http://example.net", "https://", "https://a:b@example.net", endpoint + "?key=a", endpoint + "#test"] {
            precondition(!KnowledgeSyncStatus.accepts(endpoint: invalid))
        }
        precondition(KnowledgeSyncStatus.mappingIssue(["5":"A-01", "6":"a-01"]) == nil)
        precondition(KnowledgeSyncStatus.mappingIssue(["5":"A", "6":"A"]) != nil)
        for invalid in ["", "含中文", "a+b", "a/b", "a b", String(repeating:"a", count:65)] {
            precondition(KnowledgeSyncStatus.mappingIssue(["5":invalid]) != nil)
        }
        let pair = API.SyncAction.pair(endpoint:endpoint, code:"once").parameters
        precondition(pair["action"] as? String == "pair" && pair["code"] as? String == "once" && pair.count == 3)
        let active = API.SyncAction.configure(enabled:true, projects:paired.projects).parameters
        precondition(active["projects"] as? [String:String] == paired.projects && active.count == 3 && active["code"] == nil)
        precondition(API.SyncAction.sync.parameters.count == 1 && API.SyncAction.unlink.parameters.count == 1)
        precondition(PipeTransport.Policy(path:"knowledge-sync", method:"POST").timeout > 600)
        precondition(PipeTransport.Policy(path:"knowledge-sync", method:"GET").timeout == 32)
        print("PASS knowledge sync status, HTTPS pairing, project aliases and action isolation")
    }

    private static func checkSharedKnowledge() throws {
        let data = Data(#"""
        {"truncated":true,"items":[
        {"direction":"sent","record_type":"knowledge","scope":"global","kind":"workflow","version":1,
         "topic":"未选主题","content":"本机经验","expires_at":null},
        {"direction":"received","record_type":"proposal","scope":"project","project":"Winter","version":3,
         "kind":"new_tool","topic":"离线导出","content":"复核资料\n![图片](https://example.org/image)\r\n# 纯文本",
         "expires_at":1798601234,"conversation_id":1234,"token":"private-value","path":"/private/never"}]}
        """#.utf8)
        let page = try JSONDecoder().decode(SharedKnowledgePage.self, from: data)
        precondition(page.truncated == true && page.matching(" ").count == 2)
        precondition(page.matching("导出").count == 1 && page.matching("复核").count == 1)
        let rows = page.matching(" winter ")
        precondition(rows.count == 1 && rows[0].record_type == .proposal && rows[0].version == 3)
        let md = page.markdown(for: rows)
        precondition(md.contains("仅供人工评估") && md.contains("已接收") && md.contains("项目 Winter"))
        precondition(!md.contains("private-value") && !md.contains("/private/") && !md.contains("1234"))
        precondition(!md.contains("未选主题") && md.contains("\n    ![图片]") && md.contains("\n    # 纯文本"))
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        let url = root.appendingPathComponent("export.md")
        try page.export(page.items, to: url)
        try page.export(rows, to: url)
        let result = try String(contentsOf: url, encoding: .utf8)
        let attrs = try FileManager.default.attributesOfItem(atPath: url.path)
        precondition(result == md && attrs[.posixPermissions] as? Int == 0o600)
        let remaining = try FileManager.default.contentsOfDirectory(atPath: root.path)
        precondition(remaining == ["export.md"])
        print("PASS read-only shared items, search, selected private Markdown export and inert proposal text")
    }

    private static func checkWorkspaceActivity() throws {
        let decoder = JSONDecoder()
        let agents = try decoder.decode([RunDiscussion.Assignment].self, from: Data(#"""
        [{"id":1,"message":"旧记录","reason":"","status":"completed"},
         {"id":2,"message":"对照","reason":"","status":"running","workspace_kind":"shared","workspace_explicit":false},
         {"id":3,"message":"对照","reason":"","status":"completed","workspace_kind":"shared","workspace_explicit":true,"freshness":"changed"},
         {"id":4,"message":"对照","reason":"","status":"completed","workspace_kind":"snapshot","freshness":"snapshot"},
         {"id":5,"message":"对照","reason":"","status":"completed","workspace_kind":"isolated","staged":true},
         {"id":6,"message":"对照","reason":"","status":"completed","workspace_kind":"worktree","staged":false},
         {"id":7,"message":"未知","reason":"","status":"failed","workspace_kind":"/private/ignore"},
         {"id":8,"message":"校验","reason":"","status":"partial","workspace_kind":"project","workspace_explicit":true}]
        """#.utf8))
        let copy = try decoder.decode([RunDiscussion.Assignment].self, from: JSONEncoder().encode(agents))
        precondition(copy == agents)
        precondition(agents.map(\.workspaceLabel) == [nil, "沿用共享工作区", "指定共享工作区 · 资料已变化",
                                                  "只读快照", "独立工作区 · 已暂存修改", "Git 版本副本", nil, "已绑定项目目录"])

        let name = "supervisor_workspace"
        func workspace(_ operation: String, _ result: String, status: String = "completed") throws -> SavedStep {
            let detail = #"{"operation":"\#(operation)","kind":"snapshot","path":"/private/ignore"}"#
            let data = try JSONEncoder().encode(["kind":"control", "name":name, "status":status,
                                                "detail":detail, "result":result])
            return try decoder.decode(SavedStep.self, from: data)
        }
        let receipt = #"{"status":"completed","kind":"snapshot","files":6,"paths":["/private/ignore"]}"#
        let created = try workspace("create_workspace", receipt)
        precondition(!created.isModelRequest && created.workspaceOperation == "创建工作区")
        precondition(created.controlDetail == "创建工作区 · 只读快照")
        precondition(Supervision.workspaceOperations.count == 7)
        precondition(Supervision.summary(name:name, result:receipt) == "只读快照 · 6 个文件")
        let linked = #"{"status":"completed","kind":"project","path":"/private/ignore"}"#
        precondition(Supervision.summary(name:name, result:linked) == "已绑定项目目录")
        precondition(Supervision.summary(name:name, result:"/private/ignore") == "工作区结果待核对")
        let refused = try workspace("diff_workspace", #"{"status":"rejected","reason":"/private/ignore"}"#, status:"failed")
        precondition(refused.outcome?.label == "操作被拒绝")
        precondition(Supervision.summary(name:name, result:refused.result!) == "本次工作区操作未执行。")
        let unknown = try workspace("merge_workspace", #"{"status":"unknown"}"#, status:"failed")
        precondition(unknown.outcome == RunOutcome(label:"结果待核对", tone:.warning))
        let fallback = try workspace("/private/ignore", "unexpected")
        precondition(fallback.controlDetail == "工作区管理 · 只读快照")
        print("PASS workspace selection, drift, staging and private control details")
    }

    private static func checkTaskPhases() throws {
        func task(_ status: String, execution: String? = nil, verification: String? = nil,
                  delivery: String? = nil, retryable: Bool? = nil) throws -> TaskSnapshot {
            var fields: [String: Any] = ["id": 3, "run": 4, "round": 1, "goal": "修复",
                                         "status": status, "can_continue": false, "automatic": false]
            fields["execution_status"] = execution
            if let verification { fields["verification"] = ["status": verification, "evidence_batches": [2]] }
            fields["delivery_status"] = delivery
            fields["delivery_retryable"] = retryable
            return try JSONDecoder().decode(TaskSnapshot.self, from: JSONSerialization.data(withJSONObject: fields))
        }
        let failedDelivery = try task("failed", execution: "completed", verification: "passed", delivery: "failed", retryable: true)
        precondition(failedDelivery.status == "failed" && failedDelivery.execution == RunOutcome(label: "执行完成", tone: .success))
        precondition(failedDelivery.acceptanceOutcome == RunOutcome(label: "验收通过", tone: .success))
        precondition(failedDelivery.delivery == RunOutcome(label: "交付失败", tone: .failure) && failedDelivery.deliveryRecoveryAction == "重试交付")

        let unclearFailure = try task("failed", verification: "passed")
        precondition(unclearFailure.acceptanceOutcome?.label == "验收通过")
        precondition(unclearFailure.execution == nil && unclearFailure.delivery == nil && unclearFailure.deliveryRecoveryAction == nil)
        let failedWithoutCheckpoint = try task("failed", delivery: "failed", retryable: false)
        precondition(failedWithoutCheckpoint.delivery?.label == "交付失败" && failedWithoutCheckpoint.deliveryRecoveryAction == nil)

        let prepared = try task("paused", execution: "completed", delivery: "pending", retryable: true)
        precondition(prepared.delivery?.label == "等待交付" && prepared.deliveryRecoveryAction == "继续交付")
        let published = try task("succeeded", execution: "completed", verification: "failed", delivery: "delivered")
        precondition(published.acceptanceOutcome?.label == "验收未通过" && published.delivery?.label == "已交付")
        let directAnswer = try task("succeeded", delivery: "delivered")
        precondition(directAnswer.delivery?.label == "已交付" && directAnswer.execution == nil && directAnswer.acceptanceOutcome == nil)
        let stats = try JSONDecoder().decode(RunStats.self, from: Data(#"""
        {"count":6,"calls":5,"background_calls":1,"tokens":40,"cached":0,"input":30,"output":10,"estimated":false,"unknown":false,"loop_pause":false}
        """#.utf8))
        precondition(stats.callSummary == "模型请求共 5 次 · 前台 4 次 · 后台 1 次")

        for (phase, label) in [("start", "调度请求失败"), ("delivery", "交付请求失败")] {
            let step = try JSONDecoder().decode(SavedStep.self, from: Data(#"""
            {"kind":"control","name":"supervisor_dialogue","status":"failed","detail":"\#(phase)"}
            """#.utf8))
            precondition(step.outcome == RunOutcome(label: label, tone: .failure))
        }
        print("PASS task status, execution, verification and retryable delivery are independent")
    }

    private static func checkRunRefresh() throws {
        func snapshot(_ ids: ClosedRange<Int>, span: Int) throws -> SavedRun {
            let steps = ids.map { id in
                ["step_id": id, "kind": "tool", "name": "read_file",
                 "status": id == 40 ? "awaiting_approval" : "completed",
                 "span_ms": id == 40 ? span : 10] as [String: Any]
            }
            let data = try JSONSerialization.data(withJSONObject: [
                "id": 7, "message": "读取", "status": "running", "steps": steps
            ])
            return try JSONDecoder().decode(SavedRun.self, from: data)
        }
        let prior = try snapshot(1...40, span: 300)
        let tick = try snapshot(40...40, span: 1300)
        let updated = prior.merging(tick, since: 40, limit: 40)
        precondition(updated != prior && updated.steps.last?.span_ms == 1300)
        precondition(updated.merging(tick, since: 40, limit: 40) == updated)
        let added = try snapshot(40...42, span: 2300)
        let tail = updated.merging(added, since: 40, limit: 40)
        precondition(tail.steps.compactMap(\.step_id) == Array(3...42))
        let jumped = try snapshot(80...119, span: 0)
        precondition(tail.merging(jumped, since: 40, limit: 40) == jumped)
        print("PASS elapsed-only trace updates, unchanged snapshots and rolling step pages")
    }

    private static func checkRunList() throws {
        let decoder = JSONDecoder()
        func run(_ id: Int, _ status: String = "completed") throws -> SavedRun {
            try decoder.decode(SavedRun.self, from: Data(#"{"id":\#(id),"message":"记录","status":"\#(status)","steps":[]}"#.utf8))
        }
        let old = try run(1), a = try run(2), b = try run(3, "running")
        var list = RunHistory(runs: [old, a], earlier_run: 1)
        let latest = RunHistory(runs: [a, b], earlier_run: 2)
        var rolling = list
        let following = rolling.refresh(latest, selected: 2)
        precondition(rolling.runs == [a, b] && rolling.earlier_run == 2 && following == 3)
        let selected = list.refresh(latest, selected: 2, paged: true)
        precondition(list.runs == [old, a, b] && list.earlier_run == 1 && selected == 3)
        let pinned = list.refresh(latest, selected: 1)
        precondition(pinned == 1 && list.runs.count == 3)
        let collapsed = list.refresh(latest, selected: nil)
        precondition(collapsed == nil)
        var empty = RunHistory(runs: [])
        let first = empty.refresh(latest, selected: nil)
        precondition(first == 3)
        var history = try decoder.decode(History.self, from: Data(#"""
        {"conversation":{"id":8,"title":"测试","default_agent_id":1},"messages":[],"progress":{"turns":[]}}
        """#.utf8))
        let idle = RunHistory.Revision(history, focused: nil)
        let focusA = RunHistory.Revision(history, focused: 2)
        history.progress.turns = [try decoder.decode(Turn.self, from: Data(#"{"id":3,"agent_id":1,"status":"running","message":"继续"}"#.utf8))]
        let active = RunHistory.Revision(history, focused: nil)
        precondition(active != idle && RunHistory.Revision(history, focused: 2) == focusA)
        history.progress.turns[0].partial = "正文增量"
        precondition(RunHistory.Revision(history, focused: nil) == active)
        history.progress.turns = []
        history.paused = PausedTurn(id: 3, message: "继续", unknown: false)
        precondition(RunHistory.Revision(history, focused: nil) != active)
        history.paused = nil
        history.messages = [try decoder.decode(Message.self, from: Data(#"{"id":"m:7:0","role":"assistant","content":"完成"}"#.utf8))]
        precondition(RunHistory.Revision(history, focused: nil) != idle)
        precondition(RunHistory.Revision(history, focused: 2) == focusA)
        print("PASS new and short runs, focused trace isolation, retained pages and selection")
    }

    @MainActor private static func checkComposerInput() {
        let input = ComposerInput()
        input.text = "\u{3000}\t\n\u{00A0}"
        precondition(!input.hasText && input.completionToken == nil)
        let long = String(repeating: "中", count: 21_800)
        input.text = long
        precondition(input.hasText && input.completionToken == nil)
        let token = "$global/" + String(repeating: "x", count: 64)
        input.text = long + "\u{3000}" + token
        precondition(input.completionToken == token[...])
        input.text = long + token
        precondition(input.completionToken == nil)
        input.text = "/"
        precondition(input.completionToken == "/")
        input.text = "正文\n/FoR"
        precondition(input.completionToken == "/FoR")
        input.text = ""
        precondition(!input.hasText && input.completionToken == nil)
        print("PASS long input, Unicode whitespace and bounded skill completion")
    }

    private static func checkProposals(_ api: API) async throws {
        var query = ProposalQuery()
        let empty = try await api.proposals(query)
        precondition(empty.total == 0 && empty.items.isEmpty && empty.counts.count(nil) == 0)
        query.offset = 60
        query.kind = .builtin
        precondition(query.offset == 0 && query.filtered)
        query.offset = 30
        query.status = .accepted
        precondition(query.offset == 0)
        query.offset = 30
        query.keyword = "  工具 + A&B?#  "
        precondition(query.offset == 0 && query.path.contains("status=accepted") && query.path.contains("kind=builtin_tool"))
        let terms = URLComponents(string: query.path)?.queryItems
        precondition(terms?.first(where: { $0.name == "q" })?.value == "工具 + A&B?#")
        let filtered = try await api.proposals(query)
        precondition(filtered.total == 0)
        let decoder = JSONDecoder()
        let page = try decoder.decode(ProposalInbox.self, from: Data(#"""
        {"items":[{"id":42,"kind":"builtin_tool","topic":"查找","content":"按模块定位声明","status":"accepted",
          "conversation_id":3,"source_run":23,"conversation_title":"测试","project_name":"示例项目","run_at":1798601234}],
         "counts":{"pending":3,"accepted":1,"declined":2},"total":1}
        """#.utf8))
        let item = page.items[0]
        precondition(page.counts.count(nil) == 6 && page.counts.count(.accepted) == page.total)
        precondition(item.kind.title == "修改内置工具" && item.status.title == "已采纳")
        precondition(item.sourceTitle == "示例项目 · 测试")
        let trace = try decoder.decode(RunLearning.self, from: Data(#"""
        {"proposals":[{"id":42,"kind":"builtin_tool","status":"accepted","source_run":23}]}
        """#.utf8))
        precondition(trace.proposals?.first?.heading == "修改内置工具 · #42 · 已采纳")
        do {
            try await api.markProposal(item, as: .declined)
            preconditionFailure("不可将失效建议写入新数据库")
        } catch let error as Problem {
            precondition(error.error.contains("不可用"))
        }
        print("PASS proposal inbox, filters, counts, matching source status and rejected stale changes")
    }

    private static func checkRunLearning() throws {
        func decode(_ text: String) throws -> RunLearning {
            try JSONDecoder().decode(RunLearning.self, from: Data(text.utf8))
        }
        let empty = try decode(#"{"changes":null,"proposals":[]}"#)
        precondition(empty.empty && empty.publicationLabel == nil)
        let learning = try decode(#"""
        {"changes":[{"id":2,"version":3,"kind":"skill","op":"forget","content":null}],
         "proposals":[{"id":7,"kind":"harness_core","source_run":15,"topic":"建议","content":"仅人工评估"},
                      {"id":8,"kind":"builtin_tool"},{"id":9,"kind":"new_tool"}],
         "decisions":[{"cause":"start","action":"execute","recalled":[2,4],"applied":[4],"versions":{"2":3,"4":1},"reason":"先复核"},
                      {"cause":"finish","action":"accept","recalled":[4],"applied":[],"learning":"skip"},
                      {"action":"manage_knowledge","reason":null}]}
        """#)
        precondition(!learning.empty && learning.changes?.first?.heading == "已遗忘 · skill · #2 v3")
        precondition(learning.changes?.first?.content == nil)
        precondition(learning.proposals?.map(\.heading) == ["修改 Harness 核心 · #7", "修改内置工具 · #8", "新增工具 · #9"])
        let decisions = learning.decisions!
        precondition(decisions[0].heading == "接收任务 · 交给执行 Agent")
        precondition(decisions[0].references == ["已提供 · #2 v3、#4 v1", "主动采纳 · #4 v1"])
        precondition(decisions[1].references == ["已提供 · #4", "未声明采纳", "跳过本轮复盘"])
        precondition(decisions[2].heading == "管理调度经验" && decisions[2].references.isEmpty)
        print("PASS distinguish offered and applied knowledge, revisions, forgotten content and read-only proposals")

        let retained = try decode(#"""
        {"memory_publish":"published",
         "changes":[{"id":1,"version":1,"op":"create","kind":"多表核对例外","expires_at":2000000000,
                     "origin":"foreground","task_only":true,"topic":"收件规则","content":"先核对适用范围"},
                    {"id":2,"version":1,"op":"create","kind":"review-playbook","task_only":false,
                     "origin":"reflection","expires_at":null},
                    {"id":3,"version":2,"op":"expire","kind":""},
                    {"id":4,"version":3,"op":"forget","kind":"已作废","content":"不得展示"}],
         "decisions":[{"action":"remember_and_reply","memory_write_count":2,"applied":[],"recalled":[]},
                      {"action":"manage_knowledge","memory_write_count":0},
                      {"action":"manage_knowledge","memory_write_rejected":true,"memory_write_count":1}]}
        """#)
        let items = retained.changes!
        let expiry = Date(timeIntervalSince1970: 2_000_000_000)
        let before = expiry.addingTimeInterval(-1)
        precondition(items[0].heading == "新增 · 多表核对例外 · #1 v1" && items[0].expiry == expiry)
        precondition(items[0].metadata(at: before).hasPrefix("任务中写入 · 仅本任务 · 保留至 "))
        precondition(items[0].canShowContent(at: before) && !items[0].canShowContent(at: expiry))
        precondition(items[0].metadata(at: expiry) == "任务中写入 · 已过期")
        precondition(items[1].metadata(at: expiry) == "后台复盘 · 同一授权范围内可跨任务使用 · 保留至主动遗忘")
        precondition(items[1].canShowContent(at: expiry))
        precondition(items[2].heading == "已过期 · #3 v2" && !items[2].canShowContent(at: before))
        precondition(!items[3].canShowContent(at: before))
        precondition(learning.proposals![0].metadata(at: before) == "来源运行 #15")
        precondition(retained.decisions![0].heading == "记录经验并答复")
        precondition(retained.decisions![0].references == ["申请写入 2 条记忆变更"])
        precondition(retained.decisions![1].references.isEmpty)
        precondition(retained.decisions![2].references == ["记忆未暂存"])
        precondition(retained.publicationLabel == "前台记忆变更已发布")
        let pending = try decode(#"{"memory_publish":"pending"}"#)
        let discarded = try decode(#"{"memory_publish":"discarded"}"#)
        precondition(!pending.empty && pending.publicationLabel == "前台记忆变更待交付时发布")
        precondition(!discarded.empty && discarded.publicationLabel?.contains("未发布") == true)
        print("PASS agent-defined categories, lifetimes, task scope, expiry redaction and requested vs published learning")
    }

    @MainActor private static func checkSupervisor() throws {
        precondition(HomeGreeting.title(hour: 9, first: true, project: nil) == "你好，我是 DogO。")
        precondition(HomeGreeting.title(hour: 9, first: false, project: nil).hasPrefix("早上好"))
        precondition(HomeGreeting.title(hour: 17, first: false, project: "工程").contains("工程"))
        precondition(HomeGreeting.title(hour: 21, first: false, project: nil).hasPrefix("晚上好"))
        let store = Workspace(root: FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString))
        for (name, title) in [("supervisor_dialogue", "调度 Agent 对话"), ("supervisor_discussion", "调度 Agent 讨论"),
                              ("supervisor_review_page", "分段复盘"),
                              ("context_fallback", "保护性压缩"), ("supervisor_decision", "调度决策"), ("supervisor_report", "执行反馈"), ("supervisor_assignment", "临时执行"),
                              ("supervisor_review", "调度复核"), ("supervisor_reflection", "调度复盘")] {
            let task = try JSONDecoder().decode(LiveTask.self, from: Data(#"""
            {"id":1,"status":"running","pending":false,"kind":"control","name":"\#(name)",
             "chat":{"id":8,"title":"调度","default_agent_id":1}}
            """#.utf8))
            precondition(store.activityLabel(task) == title)
        }
        for (detail, label) in [("start", "接收任务"), ("steer", "处理补充要求"), ("delivery", "准备交付"),
                                ("report", "汇总执行反馈"), ("resume", "恢复任务")] {
            let step = try JSONDecoder().decode(SavedStep.self, from: Data(#"""
            {"kind":"control","name":"supervisor_dialogue","status":"started","detail":"\#(detail)"}
            """#.utf8))
            precondition(step.controlDetail == label && step.isModelRequest)
        }
        let direct = #"{"action":"reply","model":"planner","executor_model":null}"#
        let execution = #"{"action":"execute","model":"planner","executor_model":"worker"}"#
        let parallel = #"{"action":"parallel","model":"planner","executor_model":"worker"}"#
        precondition(Supervision.summary(name: "supervisor_dialogue", result: direct) == "回复用户\n调度模型 · planner")
        precondition(Supervision.summary(name: "supervisor_dialogue", result: execution) == "交给执行 Agent\n调度模型 · planner\n指定执行模型 · worker")
        precondition(Supervision.summary(name: "supervisor_dialogue", result: parallel)?.contains("默认执行模型 · worker") == true)
        for (action, label) in [("assign", "分配子任务"), ("review", "独立复核"),
                                ("manage_knowledge", "管理调度经验"), ("remember_and_reply", "记录经验并答复"),
                                ("unknown_action", "未识别的调度动作")] {
            let result = #"{"action":"\#(action)","model":"planner"}"#
            precondition(Supervision.summary(name: "supervisor_dialogue", result: result) == label + "\n调度模型 · planner")
        }
        precondition(Supervision.summary(name: "supervisor_dialogue", result: "调度请求失败") == nil)
        let page = try JSONDecoder().decode(SavedStep.self, from: Data(#"""
        {"kind":"control","name":"supervisor_review_page","status":"completed","detail":"1/3",
         "usage":{"model":"planner","tokens":121,"estimated":true,"retries":0}}
        """#.utf8))
        precondition(page.controlDetail == "复盘进度 · 1/3" && page.isModelRequest && page.usage?.model == "planner")
        let decision = #"{"action":"ask","message":"还缺什么？","reason":"工具失败","expected":"确认原因","wake":{"steps":4,"seconds":20,"event":"write"}}"#
        let summary = Supervision.summary(name: "supervisor_decision", result: decision)
        precondition(summary?.contains("请求反馈 · 工具失败") == true && summary?.contains("写入文件、4 批工具调用后、20 秒后") == true)
        let report = #"{"progress":"确认错误","evidence":"第 2 步","next":"等待批准","blocked":true}"#
        precondition(Supervision.summary(name: "supervisor_report", result: report) == "受阻 · 确认错误\n依据 · 第 2 步\n下一步 · 等待批准")
        precondition(Supervision.summary(name: "supervisor_decision", result: "unexpected") == nil)
        let assigned = #"{"action":"assign","mode":"manual","batches":2,"message":"核对","reason":"核实","expected":"","wake":{"steps":0,"seconds":0,"event":"auto"}}"#
        let assignment = Supervision.summary(name: "supervisor_decision", result: assigned)
        precondition(assignment?.contains("手动审批") == true && assignment?.contains("最多 2 批") == true)
        let plan = #"""
        {"action":"parallel","reason":"分头复核","expected":"","message":"","wake":{"steps":0,"seconds":0,"event":"finish"},
         "resources":{"targets":{"tokens":321,"usd":0.05}},"parallelism":1,"jobs":[
          {"id":"a","message":"复现","model":"worker","effort":"low","batches":3,"mode":"read_only","groups":{"tools":{"replace":["read_file"]}},"materials":[12]},
          {"id":"b","message":"核查","batches":1,"mode":"read_only","groups":{"skills":{"remove":["dev"]}},"depends_on":["a"]}]}
        """#
        let planSummary = Supervision.summary(name: "supervisor_decision", result: plan)
        for label in ["并行分工", "321 tokens", "最多同时执行 1 项", "交接记录 · 12", "依赖 a", "指定 read_file", "撤回 dev", "指定模型 worker", "思考 low"] {
            precondition(planSummary?.contains(label) == true)
        }
        let adjustment = #"""
        {"action":"continue","message":"","reason":"整理后复核","expected":"","wake":{"steps":0,"seconds":0,"event":"tools_changed"},
         "resources":{"effort":"high","compression":{"mode":"summary","keep_turns":2,"target_tokens":4000}}}
        """#
        precondition(Supervision.causes["model_unavailable"] == "执行模型暂不可用")
        let adjusted = Supervision.summary(name: "supervisor_decision", result: adjustment)
        precondition(adjusted?.contains("调度调整 · 思考 high") == true && adjusted?.contains("工具切换") == true)
        precondition(adjusted?.contains("摘要压缩 · 保留最近 2 轮对话 · 目标 4000 tokens") == true)
        let verification = #"{"status":"passed","evidence_batches":[2,3],"batch":3,"revision":1}"#
        precondition(Supervision.summary(name: "executor_verification", result: verification) == "验收通过 · 工具批次 2、3")
        let taskJSON = #"""
        {"id":3,"run":4,"round":2,"goal":"修复","status":"succeeded","can_continue":true,"automatic":false,
         "acceptance":"核对结果","delivery_status":"delivered","permission_mode":"workspace","effective_mode":"read_only","limit":"read_only",
         "supervisor_enabled":true,"supervisor_reason":"复核期间只读","policy_version":"123456789","verification":\#(verification),
         "resources":{"model":"lead","effort":"high","context_tokens":3100,"context_limit":8000,
                      "growth_tokens":150,"cause":"context_pressure","compactions":1,"auto_reads":2,"compression":{"mode":"tools"}},
         "experience":{"decisions":2,"extra_calls":3,"verified_after_intervention":true,"candidate":"4-example.md"}}
        """#
        let snapshot = try JSONDecoder().decode(TaskSnapshot.self, from: Data(taskJSON.utf8))
        precondition(snapshot.policyLabel == "调度已启用 · 策略 12345678")
        precondition(snapshot.limitReason == "调度限制原因 · 复核期间只读")
        precondition(snapshot.acceptanceOutcome == RunOutcome(label: "验收通过", tone: .success))
        precondition(snapshot.delivery == RunOutcome(label: "已交付", tone: .success))
        precondition(snapshot.permissionLabel == "主任务上限 工作区信任 · 调度限制 只读 · 实际 只读")
        precondition(snapshot.continuationLabel(.full) == snapshot.permissionLabel)
        precondition(snapshot.continuationLabel(.manual) == "主任务上限 手动审批 · 调度限制 只读 · 实际 只读")
        precondition(snapshot.experience?.verified_after_intervention == true)
        precondition(snapshot.resources?.inferenceLabel == "lead · 思考 high")
        precondition(snapshot.resources?.contextLabel == "上下文约 3100 / 8000 tokens · 新增 150 · 累计压缩 1 次 · 本次工具结果自动收短 2 条 · 触发原因 · 预计输入达到上限")
        precondition(snapshot.resources?.compression?.label == "按目标精简工具结果")
        let approval = #"{"id":77,"kind":"tool","pending":true,"once":true,"origin":"assignment","worker_step":10,"effective_mode":"manual"}"#
        let worker = try JSONDecoder().decode(ApprovalRequest.self, from: Data(approval.utf8))
        precondition(worker.actor == "临时执行" && worker.worker_step == 10 && worker.effective_mode == .manual)
        var options = Workspace.TaskDraft()
        let normal = try options.fields(previous: snapshot)
        precondition(normal.isEmpty)
        options.acceptance = "  核对结果  "
        let criteria = try options.fields(previous: snapshot)
        precondition(criteria["acceptance"] as? String == "核对结果")
        options.continuation = .init(snapshot)
        options.correction = true
        let continuation = try options.fields(previous: snapshot)
        precondition(continuation["task_id"] as? Int == 3 && continuation["previous_run"] as? Int == 4)
        precondition(continuation["acceptance"] == nil && continuation["correction"] as? Bool == true)
        precondition((try? options.fields(previous: nil)) == nil)
        options.continuation = nil
        options.acceptance = String(repeating: "测", count: 1001)
        precondition((try? options.fields(previous: snapshot)) == nil)
        precondition(PermissionMode.workspace.restricted(to: .readOnly) == .readOnly)
        precondition(PermissionMode.manual.restricted(to: .full) == .manual)
        let model = Inference(model: "lead", effort: "high")
        let binding = AutomationBinding(model: "lead", workspace: 18)
        let pinned = binding.fields(run: true, current: model)
        precondition(pinned["workspace_id"] as? Int == 18)
        precondition(pinned["inference"] as? [String: String] == ["model": "lead", "effort": "high"])
        precondition(binding.fields(run: false, current: model).isEmpty)
        precondition(AutomationBinding().fields(run: true, current: model).isEmpty)
        print("PASS task continuation, correction, acceptance, actual permissions and approval origin")
        let prefs = try JSONSerialization.jsonObject(with: JSONEncoder().encode(AssistantPreferences())) as! [String: Any]
        let tools = try JSONSerialization.jsonObject(with: JSONEncoder().encode(AssistantTools())) as! [String: Any]
        precondition(Set(prefs.keys) == ["effort", "history_mode", "skill_mode", "skills"])
        precondition(tools["delegate_task"] == nil)
        store.receiver = Agent(id: 1, model: "lead", preferences: AssistantPreferences(effort: "low"))
        precondition(store.currentInference == Inference(model: "lead", effort: "low"))
        store.inference = Inference(model: "lead")
        precondition(store.currentInference.effort.isEmpty)
        store.inference = Inference(model: "other")
        precondition(store.sessionInference == nil && store.selectedModel == "lead")
        precondition(store.currentInference == Inference(model: "lead", effort: "low"))
        store.schedulingEnabled = false
        precondition(store.currentInference.model == "other" && store.currentInference.effort.isEmpty)
        store.schedulingEnabled = true
        let controller = store.receiver
        store.receiver = Agent(id: 1, model: "cli/workbuddy")
        precondition(!store.fixedController && store.sessionInference == nil)
        precondition(store.allowsSessionModel("cli/grok") && !store.allowsSessionModel("other"))
        store.receiver = controller
        store.inference = nil
        precondition(store.currentInference == Inference(model: "lead", effort: "low"))
        store.closeWindow()
        print("PASS local welcome, supervisor activity labels and single-profile settings")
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

    private static func checkModelConcurrency(_ api: API) async throws {
        let initial: ModelConcurrency = try await api.read("model-concurrency")
        precondition(initial.sources["omlx"] == 1 && initial.sources["gateway"] == 5)
        var draft = ModelConcurrency.Draft(initial)
        precondition(!draft.edited && draft.changes?.isEmpty == true)
        for invalid in ["", "0", "257", "5.5", "five"] {
            draft.sources["omlx"] = invalid
            precondition(draft.edited && draft.changes == nil)
        }
        draft.sources["omlx"] = "2"
        let changes = draft.changes!
        precondition(changes.count == 1 && changes["sources"] as? [String: Int] == ["omlx": 2])
        // 同时打开的另一个窗口修改了总额。仅保存当前来源时不能覆盖它。
        let _: ModelConcurrency = try await api.read("model-concurrency", "PUT", ["global": 12])
        let updated: ModelConcurrency = try await api.read("model-concurrency", "PUT", changes)
        precondition(updated.global == 12 && updated.sources["omlx"] == 2 && updated.sources["gateway"] == 5)
        draft = .init(updated)
        draft.global = String(initial.global)
        draft.sources["omlx"] = "1"
        let restored: ModelConcurrency = try await api.read("model-concurrency", "PUT", draft.changes)
        precondition(restored == initial)
        print("PASS model concurrency validation, partial saves and shared limits")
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

    private static func checkExecutionSettings(_ api: API) async throws {
        let path = "agents/1/execution"
        let current: ExecutionSettings = try await api.read(path)
        var rules = current.rules
        rules.sandbox = true
        rules.allow_commands = ["ls -l"]
        let body = try JSONSerialization.jsonObject(with: JSONEncoder().encode(rules)) as! [String: Any]
        precondition(Set(body.keys) == ["revision","sandbox","allow_commands","execution","transfer"])
        _ = try await api.request(path, "PUT", body)
        let saved: ExecutionSettings = try await api.read(path)
        precondition(saved.rules.revision == rules.revision + 1 && saved.rules.sandbox)
        precondition(saved.rules.allow_commands == rules.allow_commands && saved.grants.isEmpty)
        let grant = Data(#"{"id":1,"workspace_id":2,"directory":"/tmp/team","scope":"workspace","command":"pwd","expires_at":123456,"isolated":true}"#.utf8)
        let record = try JSONDecoder().decode(ExecutionSettings.Grant.self, from: grant)
        precondition(record.directory == "/tmp/team" && ExecutionSettings.scopeLabel(record.scope) == "当前目录")
        print("PASS execution settings and workspace grant decoding")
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
    private static func checkPausedRows(root: URL) throws {
        let decoder = JSONDecoder()
        var history = try decoder.decode(History.self, from: Data(#"""
        {"conversation":{"id":3,"title":"暂停测试","default_agent_id":1},
         "messages":[{"id":"paused:4","role":"user","content":"第一问","trace_id":4,
                       "paused_turn":{"id":4,"message":"第一问","unknown":false,"can_resume":true,"images":["a"],
                                      "task":{"id":4,"run":4,"round":1,"goal":"第一问","status":"paused",
                                              "can_continue":false,"automatic":false,"pause_reason":"等待核实目录"},
                                      "discussions":[{"id":2,"message":"补充","status":"answered","answer":"收到"}]}},
                     {"id":"m:8:0","role":"user","content":"第二问","question_position":8},
                     {"id":"paused:6","role":"user","content":"第三问","trace_id":6,
                      "paused_turn":{"id":6,"message":"第三问","unknown":false,"can_resume":true}}],
         "paused":{"id":6,"message":"第三问","unknown":false},
         "progress":{"turns":[{"id":9,"agent_id":1,"status":"running","message":"继续处理",
                       "task":{"id":9,"run":9,"round":1,"goal":"继续处理","status":"running",
                               "can_continue":false,"automatic":false,"continued_from":4}}]}}
        """#.utf8))
        let store = Workspace(root: root)
        defer { store.closeWindow() }
        store.active = history.conversation
        store.online = true
        var unlinked = history
        unlinked.progress.turns[0].task = try decoder.decode(TaskSnapshot.self, from: Data(#"""
        {"id":9,"run":9,"round":1,"goal":"继续处理","status":"running","can_continue":false,"automatic":false}
        """#.utf8))
        store.history = unlinked
        precondition(unlinked.successor(of: 4) == nil && unlinked.progress.turns != history.progress.turns)
        store.history?.progress = history.progress
        precondition(store.history?.successor(of: 4) == 9 && store.history?.pausedRun(4)?.task?.pause_reason == "等待核实目录")
        for focus: Int? in [nil, 4, 9] {
            precondition(RunHistory.Revision(unlinked, focused: focus) != RunHistory.Revision(history, focused: focus))
        }
        precondition(RunHistory.Revision(unlinked, focused: 6) == RunHistory.Revision(history, focused: 6))
        let anchors: [TranscriptQuestion.ID] = [.turn(4), .message("m:8:0"), .turn(6)]
        precondition(history.questions.map(\.id) == anchors + [.turn(9)])
        precondition(history.standalonePause == nil && history.successor(of: 4) == 9)
        precondition(!store.canResumeRun(6))
        let page = try decoder.decode(History.self, from: JSONEncoder().encode(history))
        precondition(page.pausedRun(4)?.images == ["a"] && page.pausedRun(4)?.discussions?.first?.answer == "收到")
        var overlapping = page
        overlapping.messages.insert(try decoder.decode(Message.self, from: Data(
            #"{"id":"g:4:0","role":"user","content":"引导","steering":"submitted"}"#.utf8)), at: 1)
        var updated = overlapping
        updated.earlier = 8
        updated.retainEarlierPages(from: overlapping)
        precondition(updated.messages.map(\.id) == overlapping.messages.map(\.id))
        updated.messages.removeFirst(2)
        updated.progress.turns = [Turn(id: 4, agent_id: 1, status: "running", message: "第一问")]
        updated.earlier = 8
        updated.retainEarlierPages(from: overlapping)
        precondition(updated.messages.first?.id == "m:8:0" && updated.questions.last?.id == .turn(4))
        // 新任务结束后重新拉取最近一页。续办的原问题仍在前页，不能重复恢复。
        history.messages.removeFirst()
        history.earlier = 8
        history.progress.turns = []
        history.messages.append(try decoder.decode(Message.self, from: Data(
            #"{"id":"m:10:0","role":"user","content":"继续处理","trace_id":9,"continued_from":4}"#.utf8)))
        history.retainEarlierPages(from: page)
        store.history = history
        precondition(history.questions.map(\.id) == anchors + [.message("m:10:0")])
        precondition(!store.canResumeRun(4) && store.canResumeRun(6))
        precondition(history.pausedRun(4)?.task?.pause_reason == "等待核实目录")
        store.sending = true
        precondition(!store.canResumeRun(6))
        store.sending = false
        store.history?.messages[2].paused_turn?.can_resume = false
        precondition(!store.canResumeRun(6))
        store.history?.messages[2].paused_turn = PausedTurn(id: 6, message: "第三问", unknown: true)
        precondition(!store.canResumeRun(6))
        store.history?.messages[2].paused_turn = PausedTurn(continued_by: 10, id: 6, message: "第三问", unknown: false)
        precondition(!store.canResumeRun(6))
        let task = try decoder.decode(TaskSnapshot.self, from: Data(#"""
        {"id":3,"run":6,"round":1,"goal":"第三问","status":"paused","can_continue":false,"automatic":false,
         "continued_by":10,"delivery_status":"pending","delivery_retryable":true}
        """#.utf8))
        precondition(task.continued_by == 10 && task.deliveryRecoveryAction == nil)
        // 同一运行从暂停切换回活动时，目录和正文只能保留一个锚点。
        history.progress.turns = [Turn(id: 6, agent_id: 1, status: "running", message: "第三问")]
        precondition(history.questions.filter { $0.id == .turn(6) }.count == 1)
        precondition(!history.shows(history.messages[2]) && history.standalonePause == nil)
        history.messages = []
        history.progress.turns = page.progress.turns
        precondition(history.questions.map(\.id) == [.turn(6), .turn(9)])
        print("PASS inline pauses, live continuation, paged history, stable anchors and guarded recovery")
    }

    @MainActor
    private static func checkReadingPositions(_ api: API, root: URL) async throws {
        let a: Chat = try await api.read("conversations", "POST", [:])
        let b: Chat = try await api.read("conversations", "POST", [:])
        let store = Workspace(api: api, root: root)
        defer { store.closeWindow() }
        func sql(_ text: String) throws {
            let process = Process()
            process.executableURL = URL(fileURLWithPath: "/usr/bin/sqlite3")
            process.arguments = [root.appendingPathComponent("test.sqlite3").path, ".timeout 3000", text]
            try process.run()
            process.waitUntilExit()
            guard process.terminationStatus == 0 else { throw Problem(error: "阅读位置测试数据写入失败") }
        }
        func select(_ chat: Chat) async throws {
            store.select(chat)
            for _ in 0..<300 where store.loading { try await Task.sleep(for: .milliseconds(10)) }
            guard store.history?.conversation.id == chat.id else {
                throw Problem(error: store.issue ?? "打开测试会话失败")
            }
        }
        try sql("""
            WITH RECURSIVE rows(p) AS (SELECT 0 UNION ALL SELECT p+1 FROM rows WHERE p<299)
            INSERT INTO messages(conversation_id, agent_id, position, payload)
            SELECT \(a.id), \(a.default_agent_id), p, json_object('type','message',
                'role',CASE p%2 WHEN 0 THEN 'user' ELSE 'assistant' END,'content','text-'||p) FROM rows
            """)
        try await select(a)
        precondition(store.history?.messages.count == 60)
        await store.loadEarlier()
        let target = TranscriptQuestion.ID.message("m:199:0")
        precondition(store.history?.messages.contains { $0.transcriptID == target } == true)
        store.readingPositions[a.id] = target
        try await select(b)
        try await select(a)
        guard store.history?.messages.contains(where: { $0.transcriptID == target }) == true else {
            throw Problem(error: "会话切回后丢失第二页阅读位置")
        }
        precondition(store.gapRow == nil && store.history?.messages.count == 120)
        while store.history?.earlier != nil {
            let before = store.history?.earlier
            await store.loadEarlier()
            precondition(store.history?.earlier != before)
        }
        let deep = TranscriptQuestion.ID.message("m:13:0")
        store.readingPositions[a.id] = deep
        try await select(b)
        try await select(a)
        precondition(store.history?.messages.count == 120 && store.gapRow != nil)
        precondition(store.history?.messages.contains { $0.transcriptID == deep } == true)
        // 缺口未补齐时再次离开，仍能找回目标页，后台刷新也保留入口。
        try await select(b)
        try await select(a)
        precondition(store.history?.messages.contains { $0.transcriptID == deep } == true)
        store.loading = true
        store.watch(a.id)
        for _ in 0..<300 where store.loading { try await Task.sleep(for: .milliseconds(10)) }
        precondition(!store.loading && store.gapRow != nil)
        for _ in 0..<4 where store.gapRow != nil {
            let gap = store.gapRow
            await store.loadEarlier(inGap: true)
            precondition(store.gapRow != gap)
        }
        precondition(store.gapRow == nil)
        await store.loadEarlier()
        precondition(store.history?.messages.map(\.id) == (0..<300).map { "m:\($0):0" })

        // 旧请求即使在 A → B → A 后返回，也不能影响新的会话或留下加载状态。
        try await select(b)
        store.select(a)
        await Task.yield()
        try await select(b)
        precondition(store.history?.messages.isEmpty == true && store.gapRow == nil)
        try await select(a)
        let pending = Task { await store.loadEarlier(inGap: true) }
        await Task.yield()
        try await select(b)
        await pending.value
        precondition(!store.loadingEarlier && store.gapRow == nil && store.history?.messages.isEmpty == true)
        try sql("UPDATE messages SET payload=json_set(payload,'$.content','replacement') WHERE conversation_id=\(a.id) AND position=13")
        try await select(a)
        precondition(store.readingPositions[a.id] == nil && store.history?.messages.count == 60 && store.gapRow == nil)
        await store.loadEarlier()
        store.readingPositions[a.id] = target
        try await select(b)
        try sql("DELETE FROM messages WHERE conversation_id=\(a.id) AND position>=180")
        try await select(a)
        precondition(store.readingPositions[a.id] == nil && store.history?.messages.count == 60)
        store.readingPositions[a.id] = .message("m:179:0")
        await store.change(a, nil)
        precondition(store.readingPositions[a.id] == nil)
        await store.change(b, nil)
        print("PASS bounded reading restore, gap pagination, refresh, cancellation, edited and deleted records")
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
            window.receiver = Agent(id: 1, model: "test")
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

    @MainActor
    private static func checkWindowRestore(_ api: API, root: URL, chat: Chat) async throws {
        let id = UUID().uuidString
        let url = root.appendingPathComponent("window-\(id).json")
        let image = Data(repeating: 41, count: 8 * 1024 * 1024)
        func window() -> Workspace {
            let store = Workspace(api: api, root: root)
            store.enableRestore(id)
            return store
        }
        let saved = window()
        saved.receiver = Agent(id: 1, model: "test")
        saved.project = chat.project_id
        saved.active = chat
        saved.draft = "上次的项目草稿"
        saved.draftImages = [image]
        saved.closeWindow()
        let original = try Data(contentsOf: url)

        let closing = window()
        let observer = closing.$projects.dropFirst().sink { _ in
            precondition(closing.restoringWindow && !closing.canSend && closing.defaultAgent != 0)
            closing.closeWindow()
        }
        await closing.connect()
        observer.cancel()
        let afterClose = try Data(contentsOf: url)
        precondition(afterClose == original && closing.active == nil && !closing.online)

        let edited = window()
        edited.draft = "启动时输入的普通草稿"
        await edited.connect()
        precondition(edited.active == nil && edited.project == nil)
        precondition(edited.draft == "启动时输入的普通草稿" && edited.draftImages.isEmpty)
        edited.select(chat)
        precondition(edited.draft == "上次的项目草稿" && edited.draftImages == [image])
        edited.closeWindow()

        let switched = window()
        switched.select(nil)
        await switched.connect()
        precondition(switched.active == nil && switched.draft == "启动时输入的普通草稿")
        switched.closeWindow()

        let sameKey = window()
        sameKey.draft = "重新连接前先输入"
        await sameKey.connect()
        precondition(!sameKey.restoringWindow && sameKey.draft == "重新连接前先输入")
        sameKey.select(chat)
        precondition(sameKey.draft == "上次的项目草稿" && sameKey.draftImages == [image])
        sameKey.closeWindow()

        let corrupt = Data("{invalid".utf8)
        try corrupt.write(to: url)
        let failed = window()
        await failed.connect()
        precondition(!failed.restoringWindow && failed.issue?.contains("上次窗口状态无法读取") == true)
        failed.closeWindow()
        let afterFailure = try Data(contentsOf: url)
        precondition(afterFailure == corrupt)
        print("PASS large draft restore, early typing, selection, close and corrupt-state protection")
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
        if CommandLine.arguments.last == "--stdio" { try admissionFixture(); return }
        let attempts = #"{"resources":{"effort":"high","cause":"context_overflow"},"compacted_reads":3,"input_bytes":42,"attempt_errors":[{"attempt":2,"cause":"网络","transport":{"http_status":503,"headers_ms":15,"protocol":"responses","streaming":true,"stream_bytes":8},"partial":true,"retrying":false}]}"#
        let detail = try JSONDecoder().decode(RunDetail.self, from: JSONEncoder().encode(attempts))
        let attempt = detail.fields?.attempt_errors?.first
        precondition(detail.fields?.input_bytes == 42 && attempt?.attempt == 2 && attempt?.partial == true)
        precondition(detail.fields?.resources?.summary == "思考 high\n触发原因 · 模型拒绝过长输入")
        precondition(detail.fields?.toolResultTotal == "本次共收短 3 条工具结果")
        for (automatic, total) in [(0, 0), (2, 2), (2, 3)] {
            let mode = total > automatic ? "tools" : "keep"
            let request = #"{"resources":{"compression":{"mode":"\#(mode)"},"auto_reads":\#(automatic)},"compacted_reads":\#(total)}"#
            let record = try JSONDecoder().decode(RunDetail.self, from: JSONEncoder().encode(request))
            precondition(record.fields?.resources?.contextLabel == (automatic > 0 ? "本次工具结果自动收短 2 条" : nil))
            if mode == "keep" { precondition(record.fields?.resources?.compression?.label == "保留历史") }
            precondition(record.fields?.toolResultTotal == (total > automatic ? "本次共收短 3 条工具结果" : nil))
        }
        print("PASS automatic tool result shortening with retained history and mixed compression totals")
        try checkModelInputTrace()
        precondition(attempt?.transport?.http_status == 503 && attempt?.transport?.protocol == "responses")
        let unknown = try JSONDecoder().decode(RunDetail.self, from: JSONEncoder().encode("保留原文"))
        precondition(unknown.fields == nil && unknown.text == "保留原文")
        try await checkMultiplexing()
        try checkRunOutcomes()
        try checkWorkspaceActivity()
        try checkWebSearch()
        try checkKnowledgeSync()
        try checkSharedKnowledge()
        try checkTaskPhases()
        try checkRunLearning()
        try checkRunRefresh()
        try checkRunList()
        checkComposerInput()
        try checkSupervisor()
        checkEffortScale()
        try checkMessageIDs()
        try checkQuestionDirectory()
        try checkModelSources()
        precondition(["low", "medium", "high", "xhigh", "max"].map(effortName) == ["low", "medium", "high", "xhigh", "max"])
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
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        // 模拟授权回调迟迟未返回，取消或超时都必须回收子进程，允许立即重试。
        let account = LocalService(root: root)
        try checkPausedRows(root: root.appendingPathComponent("paused"))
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
        try await checkModelConcurrency(api)
        let sync = try await api.knowledgeSync()
        precondition(!sync.paired && !sync.enabled && sync.device_id == nil && sync.projects.isEmpty)
        print("PASS new desktop has no paired device and cannot share experience by default")
        try await checkProposals(api)
        let index: Agents = try await api.read("agents")
        precondition(index.agents.count == 1)
        try await checkExecutionSettings(api)
        let project: Project = try await api.read("projects", "POST", ["name": "桌面端测试"])
        let chat: Chat = try await api.read("conversations", "POST", ["project_id": project.id])
        try await checkWindowUpdates(api, root: root, chat: chat)
        try await checkWindowRestore(api, root: root, chat: chat)
        try await checkDraftAdmission(root: root.appendingPathComponent("admission"))
        try await checkDiscussion(root: root.appendingPathComponent("discussion"))
        try await checkWindowConnectionRetry(root: root.appendingPathComponent("startup"))
        try await checkReadingPositions(api, root: root)
        let store = Workspace(api: api, root: root)
        store.receiver = index.current
        store.online = true
        let ordinary: Chat = try await api.read("conversations", "POST", [:])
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
        store.permissions.setDefault(.manual)
        precondition(store.permissions.automationDefaults["global"] as? String == PermissionMode.manual.rawValue)
        precondition(store.permissionMode == .manual)
        store.conversationMode = .readOnly
        precondition(store.permissionMode == .readOnly)
        let shared = PermissionSettings.shared(root)
        precondition(shared.conversations[ordinary.id] == .readOnly)
        let overrides = shared.automationDefaults["conversations"] as? [String: String]
        precondition(overrides?[String(ordinary.id)] == "read_only")
        shared.setDefault(nil)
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
        store.inference = Inference(model: "cli/workbuddy")
        precondition(store.shareImagesWith == nil)
        store.inference = nil
        print("PASS global and conversation permissions, rejected live changes and per-model image consent")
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
        precondition(store.canSend && store.sessionInference == nil)
        store.schedulingEnabled = false
        precondition(!store.canSend)
        store.schedulingEnabled = true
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
        _ = try await restarted.request("conversations/\(chat.id)", "DELETE")
        let empty: Chats = try await restarted.read("conversations?project_id=\(project.id)")
        precondition(empty.conversations.isEmpty)
        var localConfig = config
        localConfig["DOGO_OMLX_MODEL"] = "Qwen4-test"
        localConfig["DOGO_OMLX_PORT"] = "1"
        try await checkSettingsAndDrafts(restarted, root: root)
        await restarted.pipe?.close()
        let local = try API(pipe: HarnessPipe(binary: binary, folder: root, config: localConfig))
        let registered: Agents = try await local.read("agents")
        let localID = registered.default_agent_id
        precondition(registered.agents.count == 1 && localID == index.default_agent_id)
        precondition(registered.current?.model == "test")
        let thread: Chat = try await local.read("conversations", "POST", [:])
        precondition(thread.default_agent_id == localID)
        let catalog: ModelChoices = try await local.read("models")
        precondition(catalog.models.contains { $0.id == "test" } && catalog.models.contains { $0.id == "omlx/Qwen4-test" })
        let snapshot: Agent = try await local.read("agents/\(localID)")
        _ = try await local.request("agents/\(localID)", "PUT", ["revision": snapshot.revision!, "model": "test"])
        await local.pipe?.close()
        let repeatLaunch = try API(pipe: HarnessPipe(binary: binary, folder: root, config: localConfig))
        let again: Agents = try await repeatLaunch.read("agents")
        precondition(again.agents.count == registered.agents.count && again.default_agent_id == localID)
        precondition(again.agents.first { $0.id == localID }?.model == "test")
        print("PASS local model discovery preserves the configured default")
        print("PASS IPC, projects, drafts, failed turn recovery, persistence and delete")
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
        precondition(store.receiver?.id == original && original > 0)
        let policy = data.appendingPathComponent("supervisor/POLICY.md")
        precondition(store.api.pipe?.policyURL.path == policy.resolvingSymlinksInPath().path)
        let valid: Supervision.PolicyStatus = try await api.read("supervisor/policy")
        precondition(valid.enabled && valid.issue == nil && !valid.version.isEmpty)
        let body = try Data(contentsOf: policy)
        func toggle(_ enabled: Bool, _ current: Supervision.PolicyStatus) async throws -> Supervision.PolicyStatus {
            try await api.read("supervisor/policy", "PUT", ["version": current.version, "enabled": enabled])
        }
        let off = try await toggle(false, valid)
        precondition(!off.enabled)
        let on = try await toggle(true, off)
        let afterSwitches = try Data(contentsOf: policy)
        precondition(on.enabled && on.version == valid.version && afterSwitches == body)
        print("PASS execution policy switch preserves original policy text")
        try Data("invalid".utf8).write(to: policy, options: .atomic)
        let fallback: Supervision.PolicyStatus = try await api.read("supervisor/policy")
        precondition(fallback.version == valid.version && fallback.enabled == valid.enabled)
        precondition(fallback.issue?.contains("POLICY.md") == true)
        try body.write(to: policy, options: .atomic)
        let restored: Supervision.PolicyStatus = try await api.read("supervisor/policy")
        precondition(restored.issue == nil && restored.version == valid.version)
        print("PASS external policy path, invalid edit, fallback and status refresh")
        let chat: Chat = try await api.read("conversations", "POST", [:])
        let another: Chat = try await api.read("conversations", "POST", [:])
        precondition(chat.default_agent_id == original && another.default_agent_id == original)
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
            throw Problem(error: "无法找到归档会话，归档 \(store.showingArchive)，错误 \(store.issue ?? "无")")
        }
        store.select(archived)
        precondition(!store.canSend && store.draft == "保留草稿")
        await store.change(archived, ["archived":false, "pinned":false])
        precondition(!store.showingArchive && store.active?.pinned == false)
        let backup = try await store.manageData(in: root, restore: false)
        precondition(FileManager.default.fileExists(atPath: backup.appendingPathComponent("window-main.json").path))
        await store.deleteProject(project.id)
        precondition(store.defaultAgent == original && store.projects.isEmpty)
        store.closeWindow()
        await api.pipe?.close()
        print("PASS project and conversation management, archive drafts and backup")
    }

    @MainActor
    static func checkSettingsAndDrafts(_ api: API, root: URL) async throws {
        let store = Workspace(api: api, root: root)
        store.online = true
        let index: Agents = try await api.read("agents")
        store.receiver = index.current
        let current: Agent = try await api.read("agents/1")
        var policy: AssistantTools = try await api.read("agents/1/tools")
        policy.read_file = true
        var options = AssistantPreferences()
        options.history_mode = "dialogue"
        options.skill_mode = "selected"
        _ = try await api.request("skills", "POST", ["action":"install", "name":"demo", "body":"# shared"])
        options.skills = ["demo", "global/demo"]
        let saved = try await store.saveSettings(id: 1, revision: current.revision, model: "test",
                                             instructions: "检查", memory: "", preferences: options, tools: policy)
        await store.refreshSkills()
        precondition(store.usableSkills.map(\.name) == ["global/demo"])
        precondition(saved.id == current.id && store.receiver?.preferences == options)
        precondition(store.receiver?.instructions == "检查")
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
        store.select(b)
        for _ in 0..<150 where store.loadingSpaces { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.selectedSpace == spaces[0].id && !store.needsSpace)
        store.chooseSpace(spaces[1].id)
        store.draft = "second"
        store.select(a)
        for _ in 0..<100 where store.loading || store.loadingSpaces { try await Task.sleep(for: .milliseconds(10)) }
        precondition(store.draft == "first" && store.inference == Inference(model: "test"))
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
        print("PASS atomic settings, skills, model override, same-name folders and failed drafts")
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
        precondition(agents.agents.count == 1 && agents.current?.model.hasPrefix("omlx/") == true)
        store.receiver = agents.current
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
        let path = "agents/\(store.defaultAgent)/tools"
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
    // 测试子进程在收到完整请求后暂停回执。输入变更发生在请求与受理之间，不依赖计时。
    private static func admissionFixture() throws {
        var pending: Int?, waiting: Int?
        var sent = [[String: Any]]()
        let startup = ProcessInfo.processInfo.environment["DOGO_TEST_CONNECTION_FIXTURE"] == "1"
        var startupRequests = [String]()
        var agents = 0
        func reply(_ id: Int, _ value: Any) throws {
            let body = try JSONSerialization.data(withJSONObject: value)
            try FileHandle.standardOutput.write(contentsOf: Data("{\"request_id\":\(id),\"response\":".utf8) + body + Data("}\n".utf8))
        }
        while let line = readLine() {
            let frame = try JSONSerialization.jsonObject(with: Data(line.utf8)) as! [String: Any]
            guard let id = frame["request_id"] as? Int, let path = frame["path"] as? String else { continue }
            if startup && path != "startup-requests", let method = frame["method"] as? String {
                startupRequests.append("\(method) \(path)")
            }
            switch path {
            case "conversations/7/turns", "conversations/7/turns/4/steer", "conversations/7/turns/4/discuss", "conversations/8/turns":
                pending = id
                sent.append(frame)
                if let waiter = waiting { try reply(waiter, frame); waiting = nil }
            case "submitted":
                if pending != nil { try reply(id, sent.last!) } else { waiting = id }
            case "conversations/7/messages?limit=30&timeline=true" where ProcessInfo.processInfo.environment["DOGO_TEST_DISCUSSION"] == "1":
                try reply(id, JSONSerialization.jsonObject(with: Data(Self.discussionFixture.utf8)))
            case "accept", "reject":
                try reply(pending!, path == "reject" ? ["error":"拒绝受理"] : [:])
                pending = nil
                try reply(id, [:])
            case "projects/3/workspaces":
                try reply(id, ["workspaces": [["id":5, "root":"/fixture"]], "default_workspace_id":5])
            case "agents":
                agents += 1
                if startup && (agents == 1 || agents == 3) {
                    try reply(id, ["error":Problem.localTimeout])
                } else {
                    try reply(id, ["agents":[["id":1, "model":"test"]], "default_agent_id":1])
                }
            case "models":
                let models: [[String: Any]] = startup ? [[
                    "id":"test", "label":"重连模型", "name":"重连模型",
                    "source":"测试", "source_id":"fixture", "efforts":[]
                ]] : []
                try reply(id, ["models":models])
            case "projects":
                try reply(id, ["projects":startup ? [["id":3, "name":"重连项目"]] : []])
            case "activity": try reply(id, ["tasks":[]])
            case _ where path.hasPrefix("conversations?"): try reply(id, ["conversations":[]])
            case "conversations/7/fork":
                try reply(id, ["id":8, "title":"新分支", "default_agent_id":1])
            case "conversations/7/images/original?preview=false&offset=0":
                try reply(id, ["total":1, "data":"AQ=="])
            case "conversations":
                try reply(id, ["id":9, "title":"项目草稿", "default_agent_id":1, "project_id":3])
            case "conversations/9/turns":
                sent.append(frame)
                try reply(id, [:])
            case "requests": try reply(id, sent)
            case "startup-requests": try reply(id, startupRequests)
            default: try reply(id, [:])
            }
        }
    }

    private static let discussionFixture = #"""
    {"conversation":{"id":7,"title":"订单","default_agent_id":1},
     "messages":[{"id":"m:1:0","role":"user","content":"原任务","question_position":1,
                  "discussions":[{"id":1,"message":"先讨论","status":"answered","answer":"可以","reason":"未改变范围",
                                  "revisit_after":2,"deadline_batch":7},
                                 {"id":2,"message":"是否切换","status":"failed"}]},
                 {"id":"m:2:0","role":"user","content":"旧调整","steering":"applied","discussion_id":1}],
     "progress":{"turns":[{"id":4,"agent_id":1,"status":"running","message":"执行中",
               "can_steer":true,"can_discuss":true,"running_model":"test",
               "command":{"id":8,"pending":true,"kind":"command","command":"pwd","once":false},
               "steering":[{"message":"新增约束","pending":true},{"message":"直接引导","pending":false}],
               "discussions":[{"id":3,"message":"明确要求","status":"answered","answer":"收到",
                              "reason":"范围变更","ordinal":1,"instruction":"新增约束","revisit_after":1,"deadline_batch":3},
                             {"id":4,"message":"架构讨论","status":"pending"}]}]}}
    """#

    @MainActor
    private static func checkDiscussion(root: URL) async throws {
        let decode = JSONDecoder()
        let history = try decode.decode(History.self, from: Data(discussionFixture.utf8))
        let turn = history.progress.turns.first!
        precondition(turn.userGuidance.map(\.element.message) == ["直接引导"])
        precondition(turn.discussions?.map(\.decisionLabel) == ["已提交执行调整", "讨论待处理"])
        precondition(turn.discussions?.map(\.revisitLabel) == ["约定第 3 批工具调用后复查", nil])
        precondition(history.questions.count == 2)
        let roundTrip = try decode.decode(History.self, from: JSONEncoder().encode(history))
        precondition(roundTrip.messages[0].discussions?.map(\.decisionLabel) == ["未调整执行", "讨论失败"])
        precondition(roundTrip.messages[0].discussions?.map(\.revisitLabel) == ["约定第 7 批工具调用后复查", nil])
        precondition(roundTrip.messages[0].discussions?.first?.revisit_after == 2)
        precondition(roundTrip.progress.turns.first?.discussions?.first?.deadline_batch == 3)
        precondition(roundTrip.messages[1].discussion_id == 1)
        let assigned = try decode.decode([RunDiscussion].self, from: Data(#"""
            [{"id":20,"status":"pending","message":"查函数",
              "agents":[{"id":11,"message":"汇总函数","status":"running","progress":"正在查阅","reason":"需读取文件"},
                        {"id":12,"message":"检查用途","status":"paused","reason":""}]},
             {"id":21,"status":"answered","message":"补问题","answer":"清单已列出",
              "agents":[{"id":13,"message":"查清单","status":"completed","reason":"查证"}]},
             {"id":22,"status":"answered","message":"改动","ordinal":1,"instruction":"改变主线",
              "agents":[{"id":14,"message":"复核","status":"interrupted","reason":"已改口"}]}]
            """#.utf8))
        let published = try decode.decode([RunDiscussion].self, from: JSONEncoder().encode(assigned))
        precondition(published == assigned)
        precondition(published.map(\.decisionLabel) == ["独立分派", "独立分派", "独立分派 · 已提交执行调整"])
        precondition(published[0].agents?.first?.progress == "正在查阅")
        precondition(published.flatMap { $0.agents ?? [] }.map { $0.outcome.label } == ["执行中","已暂停","已完成","已中断"])
        let results = try decode.decode([RunDiscussion.Assignment].self, from: Data(#"""
            [{"id":18,"message":"核对明细","status":"partial","reason":"需要交叉验证",
              "public_summary":"已核对 12 条","public_blocker":"第 13 条缺少凭证",
              "detail":{"report":"private report","items":["private item"],"evidence":["private source"]}},
             {"id":19,"message":"查远程","status":"blocked","reason":"查漏项","public_blocker":"未授权"},
             {"id":20,"message":"旧任务","status":"failed","reason":"验证","report":"private legacy report"},
             {"id":21,"message":"查本地","status":"completed","reason":"","public_summary":"全部一致"}]
            """#.utf8))
        precondition(results.map { $0.outcome.label } == ["部分完成", "受阻", "失败", "已完成"])
        precondition(results[0].reason == "需要交叉验证" && results[0].public_summary == "已核对 12 条")
        precondition(results[0].public_blocker == "第 13 条缺少凭证")
        precondition(results[1].public_summary == nil && results[1].public_blocker == "未授权")
        precondition(results[2].public_summary == nil && results[2].public_blocker == nil)
        precondition(results[3].public_summary == "全部一致" && results[3].public_blocker == nil)
        let encoded = try JSONEncoder().encode(results)
        precondition(!String(decoding: encoded, as: UTF8.self).contains("private"))
        let decoded = try decode.decode([RunDiscussion.Assignment].self, from: encoded)
        precondition(decoded == results)
        print("PASS public assignment outcomes, distinct blocker and dispatch reasons, private report isolation")
        print("PASS independent discussion assignments, progress, return and combined intervention")
        let step = try decode.decode(SavedStep.self, from: Data(#"""
        {"kind":"control","name":"supervisor_discussion","status":"failed","detail":"讨论中"}
        """#.utf8))
        precondition(step.isModelRequest && step.controlDetail == "讨论中" && step.outcome?.label == "讨论请求失败")
        let work = try decode.decode(SavedStep.self, from: Data(#"""
        {"kind":"control","name":"supervisor_assignment","status":"started","detail":"{\"agent_id\":11,\"message\":\"核对清单\"}"}
        """#.utf8))
        precondition(work.isModelRequest && work.controlDetail == "执行 Agent #11 · 核对清单")
        let merge = try decode.decode(SavedStep.self, from: Data(#"""
        {"kind":"control","name":"supervisor_merge","status":"completed","detail":"{\"agent_id\":11,\"files\":2}"}
        """#.utf8))
        precondition(!merge.isModelRequest && merge.controlDetail == "执行 Agent #11 · 合并 2 个文件")
        let revisit = try decode.decode(SavedStep.self, from: Data(#"""
        {"kind":"control","name":"supervisor_decision","status":"started","detail":"discussion_due"}
        """#.utf8))
        precondition(revisit.controlDetail == "唤醒原因 · 到达约定的讨论复查批次")

        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let pipe = try HarnessPipe(binary: Bundle.main.executableURL!, folder: root, config: ["DOGO_TEST_DISCUSSION":"1"])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        store.active = history.conversation
        store.history = history
        store.online = true
        store.models = [ModelChoice(id: "test", label: "测试", efforts: [], image_mode: "native")]
        store.draftImages = [Data([1])]
        precondition(store.discussionTarget == nil && store.canSteer)
        store.draftImages = []
        store.draft = String(repeating: "字", count: 6000)
        await store.discuss(turn)
        precondition(store.issue?.contains("16 KiB") == true)
        store.draft = "讨论架构"
        store.history?.progress.turns[0].can_discuss = false
        precondition(store.discussionTarget != nil && !store.canDiscuss)
        store.history?.progress.turns[0].can_discuss = nil
        precondition(store.discussionTarget == nil && store.canSteer)
        store.history?.progress.turns[0].can_discuss = true
        precondition(store.canDiscuss && store.discussionTarget?.command?.id == 8)
        let expired = Turn(id: 3, agent_id: 1, status: "running", message: "旧任务", can_discuss: true)
        await store.discuss(expired)
        let before = try await JSONSerialization.jsonObject(with: api.request("requests")) as! [[String: Any]]
        precondition(before.isEmpty && store.draft == "讨论架构")
        func send(_ route: String, accept: Bool) async throws -> String {
            let call = Task {
                if route == "discuss" { await store.discuss(turn) }
                else { await store.steer(turn) }
            }
            let frame = try await JSONSerialization.jsonObject(with: api.request("submitted")) as! [String: Any]
            precondition(frame["path"] as? String == "conversations/7/turns/4/" + route)
            let body = frame["body"] as! [String: Any]
            precondition(body.count == 2 && body["message"] as? String == "讨论架构")
            if accept { store.draft = "下一句" }
            _ = try await api.request(accept ? "accept" : "reject")
            await call.value
            precondition(store.draft == (accept ? "下一句" : "讨论架构"))
            return body["request_id"] as! String
        }
        let failed = try await send("discuss", accept: false)
        let retry = try await send("discuss", accept: false)
        let steer = try await send("steer", accept: false)
        let accepted = try await send("discuss", accept: true)
        precondition(failed == retry && retry != steer && steer != accepted)
        precondition(store.discussionTarget?.command?.id == 8)
        store.closeWindow()
        await pipe.close()
        print("PASS live discussion with pending approval, endpoint binding, draft recovery and historical decision labels")
    }

    @MainActor
    private static func checkDraftAdmission(root: URL) async throws {
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let pipe = try HarnessPipe(binary: Bundle.main.executableURL!, folder: root, config: [:])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        let window = UUID().uuidString
        store.enableRestore(window)
        store.receiver = Agent(id: 1, model: "test")
        store.models = [ModelChoice(id: "test", label: "测试", efforts: [], image_mode: "native")]
        store.online = true
        let chat = Chat(id: 7, title: "原会话", default_agent_id: 1, project_id: nil)
        store.active = chat
        let file = try JSONDecoder().decode(TextAttachment.self, from: Data(#"{"name":"a","text":"原文件"}"#.utf8))
        let image = Data([1])
        func submitted(_ endpoint: String, _ message: String) async throws {
            let data = try await api.request("submitted")
            let frame = try JSONSerialization.jsonObject(with: data) as! [String: Any]
            precondition(frame["path"] as? String == endpoint)
            let body = frame["body"] as! [String: Any]
            precondition(body["images"] as? [String] == ["AQ=="] && body["message"] as? String == message)
        }
        store.draft = "继续"
        store.draftImages = [image]
        store.draftFiles = [file]
        let first = Task { await store.submit() }
        try await submitted("conversations/7/turns", "继续" + file.content)
        store.draft = ""
        store.draft = "继续"
        store.select(nil)
        store.select(chat)
        _ = try await api.request("accept")
        await first.value
        guard store.draft == "继续", store.draftImages.isEmpty, store.draftFiles.isEmpty else {
            throw Problem(error: "普通提交受理后，同文新草稿被清空或旧附件仍在")
        }
        store.loading = false
        let turn = Turn(id: 4, agent_id: 1, status: "running", message: "运行中", running_model: "test", can_steer: true)
        store.history = History(messages: [], conversation: chat, progress: ProgressState(turns: [turn], last_failure: nil))
        store.draftImages = [image]
        store.draftFiles = [file]
        let steer = Task { await store.steer(turn) }
        try await submitted("conversations/7/turns/4/steer", "继续" + file.content)
        store.draft = "其他"
        store.draft = "继续"
        store.draftImages.append(Data([2]))
        store.draftFiles.append(file)
        _ = try await api.request("accept")
        await steer.value
        precondition(store.draft == "继续" && store.draftImages == [Data([2])] && store.draftFiles == [file])
        let question = try JSONDecoder().decode(Message.self, from: Data(#"{"id":"m:1:0","role":"user","content":"原问题","images":["original"],"question_position":1}"#.utf8))
        let replay = Task { await store.regenerate(source: chat, question: question, text: "重发") }
        try await submitted("conversations/8/turns", "重发")
        store.draft = "新的正文"
        _ = try await api.request("accept")
        await replay.value
        precondition(store.draft == "新的正文" && store.draftImages.isEmpty)
        let branch = store.active!
        store.loading = false
        store.draftImages = [image]
        let replacement = Task { await store.submit() }
        try await submitted("conversations/8/turns", "新的正文")
        store.draftImages = [Data([3])]
        _ = try await api.request("accept")
        await replacement.value
        precondition(store.draft.isEmpty && store.draftImages == [Data([3])])
        store.loading = false
        store.draft = "测试拒绝"
        store.draftImages = [image]
        let rejected = Task { await store.submit() }
        try await submitted("conversations/8/turns", "测试拒绝")
        store.draft = "拒绝时继续编辑"
        _ = try await api.request("reject")
        await rejected.value
        precondition(store.draft == "拒绝时继续编辑" && store.draftImages == [image])
        store.select(nil, project: 3)
        store.draft = "加载时"
        let change = store.$spaces.dropFirst().prefix(1).sink { _ in store.draft = "不应发出" }
        await store.submit()
        change.cancel()
        precondition(store.active == nil && store.draft == "不应发出" && store.selectedSpace == 5)
        store.select(nil, project: 3)
        let attachment = store.$spaces.dropFirst().prefix(1).sink { _ in store.draftFiles = [file] }
        await store.submit()
        attachment.cancel()
        precondition(store.active == nil && store.draftFiles == [file])
        store.select(nil, project: 3)
        let revisit = Task {
            store.select(nil)
            store.select(nil, project: 3)
        }
        await store.submit()
        await revisit.value
        precondition(store.active == nil && store.draft == "不应发出" && store.draftFiles == [file])
        store.select(nil, project: 3)
        await store.submit()
        let sent = try await JSONSerialization.jsonObject(with: api.request("requests")) as! [[String: Any]]
        precondition(sent.count == 6 && (sent.last?["body"] as? [String: Any])?["workspace_id"] as? Int == 5)
        store.closeWindow()
        let restored = Workspace(api: api, root: root)
        restored.enableRestore(window)
        await restored.connect()
        restored.select(chat)
        precondition(restored.draft == "继续" && restored.draftImages == [Data([2])] && restored.draftFiles == [file])
        restored.select(branch)
        precondition(restored.draft == "拒绝时继续编辑" && restored.draftImages == [image])
        restored.closeWindow()
        await pipe.close()
        print("PASS in-flight drafts, attachment ownership, steering, replay, rejection and directory selection")
    }

    @MainActor
    private static func checkWindowConnectionRetry(root: URL) async throws {
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let pipe = try HarnessPipe(binary: Bundle.main.executableURL!, folder: root,
                                   config: ["DOGO_TEST_CONNECTION_FIXTURE":"1"])
        let api = API(pipe: pipe)
        let store = Workspace(api: api, root: root)
        let window = UUID().uuidString
        let state = root.appendingPathComponent("window-\(window).json")
        let previous = Workspace(api: api, root: root)
        previous.enableRestore(window)
        previous.receiver = Agent(id: 1, model: "test")
        previous.project = 3
        previous.draft = "尚未提交的草稿"
        previous.closeWindow()
        var saved = try JSONSerialization.jsonObject(with: Data(contentsOf: state)) as! [String: Any]
        let priorSubmission = ["7":["id":"original-submission", "payload":"e30="]]
        saved["requests"] = priorSubmission
        try JSONSerialization.data(withJSONObject: saved).write(to: state)
        store.enableRestore(window)
        await store.connect()
        precondition(!store.online && store.models.isEmpty && store.projects.isEmpty && pipe.running)
        precondition(store.issue?.contains("等待本地服务就绪超时，将自动重连") == true)

        let retry = Task { await store.maintainConnection() }
        defer { retry.cancel(); store.closeWindow() }
        let deadline = ContinuousClock.now + .seconds(5)
        while (!store.online || store.connecting) && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(20))
        }
        precondition(store.online && !store.connecting && store.api.pipe === pipe && pipe.running)
        precondition(store.issue == nil && store.models.map(\.id) == ["test"],
                     "重连初始化未完成：\(store.issue ?? "无提示")，模型 \(store.models.map(\.id))")
        precondition(store.projects.map(\.id) == [3] && store.project == 3 && store.draft == "尚未提交的草稿")
        let requests: [String] = try await api.read("startup-requests")
        precondition(requests.filter { $0 == "GET agents" }.count == 2)
        precondition(requests.filter { $0 == "PUT automation/permissions" }.count == 1)
        precondition(requests.filter { $0 == "POST automation/open" }.count <= 1)
        precondition(!requests.contains { $0.hasPrefix("POST conversations") })
        store.closeWindow()
        let document = try JSONSerialization.jsonObject(with: Data(contentsOf: state)) as? [String: Any]
        let submissions = document?["requests"] as? [String: [String: String]]
        precondition(submissions == priorSubmission)

        let closing = Workspace(api: api, root: root)
        await closing.connect()
        precondition(!closing.online && closing.issue?.contains("等待本地服务就绪超时，将自动重连") == true)
        let (started, signal) = AsyncStream<Void>.makeStream()
        let closeRetry = Task {
            signal.yield(())
            signal.finish()
            await closing.maintainConnection()
        }
        defer { closeRetry.cancel(); closing.closeWindow() }
        for await _ in started { break }
        closing.closeWindow()
        try await Task.sleep(for: .milliseconds(1200))
        let afterClose: [String] = try await api.read("startup-requests")
        precondition(afterClose.filter { $0 == "GET agents" }.count == 3)
        precondition(!closing.online && pipe.running)
        await pipe.close()
        print("PASS startup timeout retries on the same pipe, restores drafts, and stops when the window closes")
    }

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

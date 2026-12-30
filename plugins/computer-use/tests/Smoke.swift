import AppKit

/// 使用真实 Swift 管道和 Cua Driver，模型、数据库、工作目录、目标窗口都在夹具内。
@main struct Smoke {
    @MainActor static func main() async throws {
        _ = NSApplication.shared
        let root = URL(fileURLWithPath: CommandLine.arguments[1])
        let server = URL(fileURLWithPath: CommandLine.arguments[2])
        let targetPID = Int(CommandLine.arguments[4])!
        let config = [
            "HOME": root.path,
            "DOGO_DB_PATH": root.appendingPathComponent("smoke.db").path,
            "DOGO_CHATGPT_DIR": root.appendingPathComponent("empty").path,
            "DOGO_DEFAULT_WORKSPACE": root.path, "LLM_MODEL":"fixture",
            "DOGO_VISION_MODELS":"fixture", "LLM_API_KEY":"fixture",
            "LLM_API_URL":"http://127.0.0.1:\(CommandLine.arguments[3])/chat/completions",
            "NO_PROXY":"127.0.0.1", "DOGO_OMLX_PORT":"1", "DOGO_OMLX_MODEL":""
        ]
        let pipe = try HarnessPipe(binary: server, folder: root, config: config)
        let api = API(pipe: pipe)
        let index: Agents = try await api.read("agents")
        precondition(index.agents.count == 1)
        let toolsPath = "agents/\(index.default_agent_id)/tools"
        var policy: AssistantTools = try await api.read(toolsPath)
        precondition(!policy.computer_use)
        let chat: Chat = try await api.read("conversations", "POST")
        let path = "conversations/\(chat.id)"
        var previewed = false
        var outlined = false
        var approved = false
        for (enabled, mode, message) in [(false, "full", "disabled"), (true, "workspace", "exercise"),
                                        (true, "read_only", "readonly"), (false, "full", "disabled")] {
            policy.computer_use = enabled
            let fields = try JSONSerialization.jsonObject(with: JSONEncoder().encode(policy)) as? [String:Any]
            _ = try await api.request(toolsPath, "PUT", fields)
            policy = try await api.read(toolsPath)
            _ = try await api.request(path + "/turns", "POST", [
                "message":message, "permission_mode":mode])
            var finished = false
            for _ in 0..<600 {
                for panel in NSApp.windows.compactMap({ $0 as? NSPanel }) where panel.isVisible {
                    if panel.title.hasPrefix("DogO · ") {
                        let images = panel.contentView?.subviews.compactMap { $0 as? NSImageView } ?? []
                        previewed = previewed || images.contains { $0.image != nil }
                    } else if panel.ignoresMouseEvents && panel.contentView?.layer?.borderWidth == 3 {
                        outlined = true
                    }
                }
                let data = try await api.request(path + "/progress")
                let obj = try JSONSerialization.jsonObject(with: data) as? [String:Any]
                guard let turns = obj?["turns"] as? [[String: Any]] else { throw Problem(error: "缺少运行状态") }
                if turns.isEmpty { finished = true; break }
                if let turn = turns.first, let card = turn["command"] as? [String: Any], card["pending"] as? Bool == true {
                    // 测试仅允许本次启动的夹具窗口点击一次，拒绝其他操作。
                    guard !approved, message == "exercise", card["once"] as? Bool == true,
                          card["tool"] as? String == "computer_call",
                          let run = turn["id"] as? Int, let step = card["id"] as? Int,
                          let raw = card["arguments"] as? String,
                          let call = try JSONSerialization.jsonObject(with: Data(raw.utf8)) as? [String: Any],
                          call["name"] as? String == "click",
                          let args = call["arguments"] as? [String: Any],
                          args["pid"] as? Int == targetPID, args["window_id"] is Int,
                          args["element_token"] is String else { throw Problem(error: "夹具外的审批请求") }
                    _ = try await api.request("\(path)/turns/\(run)/commands/\(step)", "POST", ["allow":true])
                    approved = true
                }
                try await Task.sleep(for: .milliseconds(50))
            }
            guard finished else { throw Problem(error: "夹具测试超时") }
        }
        guard approved && outlined && previewed else {
            throw Problem(error: "窗口标记=\(outlined)，悬浮预览=\(previewed)")
        }
        await pipe.close()
        try await Task.sleep(for: .milliseconds(700))
        precondition(!NSApp.windows.contains { $0.isVisible && $0.title.hasPrefix("DogO · ") })
        print("PASS: visible outline, window preview and panel cleanup")
    }
}

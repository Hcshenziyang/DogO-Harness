import AppKit

/// 使用真实 Swift 管道和 Cua Driver，模型、数据库、工作目录、目标窗口都在夹具内。
@main struct Smoke {
    @MainActor static func main() async throws {
        _ = NSApplication.shared
        let root = URL(fileURLWithPath: CommandLine.arguments[1])
        let server = URL(fileURLWithPath: CommandLine.arguments[2])
        let config = [
            "DOGO_DB_PATH": root.appendingPathComponent("smoke.db").path,
            "DOGO_CHATGPT_DIR": root.appendingPathComponent("empty").path,
            "DOGO_DEFAULT_WORKSPACE": root.path, "LLM_MODEL":"fixture",
            "DOGO_VISION_MODELS":"fixture", "LLM_API_KEY":"fixture",
            "LLM_API_URL":"http://127.0.0.1:\(CommandLine.arguments[3])/chat/completions",
            "NO_PROXY":"127.0.0.1", "DOGO_OMLX_PORT":"1", "DOGO_OMLX_MODEL":""
        ]
        let pipe = try HarnessPipe(binary: server, folder: root, config: config)
        let api = API(pipe: pipe)
        var policy: AssistantTools = try await api.read("agents/1/tools")
        precondition(!policy.computer_use)
        let chat: Chat = try await api.read("conversations", "POST", ["agent_id":1])
        let path = "conversations/\(chat.id)"
        var previewed = false
        var outlined = false
        for enabled in [false, true, false] {
            policy.computer_use = enabled
            let fields = try JSONSerialization.jsonObject(with: JSONEncoder().encode(policy)) as? [String:Any]
            _ = try await api.request("agents/1/tools", "PUT", fields)
            policy = try await api.read("agents/1/tools")
            _ = try await api.request(path + "/turns", "POST", [
                "message":enabled ? "exercise" : "disabled", "permission_mode":"read_only"])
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
                if let turns = obj?["turns"] as? [Any], turns.isEmpty { break }
                try await Task.sleep(for: .milliseconds(50))
            }
        }
        guard outlined && previewed else {
            throw Problem(error: "窗口标记=\(outlined)，悬浮预览=\(previewed)")
        }
        await pipe.close()
        try await Task.sleep(for: .milliseconds(700))
        precondition(!NSApp.windows.contains { $0.isVisible && $0.title.hasPrefix("DogO · ") })
        print("PASS: visible outline, window preview and panel cleanup")
    }
}

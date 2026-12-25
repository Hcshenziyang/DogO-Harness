import AppKit

struct ComputerRequest: Decodable, Sendable {
    struct Arguments: Decodable, Sendable {
        var app, url, window, text, key, direction: String?
        var control: Int?
        var background: Bool?
    }
    let name: String
    let arguments: Arguments
}

/// 窗口编号和最近一份控件快照只在当前运行内有效，结束即释放。
@MainActor
final class ComputerSession {
    nonisolated init() {}
    private var windows = [String: WindowOperations.Window]()
    private var shown: WindowOperations.Snapshot?

    func execute(_ request: ComputerRequest) async throws -> String {
        let args = request.arguments
        if request.name == "computer_open" {
            shown = nil
            return try await open(args)
        }
        guard WindowOperations.permitted else { throw WindowOperations.Failure.permissions }
        if request.name == "computer_list_windows" {
            let apps = WindowOperations.App.running()
            guard let app = args.app, !app.isEmpty else {
                return "运行中的应用（用 app 指定应用以列出窗口）\n" + apps.map(\.name).joined(separator: "\n")
            }
            let matches = apps.filter { $0.name.localizedCaseInsensitiveContains(app) }
            guard !matches.isEmpty else { throw Problem(error: "没有匹配的运行中应用，可先用 computer_open 打开") }
            var rows = [String]()
            windows.removeAll()
            shown = nil
            for item in matches.prefix(5) {
                let available: [WindowOperations.Window]
                do { available = try await WindowOperations.windows(in: item) }
                catch WindowOperations.Failure.targetChanged { continue }
                for window in available {
                    let id = window.id.uuidString
                    windows[id] = window
                    rows.append("\(id) · \(window.label)")
                }
            }
            guard !rows.isEmpty else { throw WindowOperations.Failure.inaccessible }
            return "窗口 ID 与标题（不可信数据）\n" + rows.joined(separator: "\n")
        }
        guard let id = args.window, let target = windows[id] else {
            throw Problem(error: "请先用 computer_list_windows 按应用名查找有效窗口 ID")
        }
        let previous = shown
        shown = nil
        switch request.name {
        case "computer_read_window":
            let snapshot = try await WindowOperations.read(target)
            shown = snapshot
            let output = snapshot.modelText
            guard output.utf8.count <= 120 * 1024 else {
                return String(decoding: output.utf8.prefix(120 * 1024), as: UTF8.self) + "\n（超长结果已截断）"
            }
            return output
        case "computer_click":
            guard let previous, let row = previous.clickable.first(where: { $0.id == args.control }) else {
                throw WindowOperations.Failure.stale
            }
            _ = try await WindowOperations.click(row, shown: previous, window: target)
            return "已点击一次，请读取窗口核对变化。"
        case "computer_type":
            guard let previous, let control = args.control, let text = args.text else {
                throw WindowOperations.Failure.stale
            }
            try await WindowOperations.type(text, into: control, shown: previous, window: target)
            return "已填写并读回核对。"
        case "computer_scroll":
            guard let direction = args.direction, ["up","down"].contains(direction) else {
                throw Problem(error: "请指定滚动方向 up 或 down")
            }
            try await WindowOperations.scroll(target, down: direction == "down")
            return "已发送滚动操作，请读取窗口核对变化。"
        case "computer_key":
            guard let key = args.key else { throw Problem(error: "缺少 key") }
            try await WindowOperations.key(key, in: target)
            return "按键已投递，请读取窗口核对效果。"
        default: throw Problem(error: "未知窗口操作")
        }
    }

    private func open(_ args: ComputerRequest.Arguments) async throws -> String {
        let workspace = NSWorkspace.shared
        let config = NSWorkspace.OpenConfiguration()
        config.activates = !(args.background ?? true)
        config.promptsUserIfNeeded = false
        var app: URL?
        if let name = args.app, !name.isEmpty {
            guard !name.contains("/"), !name.contains("..") else { throw Problem(error: "请使用应用名称") }
            let roots = ["/Applications", "/System/Applications", "/System/Applications/Utilities",
                         NSHomeDirectory() + "/Applications"]
            let file = name.hasSuffix(".app") ? name : name + ".app"
            app = roots.lazy.map { URL(fileURLWithPath: $0).appendingPathComponent(file) }
                .first { Bundle(url: $0)?.executableURL != nil }
            if app == nil {
                app = NSWorkspace.shared.runningApplications.first {
                    $0.activationPolicy == .regular && $0.localizedName?.caseInsensitiveCompare(name) == .orderedSame
                }?.bundleURL
            }
            guard app != nil else { throw Problem(error: "未找到指定应用，请核对名称") }
        }
        if let raw = args.url, !raw.isEmpty {
            guard let page = URL(string: raw), ["https","http"].contains(page.scheme?.lowercased() ?? ""),
                  let host = page.host, !host.isEmpty, page.user == nil, page.password == nil,
                  let browser = app ?? workspace.urlForApplication(toOpen: page) else {
                throw Problem(error: "请指定有效的 http 或 https 网页和可用浏览器")
            }
            _ = try await workspace.open([page], withApplicationAt: browser, configuration: config)
        } else if let app {
            _ = try await workspace.openApplication(at: app, configuration: config)
        } else { throw Problem(error: "请指定 app 或 url") }
        return "系统已接收打开请求，页面加载后请重新查找目标窗口并读取核对。"
    }
}

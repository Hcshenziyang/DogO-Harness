import AppKit
import ScreenCaptureKit

/// 每轮只展示当前执行者的目标。预览由本地单窗口采集刷新，不经 MCP 或会话历史。
@MainActor
final class CuaMonitor {
    private let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 306, height: 248),
                                styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView],
                                backing: .buffered, defer: false)
    private let border = NSPanel(contentRect: .zero, styleMask: [.nonactivatingPanel, .borderless],
                                 backing: .buffered, defer: false)
    private let image = NSImageView()
    private let title = NSTextField(labelWithString: "")
    private let status = NSTextField(labelWithString: "")
    private var task: Task<Void, Never>?
    private var target: (pid: Int32, id: CGWindowID)?
    private var targetApp: NSRunningApplication?
    private var bindings = [(key: String, pid: Int32, id: CGWindowID)]()
    private var onControl: ((String) -> Void)?
    private static var slots = Set<Int>()
    private let slot: Int

    init(agent: String, control: @escaping (String) -> Void) {
        onControl = control
        slot = (0...Self.slots.count).first { !Self.slots.contains($0) } ?? 0
        Self.slots.insert(slot)
        panel.titlebarAppearsTransparent = true
        panel.titleVisibility = .hidden
        panel.isMovableByWindowBackground = true
        panel.hidesOnDeactivate = false
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.isReleasedWhenClosed = false
        panel.title = "DogO · " + agent
        let visible = NSScreen.main?.visibleFrame ?? .zero
        let rows = max(1, Int(visible.height / 264))
        panel.setFrameOrigin(NSPoint(x: visible.maxX - 322 - CGFloat(slot / rows) * 318,
                                     y: visible.minY + 16 + CGFloat(slot % rows) * 260))
        title.stringValue = "●  " + panel.title
        title.font = .systemFont(ofSize: 13, weight: .semibold)
        title.textColor = .systemIndigo
        title.frame = NSRect(x: 14, y: 219, width: 278, height: 19)
        status.frame = NSRect(x: 14, y: 195, width: 278, height: 19)
        status.textColor = .secondaryLabelColor
        for view in [title, status] {
            view.lineBreakMode = .byTruncatingTail
            panel.contentView?.addSubview(view)
        }
        image.frame = NSRect(x: 12, y: 47, width: 282, height: 144)
        image.imageScaling = .scaleProportionallyUpOrDown
        image.wantsLayer = true
        image.layer?.cornerRadius = 7
        image.layer?.backgroundColor = NSColor.black.withAlphaComponent(0.08).cgColor
        panel.contentView?.addSubview(image)
        for (i, label) in ["暂停", "我来接管", "停止"].enumerated() {
            let button = NSButton(title: label, target: self, action: #selector(handle(_:)))
            button.tag = i
            button.bezelStyle = .rounded
            button.frame = NSRect(x: 10 + i * 96, y: 8, width: 94, height: 30)
            panel.contentView?.addSubview(button)
        }
        border.ignoresMouseEvents = true
        border.hasShadow = false
        border.isOpaque = false
        border.backgroundColor = .clear
        border.hidesOnDeactivate = false
        border.isReleasedWhenClosed = false
        border.contentView?.wantsLayer = true
        border.contentView?.layer?.borderColor = NSColor.systemIndigo.cgColor
        border.contentView?.layer?.borderWidth = 3
        border.contentView?.layer?.cornerRadius = 11
        panel.orderFrontRegardless()
    }

    @objc private func handle(_ sender: NSButton) {
        let handoff = sender.tag == 1 ? targetApp : nil
        if sender.tag == 1 { DesktopHandoff.shared.take() }
        onControl?(["pause", "takeover", "stop"][sender.tag])
        // 只有用户主动接管才切换前台，暂停按钮保留原焦点。
        if let handoff, !handoff.isTerminated { handoff.activate(options: []) }
    }

    func close() {
        task?.cancel()
        task = nil
        onControl = nil
        border.orderOut(nil)
        panel.orderOut(nil)
        image.image = nil
        Self.slots.remove(slot)
    }

    // 驱动允许下一步只传快照令牌或浏览器绑定。只采信本会话刚读过的明确目标。
    func bind(_ key: String) {
        guard let target, !key.isEmpty else { return }
        if bindings.count >= 32 { bindings.removeFirst() }
        bindings.append((key, target.pid, target.id))
    }

    func observe(_ payload: Data) {
        guard let raw = try? JSONSerialization.jsonObject(with: payload) as? [String: Any],
              let call = raw["arguments"] as? [String: Any] else { return }
        let name = call["name"] as? String ?? "工具目录"
        let args = call["arguments"] as? [String: Any] ?? [:]
        let scope = args["target"] as? [String: Any] ?? args
        var pid = scope["pid"] as? Int32
        var id = scope["window_id"] as? CGWindowID
        let token = (args["element_token"] as? String)?.split(separator: ":").first.map(String.init)
        let key = name == "browser_cdp" ? args["target_id"] as? String : token
        if let key, let match = bindings.last(where: { $0.key == key }),
           pid == nil || pid == match.pid, id == nil || id == match.id, args["target"] == nil {
            pid = match.pid
            id = match.id
        }
        let app = pid.flatMap { NSRunningApplication(processIdentifier: $0)?.localizedName }
        let action = ["get_window_state":"读取窗口", "list_windows":"查找窗口", "click":"点击控件",
                      "set_value":"填写内容", "type_text":"输入文字", "press_key":"按键", "scroll":"滚动",
                      "get_browser_state":"读取浏览器", "browser_cdp":"操作浏览器", "run_steps":"执行步骤",
                      "check_permissions":"检查权限", "verify_state":"核对状态"][name] ?? name
        status.stringValue = [app, action].compactMap { $0 }.joined(separator: "  ·  ")
        if raw["name"] as? String == "computer_tools" { return }
        if let target, pid == target.pid, id == target.id { return }
        task?.cancel()
        target = nil
        targetApp = nil
        border.orderOut(nil)
        image.image = nil
        guard let pid, let id, pid != ProcessInfo.processInfo.processIdentifier else { return }
        target = (pid, id)
        targetApp = NSRunningApplication(processIdentifier: pid)
        guard CGPreflightScreenCaptureAccess() else {
            status.stringValue = "开启屏幕录制权限后可预览"
            return
        }
        task = Task { [weak self] in
            while !Task.isCancelled {
                do {
                    let available = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: false)
                    try Task.checkCancellation()
                    guard let window = available.windows.first(where: {
                        $0.windowID == id && $0.owningApplication?.processID == pid
                    }), window.frame.width > 0, window.frame.height > 0 else {
                        self?.border.orderOut(nil)
                        self?.image.image = nil
                        self?.target = nil
                        self?.targetApp = nil
                        return
                    }
                    self?.outline(window)
                    let config = SCStreamConfiguration()
                    config.showsCursor = false
                    let scale = min(564 / window.frame.width, 288 / window.frame.height)
                    config.width = max(2, Int(window.frame.width * scale))
                    config.height = max(2, Int(window.frame.height * scale))
                    let frame = try await SCScreenshotManager.captureImage(
                        contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: config)
                    try Task.checkCancellation()
                    self?.image.image = NSImage(cgImage: frame, size: .zero)
                } catch {
                    if Task.isCancelled { return }
                    self?.image.image = nil
                    self?.border.orderOut(nil)
                }
                try? await Task.sleep(for: .milliseconds(500))
            }
        }
    }

    private func outline(_ window: SCWindow) {
        guard window.isOnScreen, let screen = NSScreen.screens.first else {
            border.orderOut(nil)
            return
        }
        var frame = window.frame
        frame.origin.y = screen.frame.maxY - frame.maxY
        border.setFrame(frame, display: true)
        // 紧贴目标层级，不盖住用户正在使用的前台窗口。
        border.order(.above, relativeTo: Int(window.windowID))
    }
}

/// 接管后让普通会话、定时任务和其他 DogO 实例一起等待。用户归还操作权不会自动恢复已暂停回合。
@MainActor
private final class DesktopHandoff: NSObject {
    static let shared = DesktopHandoff()
    private var lock: Int32?
    private var panel: NSPanel?

    func take() {
        if let panel { panel.orderFrontRegardless(); return }
        guard let fd = DesktopOwnership.lock("human") else { NSSound.beep(); return }
        lock = fd
        let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 326, height: 58),
                            styleMask: [.nonactivatingPanel, .titled, .fullSizeContentView],
                            backing: .buffered, defer: false)
        panel.titleVisibility = .hidden
        panel.titlebarAppearsTransparent = true
        panel.isMovableByWindowBackground = true
        panel.hidesOnDeactivate = false
        panel.level = .floating
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        panel.isReleasedWhenClosed = false
        let label = NSTextField(labelWithString: "你已接管 · DogO 正在等待")
        label.frame = NSRect(x: 15, y: 18, width: 188, height: 20)
        let button = NSButton(title: "交还桌面", target: self, action: #selector(releaseDesktop))
        button.bezelStyle = .rounded
        button.frame = NSRect(x: 205, y: 12, width: 112, height: 32)
        panel.contentView?.addSubview(label)
        panel.contentView?.addSubview(button)
        let screen = NSScreen.main?.visibleFrame ?? .zero
        panel.setFrameOrigin(NSPoint(x: screen.maxX - 342, y: screen.maxY - 78))
        self.panel = panel
        panel.orderFrontRegardless()
    }

    @objc private func releaseDesktop() {
        panel?.orderOut(nil)
        panel = nil
        if let lock { close(lock) }
        lock = nil
    }
}

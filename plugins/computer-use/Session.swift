import AppKit

/// 运行终止、切换执行者或用户接管时，同时收回辅助进程和可视标记。
@MainActor
final class CuaSession {
    nonisolated init() {}
    private var driver: CuaDriver?
    private var monitor: CuaMonitor?
    private var observer: NSObjectProtocol?
    private var agent: Int?
    private var stopped = false

    func perform(_ payload: Data, run: Int, control: @escaping (String) -> Void) async -> CuaDriver.Reply {
        guard !stopped, let input = try? JSONSerialization.jsonObject(with: payload) as? [String: Any],
              let id = input["agent_id"] as? Int else {
            return .init(action: "failed", text: "缺少当前执行助手或操作已停止")
        }
        if driver == nil || agent != id {
            reset()
            agent = id
            guard let file = Bundle.main.executableURL?.deletingLastPathComponent().appendingPathComponent("cua-driver"),
                  FileManager.default.isExecutableFile(atPath: file.path) else {
                return .init(action: "failed", text: "缺少内嵌 Cua Driver，请重新构建标准版")
            }
            driver = CuaDriver(binary: file, label: "DogO-\(run)-\(id)")
            monitor = CuaMonitor(agent: input["agent_name"] as? String ?? "助手 \(id)") { [weak self] command in
                self?.stop()
                control(command)
            }
            observer = NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification,
                                                               object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.stop() }
            }
        }
        monitor?.observe(payload)
        guard let driver else { return .init(action: "failed", text: "驱动未启动") }
        let result = await driver.execute(payload)
        if self.driver === driver {
            if result.disconnected { reset() }
            else if result.action == "done", let key = result.binding { monitor?.bind(key) }
        }
        return result
    }

    private func reset() {
        if let observer { NotificationCenter.default.removeObserver(observer) }
        observer = nil
        driver?.stop()
        driver = nil
        monitor?.close()
        monitor = nil
    }

    func stop() {
        stopped = true
        reset()
    }
}

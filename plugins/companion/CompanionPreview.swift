#if DOGO_COMPANION_PREVIEW
import SwiftUI

/// 先选本机模型，再创建 Workspace。即使从 Finder 打开，也不会连接正式版的资料库或账号。
struct CompanionPreview<Content: View>: View {
    @ViewBuilder let content: () -> Content
    @LocalState private var ready = false
    @LocalState private var error: String?

    var body: some View {
        Group {
            if ready { content() }
            else if let error { Text(error).padding(30) }
            else { ProgressView("小柚在找本机模型…").frame(minWidth: 820, minHeight: 540) }
        }
        .task {
            guard !ready else { return }
            do {
                let process = ProcessInfo.processInfo.environment
                let base = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
                let root = process["DOGO_COMPANION_HOME"].flatMap {
                    $0.hasPrefix("/") ? URL(fileURLWithPath: $0, isDirectory: true) : nil
                } ?? base.appendingPathComponent("DogO-Xiaoyou", isDirectory: true)
                let folder = root.appendingPathComponent("workspace", isDirectory: true)
                for dir in [root, folder] {
                    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                           attributes: [.posixPermissions: 0o700])
                }
                let brain = CompanionBrain()
                let models = (try? await brain.models()) ?? []
                try Task.checkCancellation()
                for key in process.keys where key.hasPrefix("LLM_") || key.hasPrefix("DOGO_") {
                    unsetenv(key)
                }
                let primary = models.first ?? "qwen3.5-4b-local"
                let settings = [
                    "DOGO_DATA_DIR": root.path,
                    "DOGO_DB_PATH": root.appendingPathComponent("dogoharness.sqlite3").path,
                    "DOGO_DEFAULT_WORKSPACE": folder.path,
                    "DOGO_CHATGPT_DIR": root.appendingPathComponent("auth").path,
                    "DOGO_OMLX_PORT": String(brain.port),
                    "DOGO_OMLX_MODEL": primary, "DOGO_OMLX_MODELS": models.dropFirst().joined(separator: ","),
                    "DOGO_MAX_MODEL_CONCURRENCY": "2"
                ]
                for (key, value) in settings { setenv(key, value, 1) }
                guard LocalService.dataDirectory.standardizedFileURL.path == root.standardizedFileURL.path else {
                    throw Problem(error: "无法隔离体验版数据，已停止连接。")
                }
                ready = true
            } catch is CancellationError {
            } catch { self.error = error.localizedDescription }
        }
    }
}
#endif

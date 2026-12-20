import SwiftUI

/// 后台进程与交互终端共用宿主的会话快照。
struct ProcessSession: Decodable, Identifiable {
    let id: String, command: String, root: String, status: String
    let isolated: Bool, truncated: Bool
    let run_id: Int?, exit_code: Int?, output: String?
    var running: Bool { status == "running" || status == "stopping" }
    var label: String {
        ["running": "正在运行", "stopping": "正在停止", "stopped": "已停止", "revoked": "权限已撤回",
         "exited": "已退出 " + (exit_code.map(String.init) ?? "")][status] ?? status
    }
}

/// 未装配交互终端时，仍允许用户停止进程并清除已结束的记录。
struct BackgroundProcesses: View {
    let project: Int?
    var embedded = false
    var onClose: (() -> Void)? = nil
    @EnvironmentObject private var store: Workspace
    @Environment(\.dismiss) private var dismiss
    @LocalState private var sessions = [ProcessSession]()
    @LocalState private var issue: String?

    private var path: String { project.map { "projects/\($0)/processes" } ?? "processes" }

    private func close() {
        if let onClose { onClose() } else { dismiss() }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if !embedded {
                HStack {
                    Label("后台进程", systemImage: "list.bullet.rectangle").font(.title2.bold())
                    Spacer()
                    Button("关闭") { close() }.keyboardShortcut(.cancelAction)
                }
            }
            if let issue {
                Text(issue).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
            }
            if sessions.isEmpty {
                Text("当前没有后台进程")
                    .font(.callout)
                    .foregroundStyle(Color.inkSecondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            } else {
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) {
                        ForEach(sessions) { session in
                            SurfaceCard(padding: 12) {
                                HStack(spacing: 10) {
                                    VStack(alignment: .leading, spacing: 4) {
                                        Text(verbatim: session.command)
                                            .font(.callout.monospaced())
                                            .lineLimit(2)
                                        Text(session.label + " · " + session.root)
                                            .font(.caption)
                                            .foregroundStyle(Color.inkSecondary)
                                            .lineLimit(1)
                                            .truncationMode(.middle)
                                    }
                                    Spacer()
                                    if session.running {
                                        Button("停止") { act(session.id, "stop") }
                                            .buttonStyle(SoftPillStyle(tint: .statusDanger))
                                            .disabled(session.status == "stopping")
                                    } else {
                                        Button("清除") { act(session.id, "forget") }
                                            .buttonStyle(SoftPillStyle())
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        .padding(embedded ? 0 : 22)
        .frame(width: embedded ? nil : 560, height: embedded ? nil : 420)
        .background(Color.paper)
        .task(id: path) {
            struct Listing: Decodable { let sessions: [ProcessSession] }
            while !Task.isCancelled {
                do {
                    let data: Listing = try await store.api.read(path)
                    if !Task.isCancelled { sessions = data.sessions; issue = nil }
                } catch { if !Task.isCancelled { issue = error.localizedDescription } }
                try? await Task.sleep(for: .milliseconds(1200))
            }
        }
    }

    private func act(_ id: String, _ action: String) {
        Task {
            do {
                _ = try await store.api.request(path + "/" + id, "POST", ["action": action])
                issue = nil
            } catch { issue = error.localizedDescription }
        }
    }
}

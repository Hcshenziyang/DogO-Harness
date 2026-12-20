import SwiftUI

/// 只在用户选择规则后检查已保存的回复，不创建新回合。
struct ReplyCheck: View {
    @EnvironmentObject private var store: Workspace
    let text: String
    @LocalState private var busy = false
    @LocalState private var report: String?

    var body: some View {
        HStack {
            Menu("检查回复") {
                ForEach([DeliveryRule.Kind.non_empty, .markdown_heading, .json_object], id: \.self) { kind in
                    Button(kind.label) { check(kind) }
                }
            }.fixedSize().disabled(busy)
            if let report { Text(report).font(.caption).textSelection(.enabled) }
        }
    }

    private func check(_ kind: DeliveryRule.Kind) {
        guard !busy, ClientFeatures.isVisible(.delivery) else { return }
        busy = true
        report = nil
        Task {
            defer { busy = false }
            do {
                struct Result: Decodable { let passed: Bool, report: String }
                let rule: [String: Any] = ["path": "reply.md", "validators": [["kind": kind.rawValue]]]
                let result: Result = try await store.api.read("delivery/check", "POST", ["text": text, "check": rule])
                report = (result.passed ? "通过 · " : "未通过 · ") + result.report
            } catch { report = error.localizedDescription }
        }
    }
}

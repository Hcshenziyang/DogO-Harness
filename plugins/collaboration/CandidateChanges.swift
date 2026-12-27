import SwiftUI

/// 确认绑定到服务端候选版本和修订号，不从界面提交新的文件正文。
struct CandidateChanges: View {
    @EnvironmentObject private var work: ProjectController
    let plan: ProjectPlan
    // 弹窗期间其他窗口可能触发返工。固定当前修订和文件清单，不能用后来刷新的版本替用户确认。
    @LocalState private var confirming: ProjectPlan?
    @LocalState private var display = 0

    var body: some View {
        HStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 13) {
                Text("候选变更").font(.headline)
                Text(plan.scope.root).lineLimit(3).truncationMode(.middle).font(.callout).foregroundStyle(Color.inkSecondary).textSelection(.enabled)
                if let version = plan.candidate {
                    Text(plan.scope.shortVersion + "  →  " + String(version.suffix(10))).font(.callout.monospaced())
                }
                Divider()
                ScrollView {
                    LazyVStack(spacing: 2) {
                        ForEach(work.changes) { change in
                            Button { work.file = change.path } label: {
                                HStack {
                                    Text(change.before == nil ? "+" : change.after == nil ? "−" : "±")
                                        .font(.headline.monospaced()).foregroundStyle(change.after == nil ? Color.statusDanger : Color.statusSuccess)
                                    Text(change.path).lineLimit(2).truncationMode(.middle).help(change.path)
                                    Spacer()
                                }
                            }.buttonStyle(RailButton(selected: work.file == change.path))
                        }
                    }
                }
                if plan.phase == .ready {
                    Text("测试和复核已通过。只写回所列文件，保留 Git 暂存区。").foregroundStyle(Color.inkSecondary)
                    Button("确认写回 \(work.changes.count) 个文件") { confirming = plan }
                        .buttonStyle(RoomPrimary()).disabled(work.busy || work.changes.isEmpty)
                } else {
                    Text(plan.phase == .applied ? "已写回工作目录" : "等待测试和复核通过").foregroundStyle(Color.inkSecondary)
                }
            }.padding(18).frame(width: 265).background(Color.surfaceMuted)
            Divider()
            if let change = work.changes.first(where: { $0.path == work.file }) {
                VStack(spacing: 0) {
                    HStack {
                        Text(change.path).font(.headline).lineLimit(2).truncationMode(.middle).textSelection(.enabled)
                        Spacer()
                        Picker("文件版本", selection: $display) {
                            Text("差异").tag(0)
                            Text("原文件").tag(1)
                            Text("候选").tag(2)
                        }.pickerStyle(.segmented).labelsHidden().frame(width: 190)
                    }.padding(16)
                    Divider()
                    CandidateText(file: change, display: display).id(change.path)
                }.background(Color.surface)
            } else if plan.candidate == nil {
                Text("生成合并候选后可在这里审阅文件差异。").foregroundStyle(Color.inkSecondary).frame(maxWidth: .infinity)
            } else {
                ProgressView().frame(maxWidth: .infinity)
            }
        }
        .task(id: plan.candidate) { await work.loadChanges() }
        .confirmationDialog("将这份候选写回原项目？",
                            isPresented: Binding(get: { confirming != nil }, set: { if !$0 { confirming = nil } }),
                            titleVisibility: .visible, presenting: confirming) { approved in
            if let version = approved.candidate {
                Button("写回版本 \(version.suffix(10))") {
                    Task { await work.apply(approved) }
                }
            }
            Button("取消",role:.cancel) {}
        } message: { approved in
            Text(approved.scope.root + "\n\n" + approved.paths.joined(separator: "\n") + "\n\n如原文件或授权已变化，将停止写回。")
        }
    }
}

private struct CandidateText: View {
    let file: ProjectChanges.File
    let display: Int
    @LocalState private var diff: AttributedString?
    var body: some View {
        ScrollView([.vertical, .horizontal]) {
            Group {
                if display == 0 {
                    if let diff { Text(diff) }
                    else { ProgressView() }
                } else {
                    Text(verbatim: (display == 1 ? file.before : file.after) ?? "此版本没有该文件")
                }
            }.textSelection(.enabled).font(.system(size: 13, design: .monospaced))
                .lineSpacing(3).fixedSize().padding(18)
        }.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .task {
                let before = file.before ?? "", after = file.after ?? ""
                diff = await Task.detached(priority: .userInitiated) {
                    var output = AttributedString()
                    for span in RoomRevision.lineChanges(from: before, to: after) where !span.text.isEmpty {
                        let prefix = span.kind == .added ? "+ " : span.kind == .removed ? "− " : "  "
                        var text = span.text
                        if text.hasSuffix("\n") { text.removeLast() }
                        let lines = text.components(separatedBy: "\n").map { prefix + $0 }
                        var part = AttributedString(lines.joined(separator: "\n") + "\n")
                        switch span.kind {
                        case .removed:
                            part.backgroundColor = Color.statusDanger.opacity(0.14)
                            part.foregroundColor = Color.statusDanger
                        case .added:
                            part.backgroundColor = Color.statusSuccess.opacity(0.14)
                            part.foregroundColor = Color.statusSuccess
                        case .kept: break
                        }
                        output.append(part)
                    }
                    return output
                }.value
            }
    }
}

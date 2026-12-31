import SwiftUI

@MainActor
struct WindowOperationsPanel: View {
    @Environment(\.dismiss) private var dismiss
    @LocalState private var permitted = false
    @LocalState private var apps: [WindowOperations.App] = []
    @LocalState private var app: WindowOperations.App?
    @LocalState private var windows: [WindowOperations.Window] = []
    @LocalState private var window: WindowOperations.Window?
    @LocalState private var snapshot: WindowOperations.Snapshot?
    @LocalState private var pending: WindowOperations.Snapshot.Control?
    @LocalState private var confirming = false
    @LocalState private var work: Task<Void, Never>?
    @LocalState private var status: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("窗口操作").font(.title2.bold())
                Spacer()
                Button("关闭") { work?.cancel(); dismiss() }.keyboardShortcut(.cancelAction)
                    .buttonStyle(SoftPillStyle())
            }
            Text("本机手动预览。自动操作权限在工具权限中单独开启。")
                .foregroundStyle(.secondary)
            if permitted {
                HStack {
                    Picker("应用", selection: $app) {
                        Text("请选择").tag(Optional<WindowOperations.App>.none)
                        ForEach(apps) { Text(verbatim: "\($0.name) · \($0.id)").tag(Optional($0)) }
                    }
                    Button("刷新应用", action: refresh)
                        .buttonStyle(SoftPillStyle())
                }.disabled(work != nil)
                HStack {
                    Picker("窗口", selection: $window) {
                        Text("请选择").tag(Optional<WindowOperations.Window>.none)
                        ForEach(Array(windows.enumerated()), id: \.element.id) { index, item in
                            Text(verbatim: "\(index + 1). \(item.title)").tag(Optional(item))
                        }
                    }.disabled(app == nil || windows.isEmpty)
                    Button("重新读取", action: readWindow).buttonStyle(SoftPillStyle()).disabled(window == nil)
                }.disabled(work != nil)
                if let snapshot { windowContents(snapshot) }
            } else {
                Text("请先在系统设置的「隐私与安全性 → 辅助功能」中允许 DogO。无需屏幕录制权限。")
                HStack {
                    Button("打开辅助功能设置") {
                        if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
                            NSWorkspace.shared.open(url)
                        }
                    }
                    .buttonStyle(SoftPillStyle(tint: .clay))
                    Button("刷新权限", action: refresh)
                        .buttonStyle(SoftPillStyle())
                }
            }
            if work != nil { ProgressView("正在读取目标应用…").controlSize(.small) }
            if let status { Text(status).font(.callout).foregroundStyle(.secondary) }
        }
        .padding(24)
        .frame(width: 620, alignment: .leading)
        .onAppear(perform: refresh)
        .onDisappear { work?.cancel() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            if permitted != WindowOperations.permitted { refresh() }
        }
        .onChange(of: app) { _, _ in loadWindows() }
        .onChange(of: window) { _, newValue in
            if newValue != nil { readWindow() }
            else { snapshot = nil; pending = nil }
        }
        .alert("确认点击控件？", isPresented: $confirming, presenting: pending) { control in
            Button("取消", role: .cancel) { pending = nil }
            Button("确认点击") { click(control) }
        } message: { control in
            Text(verbatim: "\(app?.name ?? "") · \(window?.title ?? "")\n[\(control.id)] \(control.name)\n这会在目标应用中执行一次操作。")
        }
    }

    private func windowContents(_ snapshot: WindowOperations.Snapshot) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            if snapshot.truncated {
                Text("只读到部分内容，本次不能点击。").font(.caption).foregroundStyle(.secondary)
            }
            ScrollView {
                Text(verbatim: snapshot.tree)
                    .font(.system(.caption, design: .monospaced))
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(8)
            }.frame(minHeight: 110, maxHeight: 235)
                .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
            if snapshot.clickable.isEmpty {
                Text("没有可点击的控件。").foregroundStyle(.secondary)
            } else {
                Menu("选择要点击的控件…") {
                    ForEach(snapshot.clickable) { control in
                        Button { pending = control; confirming = true } label: {
                            Text(verbatim: "[\(control.id)] \(control.name)")
                        }
                    }
                }.disabled(work != nil)
            }
        }
    }

    private func refresh() {
        work?.cancel(); work = nil
        permitted = WindowOperations.permitted
        apps = permitted ? WindowOperations.App.running() : []
        app = nil; windows = []; window = nil; snapshot = nil; pending = nil; status = nil
    }

    private func perform(_ operation: @escaping @MainActor () async throws -> Void) {
        guard work == nil else { return }
        status = nil
        work = Task { @MainActor in
            defer { if !Task.isCancelled { work = nil } }
            do { try await operation() }
            catch {
                if !Task.isCancelled {
                    if case WindowOperations.Failure.permissions = error { refresh() }
                    else { status = (error as? WindowOperations.Failure)?.errorDescription ?? "无法完成窗口操作。" }
                }
            }
        }
    }

    private func loadWindows() {
        windows = []; window = nil; snapshot = nil; pending = nil; status = nil
        guard let app else { return }
        perform {
            let result = try await WindowOperations.windows(in: app)
            try Task.checkCancellation()
            windows = result
            status = result.isEmpty ? "这个应用没有可读取的窗口。" : nil
        }
    }

    private func readWindow() {
        guard let window else { return }
        snapshot = nil; pending = nil
        perform {
            let result = try await WindowOperations.read(window)
            try Task.checkCancellation()
            snapshot = result
        }
    }

    private func click(_ control: WindowOperations.Snapshot.Control) {
        guard let window, let shown = snapshot else { return }
        pending = nil; snapshot = nil
        perform {
            let after = try await WindowOperations.click(control, shown: shown, window: window)
            try Task.checkCancellation()
            snapshot = after
            status = after.tree == shown.tree
                ? "已读回窗口，未观察到变化。请检查操作是否生效。"
                : "已读回窗口，请检查下方内容是否符合预期。"
        }
    }
}

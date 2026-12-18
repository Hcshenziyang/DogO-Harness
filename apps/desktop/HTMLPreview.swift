import SwiftUI
import WebKit
import UniformTypeIdentifiers

/// 只预览用户选择的文本。不给页面文件 URL、外部导航或宿主桥接权限。
struct HTMLPreview: View {
    let source: String
    var name = "HTML 预览"
    @Environment(\.dismiss) private var dismiss
    @LocalState private var raw = false
    @LocalState private var scripts = false

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 14) {
                Label(name, systemImage: "safari").font(.headline).lineLimit(1)
                Spacer()
                Picker("查看", selection: $raw) {
                    Text("预览").tag(false)
                    Text("源码").tag(true)
                }.pickerStyle(.segmented).labelsHidden().frame(width: 132)
                CopyButton(text: source)
                Button("完成") { dismiss() }
                    .buttonStyle(.borderedProminent)
                    .keyboardShortcut(.cancelAction)
            }
            .padding(16)
            .background(Color.rail.opacity(0.6))

            Divider().overlay(Color.hairline)

            if raw {
                ScrollView([.horizontal, .vertical]) {
                    Text(verbatim: source).font(.system(size: 13, design: .monospaced)).textSelection(.enabled).padding(16)
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
                .background(Color.paper)
            } else {
                HTMLSurface(source: source, scripts: scripts).id(scripts)
            }

            Divider().overlay(Color.hairline)

            HStack {
                Label("离线预览 · 仅支持内嵌资源", systemImage: "lock")
                Spacer()
                Toggle("允许本页内联脚本", isOn: $scripts).toggleStyle(.switch).controlSize(.small)
            }
            .font(.callout)
            .foregroundStyle(Color.inkSecondary)
            .padding(14)
            .background(Color.rail.opacity(0.45))
        }
        .frame(width: min(960, (NSScreen.main?.visibleFrame.width ?? 1120) - 80),
               height: min(700, (NSScreen.main?.visibleFrame.height ?? 800) - 90))
    }
}

private struct HTMLSurface: NSViewRepresentable {
    let source: String
    let scripts: Bool
    class Navigation: NSObject, WKNavigationDelegate {
        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                     decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
            let url = action.request.url?.absoluteString ?? ""
            decisionHandler(action.navigationType == .other && ["about:blank", "about:srcdoc"].contains(url) ? .allow : .cancel)
        }
    }
    func makeCoordinator() -> Navigation { Navigation() }
    func makeNSView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        // WebKit 关闭 JavaScript 会剥离 srcdoc。内层脚本由 sandbox 和外层 CSP 双重约束。
        config.preferences.javaScriptCanOpenWindowsAutomatically = false
        let view = WKWebView(frame: .zero, configuration: config)
        view.navigationDelegate = context.coordinator
        // srcdoc 是独立的无来源沙箱。外层策略同时约束内层页面，正文不能放宽它。
        let escaped = source.replacingOccurrences(of: "&", with: "&amp;").replacingOccurrences(of: "\"", with: "&quot;")
            .replacingOccurrences(of: "<", with: "&lt;").replacingOccurrences(of: ">", with: "&gt;")
        let policy = "default-src 'none'; base-uri 'none'; form-action 'none'; frame-src 'self' about:; img-src data:; font-src data:; style-src 'unsafe-inline'; script-src " + (scripts ? "'unsafe-inline'" : "'none'")
        view.loadHTMLString("""
            <!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="\(policy)">
            <style>body{margin:0}iframe{display:block;width:100%;height:100vh;border:0}</style>
            <iframe sandbox="\(scripts ? "allow-scripts" : "")" srcdoc="\(escaped)"></iframe>
            """, baseURL: nil)
        return view
    }
    func updateNSView(_ view: WKWebView, context: Context) {}
    static func dismantleNSView(_ view: WKWebView, coordinator: Navigation) { view.stopLoading(); view.navigationDelegate = nil }
}

struct OpenHTML: View {
    @LocalState private var file: File?
    @LocalState private var error: String?
    private struct File: Identifiable { let id = UUID(), name: String, source: String }
    var body: some View {
        Button {
            let picker = NSOpenPanel()
            picker.allowedContentTypes = [.html]
            picker.prompt = "预览"
            guard picker.runModal() == .OK, let url = picker.url else { return }
            do {
                let info = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
                guard info.isRegularFile == true, (info.fileSize ?? .max) <= 4 * 1024 * 1024 else {
                    throw Problem(error: "请选择 4 MiB 以内的 HTML 文件。")
                }
                file = File(name: url.lastPathComponent, source: try String(contentsOf: url, encoding: .utf8))
            } catch { self.error = error.localizedDescription }
        } label: { Image(systemName: "safari") }
        .help("打开本机 HTML 文件预览，不发送给模型").accessibilityLabel("打开 HTML")
        .sheet(item: $file) { HTMLPreview(source: $0.source, name: $0.name) }
        .alert("无法打开文件", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) { Button("好") {} } message: { Text(error ?? "") }
    }
}

struct HTMLButton: View {
    let source: String
    @LocalState private var open = false
    var body: some View {
        Button { open = true } label: {
            Label("预览 HTML", systemImage: "safari")
                .padding(.horizontal, 7).padding(.vertical, 3)
                .background(Color.claySoft, in: Capsule())
        }
        .buttonStyle(.plain)
        .foregroundStyle(Color.clay)
        .sheet(isPresented: $open) { HTMLPreview(source: source) }
    }
}

#if DOGO_BRANCHES
import SwiftUI

struct BranchPane: View {
    @EnvironmentObject var store: Workspace
    @ObservedObject var peer: Workspace
    @Binding var panel: Sheet?
    let trace: (Int) -> Void
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Label(peer.active?.title ?? "并排讨论", systemImage: "rectangle.split.2x1")
                    .font(.headline).lineLimit(1)
                Spacer()
                if let chat = peer.active {
                    Button("切到主栏") { store.select(chat) }
                }
                Button { store.closeSide() } label: { Image(systemName: "xmark") }
                    .help("收起右栏，保留草稿")
            }
            .disabled(peer.sending || store.sending)
            .padding(.horizontal).frame(height: 54)
            Divider()
            if let issue = peer.issue {
                HStack {
                    Text(issue).foregroundStyle(.red).textSelection(.enabled)
                    Button("关闭") { peer.issue = nil }
                }.padding(8)
            }
            ChatTranscriptView(onEditPrompt: { message in
                Task { await peer.editPrompt(message); focused = true }
            }, onOpenTrace: trace)
            .id(peer.active?.id)
            if peer.active?.archived == true {
                Text("归档分支 · 仅供查看").padding()
            } else {
                ComposerView(input: peer.input, panel: $panel, composerFocused: $focused, compact: true)
                    .padding(.horizontal, 16).padding(.bottom, 20)
            }
        }
        .environmentObject(peer)
        .task(id: "\(peer.online)-\(peer.project ?? 0)-\(peer.selectedSpace ?? 0)") { await peer.refreshSkills() }
        .task(id: "\(peer.online)-\(peer.receiver?.id ?? 0)") { await peer.refreshReceiver() }
        .alert("旧协作草稿将改为普通发送", isPresented: $peer.legacySendConfirmation) {
            Button("取消", role: .cancel) { peer.cancelLegacySend() }
            Button("改为普通发送") { Task { await peer.confirmLegacySend() } }
        }
    }
}

struct QuoteBranch: View {
    @EnvironmentObject var store: Workspace
    let source: String
    let question: Message
    @LocalState private var open = false
    @LocalState private var selection = ""
    @LocalState private var busy = false
    @LocalState private var issue: String?

    var body: some View {
        Button("选段开支线") { selection = ""; issue = nil; open = true }
            .sheet(isPresented: $open) {
                VStack(alignment: .leading, spacing: 12) {
                    Text("选中回答中的文字").font(.headline)
                    Text("新支线保留到本轮回答，选段只会放进右栏草稿。")
                    QuoteSelection(source: source, selection: $selection)
                    if let issue { Text(issue).foregroundStyle(.red) }
                    HStack {
                        Text("已选 \(selection.count) 字").foregroundStyle(.secondary)
                        Spacer()
                        Button("取消") { open = false }.keyboardShortcut(.cancelAction)
                        Button("并排讨论") { Task { await create() } }
                            .keyboardShortcut(.defaultAction).disabled(selection.isEmpty)
                    }
                }
                .padding(20).frame(width: 590, height: 430)
                .disabled(busy).interactiveDismissDisabled(busy)
            }
    }

    private func create() async {
        guard let chat = store.active, !busy, !selection.isEmpty else { return }
        busy = true
        defer { busy = false }
        let quote = selection
        do {
            let child = try await store.fork(chat, at: question, title: String(quote.prefix(36)), prune: false)
            try store.showFork(child, quote: "> " + quote.replacingOccurrences(of: "\n", with: "\n> ") + "\n\n")
            open = false
        } catch { issue = error.localizedDescription }
    }
}

private struct QuoteSelection: NSViewRepresentable {
    let source: String
    @Binding var selection: String
    final class Coordinator: NSObject, NSTextViewDelegate {
        var binding: Binding<String>
        init(_ binding: Binding<String>) { self.binding = binding }
        func textViewDidChangeSelection(_ note: Notification) {
            guard let view = note.object as? NSTextView else { return }
            binding.wrappedValue = (view.string as NSString).substring(with: view.selectedRange())
                .trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }
    func makeCoordinator() -> Coordinator { Coordinator($selection) }
    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        if let text = scroll.documentView as? NSTextView {
            text.isEditable = false
            text.isSelectable = true
            text.font = .systemFont(ofSize: 15)
            text.textContainerInset = .init(width: 10, height: 10)
            text.string = source
            text.delegate = context.coordinator
        }
        return scroll
    }
    func updateNSView(_ view: NSScrollView, context: Context) {}
}
#endif

import SwiftUI
import AppKit

/// 正文、引用和整条复制共用解析结果。
struct MarkdownContent<Content: View>: View {
    let source: String
    var streaming = false
    @ViewBuilder let content: (MarkdownBody) -> Content
    @LocalState private var stream = UUID().uuidString
    @LocalState private var rendered = (source: "", blocks: [MarkdownBlock]())

    var body: some View {
        // 只在增量追加时保留旧内容，切换稿件后不能暂时显示或复制上一篇。
        let current = source == rendered.source || (streaming && source.hasPrefix(rendered.source))
        content(MarkdownBody(blocks: current ? rendered.blocks : []))
            .task(id: RenderKey(source: source, streaming: streaming)) {
                let result = await MarkdownEngine.shared.parse(source, stream: streaming ? stream : "")
                guard !Task.isCancelled else { return }
                rendered = (source, result)
                if !streaming { await MarkdownEngine.shared.forget(stream) }
            }
            .onDisappear {
                let id = stream
                Task { await MarkdownEngine.shared.forget(id) }
            }
    }

    private struct RenderKey: Equatable { let source: String; let streaming: Bool }
}

struct MarkdownText: View {
    let source: String
    var body: some View { MarkdownContent(source: source) { $0 } }
}

/// 每条回复只用一个原生文本视图，标题、段落、列表、表格和代码共用选区。
struct MarkdownBody: NSViewRepresentable {
    let blocks: [MarkdownBlock]
    var review: ((String) -> Void)?
    @LocalState private var wrapped = Set<Int>()

    func reviewable(_ action: ((String) -> Void)?) -> Self {
        var body = self
        body.review = action
        return body
    }

    var plainText: String { blocks.map(\.visibleText).joined(separator: "\n") }

    func makeNSView(context: Context) -> MarkdownTextView { MarkdownTextView() }

    func updateNSView(_ view: MarkdownTextView, context: Context) {
        view.review = review
        view.update(blocks, wrapped: wrapped) { [binding = $wrapped] index in
            binding.wrappedValue.formSymmetricDifference([index])
        }
    }

    func sizeThatFits(_ proposal: ProposedViewSize, nsView: MarkdownTextView, context: Context) -> CGSize? {
        guard let width = proposal.width, width.isFinite else { return nil }
        return CGSize(width: width, height: nsView.height(for: width))
    }
}

/// 操作条在正文之外，拖过整块时不把语言名或按钮标签复制进去。
struct MarkdownTools: View {
    let block: MarkdownBlock
    let wrapped: Bool
    let toggle: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            if block.kind == "code" {
                let language = block.language ?? ""
                Text(verbatim: language.isEmpty ? "代码" : language)
                    .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                    .lineLimit(1)
                Spacer(minLength: 0)
                Button(wrapped ? "横向滚动" : "自动换行", action: toggle).buttonStyle(.plain)
                CopyButton(text: block.text ?? "", label: "复制").help("复制代码")
            } else {
                Spacer(minLength: 0)
                CopyButton(text: block.tsv, label: "复制表格").help("复制表格，可粘贴到电子表格")
            }
        }
        .font(.caption)
        .foregroundStyle(Color.inkSecondary)
        .padding(.horizontal, 10)
        .frame(height: MarkdownBox.toolbarHeight)
        .background(Color.rail)
        .clipShape(UnevenRoundedRectangle(topLeadingRadius: 9, topTrailingRadius: 9))
    }
}

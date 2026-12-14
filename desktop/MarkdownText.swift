import SwiftUI

struct MarkdownText: View {
    let source: String
    var streaming = false
    @LocalState private var stream = UUID().uuidString
    @LocalState private var blocks: [MarkdownBlock] = []
    @LocalState private var raw = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Group {
                if raw || blocks.isEmpty {
                    Text(verbatim: source).font(raw ? .system(size: 14, design: .monospaced) : .body)
                        .lineSpacing(5).fixedSize(horizontal: false, vertical: true)
                } else {
                    ForEach(blocks.indices, id: \.self) { i in
                        MarkdownSection(block: blocks[i])
                    }
                }
            }.textSelection(.enabled)
            if !streaming {
                HStack(spacing: 12) {
                    let beginning = source.trimmingCharacters(in: .whitespacesAndNewlines).prefix(40).lowercased()
                    if ["<!doctype html","<html","<body","<div","<main","<style","<section"].contains(where: { beginning.hasPrefix($0) }) {
                        HTMLButton(source: source)
                    }
                    CopyButton(text: source).help("复制原文")
                    Button { raw.toggle() } label: {
                        Label(raw ? "排版" : "原文", systemImage: raw ? "text.alignleft" : "chevron.left.forwardslash.chevron.right")
                    }.buttonStyle(.plain).help("切换 Markdown 与原始文本")
                }.font(.caption).foregroundStyle(.secondary)
            }
        }
        .task(id: RenderKey(source: source, streaming: streaming)) {
            let result = await MarkdownEngine.shared.parse(source, stream: streaming ? stream : "")
            if !Task.isCancelled { blocks = result }
            if !streaming { await MarkdownEngine.shared.forget(stream) }
        }
        .onDisappear {
            let id = stream
            Task { await MarkdownEngine.shared.forget(id) }
        }
    }

    private struct RenderKey: Equatable { let source: String; let streaming: Bool }
}

private struct MarkdownSection: View {
    let block: MarkdownBlock
    @LocalState private var wrap = false

    private func rich(_ spans: [MarkdownSpan], size: CGFloat, bold: Bool = false) -> Text {
        var value = AttributedString()
        for span in spans {
            var part = AttributedString(span.text)
            var font = Font.system(size: span.code == true ? size * 0.92 : size,
                                   weight: bold || span.bold == true ? .semibold : .regular,
                                   design: span.code == true ? .monospaced : .default)
            if span.em == true { font = font.italic() }
            part.font = font
            if span.code == true { part.backgroundColor = Color.secondary.opacity(0.13) }
            if span.strike == true { part.strikethroughStyle = .single }
            if let url = span.link.flatMap(URL.init(string:)),
               ["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") {
                part.link = url
            }
            value += part
        }
        return Text(value)
    }

    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            if block.quote > 0 {
                RoundedRectangle(cornerRadius: 2).fill(Color.accentColor.opacity(0.55)).frame(width: 3)
            }
            if let marker = block.marker {
                Text(verbatim: marker).font(.system(size: 15, weight: .medium)).foregroundStyle(.secondary)
            }
            switch block.kind {
            case "rule": Divider()
            case "code": codeBlock
            case "table": table
            default:
                let size = [1: 24, 2: 21, 3: 18, 4: 16][block.heading ?? 0] ?? 15
                rich(block.spans ?? [], size: CGFloat(size), bold: block.heading != nil)
                    .lineSpacing(5).fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(block.heading == nil ? [] : .isHeader)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .padding(.leading, CGFloat(min(12, max(0,block.indent - 1) + max(0, block.quote - 1))) * 16)
        .padding(.top, block.heading == nil ? 0 : 6)
    }

    private var codeBlock: some View {
        VStack(alignment: .leading, spacing: 9) {
            HStack {
                Text(verbatim: block.language?.isEmpty == false ? block.language! : "代码")
                    .lineLimit(1)
                Spacer()
                if let language = block.language?.lowercased(), ["html","htm","html5"].contains(language) {
                    HTMLButton(source: block.text ?? "")
                }
                Button(wrap ? "横向滚动" : "自动换行") { wrap.toggle() }.buttonStyle(.plain)
                CopyButton(text: block.text ?? "").help("复制代码")
            }.font(.caption).foregroundStyle(.secondary)
            Divider()
            let code = Text(verbatim: block.text ?? "").font(.system(size: 13, design: .monospaced)).lineSpacing(4)
            if wrap {
                code.fixedSize(horizontal: false, vertical: true)
            } else {
                ScrollView(.horizontal) { code.fixedSize() }
            }
        }.padding(12).background(Color.rail, in: RoundedRectangle(cornerRadius: 10))
    }

    private var table: some View {
        let rows = block.rows ?? []
        return VStack(alignment: .trailing, spacing: 4) {
            ScrollView(.horizontal) {
                Grid(horizontalSpacing: 1, verticalSpacing: 1) {
                    ForEach(rows.indices, id: \.self) { i in
                        GridRow {
                            ForEach(rows[i].indices, id: \.self) { j in
                                let cell = rows[i][j]
                                rich(cell.spans, size: 14, bold: i == 0)
                                    .frame(maxWidth: 380, alignment: cell.align == "right" ? .trailing : cell.align == "center" ? .center : .leading)
                                    .padding(.horizontal, 10).padding(.vertical, 7)
                            }
                        }.background(Color.secondary.opacity(i == 0 ? 0.14 : i.isMultiple(of: 2) ? 0.06 : 0.01))
                    }
                }.overlay(RoundedRectangle(cornerRadius: 5).stroke(Color.secondary.opacity(0.2)))
            }
            CopyButton(text: block.tsv).help("复制表格，可粘贴到电子表格")
        }
    }
}

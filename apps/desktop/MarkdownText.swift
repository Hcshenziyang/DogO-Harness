import SwiftUI

struct MarkdownText: View {
    let source: String
    var streaming = false
    var showFooter = true
    var footerVisible = true
    @LocalState private var stream = UUID().uuidString
    @LocalState private var blocks: [MarkdownBlock] = []
    @LocalState private var raw = false

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Group {
                if raw || blocks.isEmpty {
                    Text(verbatim: source)
                        .font(raw ? .system(size: 13.5, design: .monospaced) : .system(size: 15))
                        .lineSpacing(5)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(raw ? 12 : 0)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .background(raw ? Color.surfaceMuted : .clear, in: RoundedRectangle(cornerRadius: 10))
                        .overlay {
                            if raw { RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1) }
                        }
                } else {
                    ForEach(blocks.indices, id: \.self) { i in
                        MarkdownSection(block: blocks[i])
                    }
                }
            }.textSelection(.enabled)
            if !streaming && showFooter {
                HStack(spacing: 8) {
                    let beginning = source.trimmingCharacters(in: .whitespacesAndNewlines).prefix(40).lowercased()
                    if ["<!doctype html","<html","<body","<div","<main","<style","<section"].contains(where: { beginning.hasPrefix($0) }) {
                        HTMLButton(source: source)
                    }
                    CopyButton(text: source, label: "复制")
                        .help("复制原文")
                    Button { raw.toggle() } label: {
                        Label(raw ? "排版" : "原文", systemImage: raw ? "text.alignleft" : "chevron.left.forwardslash.chevron.right")
                            .padding(.horizontal, 7).padding(.vertical, 3)
                            .background(Color.mist.opacity(0.65), in: Capsule())
                    }.buttonStyle(.plain).help("切换 Markdown 与原始文本")
                }
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
                // 隐藏绘制但保留辅助功能树，键盘及读屏仍能访问原文和复制。
                .mask { Rectangle().opacity(footerVisible || raw ? 1 : 0) }
                .animation(.easeOut(duration: 0.14), value: footerVisible)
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
            var font = Font.system(size: span.code == true ? size * 0.90 : size,
                                   weight: bold || span.bold == true ? .semibold : .regular,
                                   design: span.code == true ? .monospaced : .default)
            if span.em == true { font = font.italic() }
            part.font = font
            if span.code == true {
                part.backgroundColor = Color.black.opacity(0.06)
                part.foregroundColor = Color(red: 0.57, green: 0.22, blue: 0.28)
            }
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
        HStack(alignment: .top, spacing: 9) {
            if block.quote > 0 {
                RoundedRectangle(cornerRadius: 2).fill(Color.clay.opacity(0.55)).frame(width: 3)
            }
            if let marker = block.marker {
                Text(verbatim: marker)
                    .font(.system(size: 15, weight: .semibold))
                    .foregroundStyle(Color.clay.opacity(0.85))
            }
            switch block.kind {
            case "rule":
                Divider().padding(.vertical, 4)
            case "code":
                codeBlock
            case "table":
                table
            default:
                let size: CGFloat = [1: 22, 2: 19, 3: 17, 4: 15.5][block.heading ?? 0] ?? 15
                rich(block.spans ?? [], size: size, bold: block.heading != nil)
                    .lineSpacing(5.5)
                    .foregroundStyle(block.quote > 0 ? Color.inkSecondary : Color.ink)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityAddTraits(block.heading == nil ? [] : .isHeader)
            }
        }
        .padding(.vertical, block.quote > 0 ? 4 : 0)
        .padding(.horizontal, block.quote > 0 ? 8 : 0)
        .background(block.quote > 0 ? Color.rail.opacity(0.45) : .clear, in: RoundedRectangle(cornerRadius: 8))
        .fixedSize(horizontal: false, vertical: true)
        .padding(.leading, CGFloat(min(12, max(0, block.indent - 1) + max(0, block.quote - 1))) * 16)
        .padding(.top, block.heading == nil ? 0 : 8)
    }

    private var codeBlock: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Text(verbatim: block.language?.isEmpty == false ? block.language! : "代码")
                    .font(.system(size: 11.5, weight: .medium, design: .monospaced))
                    .foregroundStyle(Color.inkSecondary)
                    .lineLimit(1)
                Spacer()
                if let language = block.language?.lowercased(), ["html","htm","html5"].contains(language) {
                    HTMLButton(source: block.text ?? "")
                }
                Button(wrap ? "横向滚动" : "自动换行") { wrap.toggle() }
                    .buttonStyle(.plain)
                    .font(.caption)
                    .foregroundStyle(Color.inkSecondary)
                CopyButton(text: block.text ?? "", label: "复制")
                    .font(.caption)
                    .help("复制代码")
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(Color.rail.opacity(0.75))
            Divider().overlay(Color.hairline)
            let code = Text(verbatim: block.text ?? "")
                .font(.system(size: 13, design: .monospaced))
                .lineSpacing(4.5)
                .padding(12)
            if wrap {
                code.fixedSize(horizontal: false, vertical: true).frame(maxWidth: .infinity, alignment: .leading)
            } else {
                ScrollView(.horizontal) { code.fixedSize() }
            }
        }
        .background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
        .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline, lineWidth: 1))
        .clipShape(RoundedRectangle(cornerRadius: 10))
    }

    private var table: some View {
        let rows = block.rows ?? []
        return VStack(alignment: .trailing, spacing: 5) {
            ScrollView(.horizontal) {
                Grid(horizontalSpacing: 0, verticalSpacing: 0) {
                    ForEach(rows.indices, id: \.self) { i in
                        GridRow {
                            ForEach(rows[i].indices, id: \.self) { j in
                                let cell = rows[i][j]
                                rich(cell.spans, size: 13.5, bold: i == 0)
                                    .frame(maxWidth: 380, alignment: cell.align == "right" ? .trailing : cell.align == "center" ? .center : .leading)
                                    .padding(.horizontal, 11)
                                    .padding(.vertical, 8)
                            }
                        }
                        .background(i == 0 ? Color.rail : i.isMultiple(of: 2) ? Color.surfaceMuted.opacity(0.6) : Color.surface)
                        if i < rows.count - 1 {
                            Divider().overlay(Color.hairline)
                        }
                    }
                }
                .background(Color.surface)
                .clipShape(RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).stroke(Color.hairline, lineWidth: 1))
            }
            CopyButton(text: block.tsv, label: "复制表格")
                .font(.caption)
                .help("复制表格，可粘贴到电子表格")
        }
    }
}

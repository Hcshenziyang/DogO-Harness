import AppKit
import SwiftUI

/// 代码和宽表格仍可各自横向滚动。仅扩展这一块的排版宽度，普通段落始终按窗口宽度换行。
final class MarkdownBox: NSTextBlock {
    static let toolbarHeight: CGFloat = 34
    var minimumWidth: CGFloat = 0
    var offset: CGFloat = 0

    override func rectForLayout(at point: NSPoint, in rect: NSRect, textContainer: NSTextContainer,
                                characterRange: NSRange) -> NSRect {
        var frame = super.rectForLayout(at: point, in: rect, textContainer: textContainer, characterRange: characterRange)
        frame.size.width = max(frame.width, minimumWidth)
        return frame
    }
}

final class MarkdownContainer: NSTextContainer {
    override func lineFragmentRect(forProposedRect rect: NSRect, at index: Int, writingDirection: NSWritingDirection,
                                   remaining: UnsafeMutablePointer<NSRect>?) -> NSRect {
        if let storage = layoutManager?.textStorage, index < storage.length,
           let style = storage.attribute(.paragraphStyle, at: index, effectiveRange: nil) as? NSParagraphStyle,
           let box = style.textBlocks.first as? MarkdownBox {
            remaining?.pointee = .zero
            return rect.offsetBy(dx: -box.offset, dy: 0)
        }
        return super.lineFragmentRect(forProposedRect: rect, at: index, writingDirection: writingDirection, remaining: remaining)
    }
}

extension NSAttributedString.Key {
    // TextKit 需要用换行分隔单元格、撑开空块。只给这些排版字符指定复制时的替代值。
    static let copySeparator = NSAttributedString.Key("DogO.CopySeparator")
}

@MainActor
extension MarkdownBlock {
    private typealias Attributes = [NSAttributedString.Key: Any]

    func attributed(wrapped: Bool, last: Bool) -> NSAttributedString {
        let result = NSMutableAttributedString()
        let style = NSMutableParagraphStyle()
        style.lineSpacing = 5.5
        style.paragraphSpacing = last ? 0 : 10
        let depth = min(12, max(0, indent - 1) + max(0, quote - 1))
        style.headIndent = CGFloat(depth) * 16
        style.firstLineHeadIndent = style.headIndent
        let end = last ? "" : "\n"
        var color = NSColor(Color.ink)
        switch kind {
        case "code", "table":
            let box = MarkdownBox()
            box.setContentWidth(100, type: .percentageValueType)
            box.setWidth(last ? 0 : 10, type: .absoluteValueType, for: .margin, edge: .maxY)
            if kind == "table" {
                box.setWidth(MarkdownBox.toolbarHeight, type: .absoluteValueType, for: .padding, edge: .minY)
                return table(box: box, last: last)
            }
            let font = NSFont.monospacedSystemFont(ofSize: 13, weight: .regular)
            let code = visibleText
            if !wrapped {
                box.minimumWidth = ceil((code as NSString).size(withAttributes: [.font: font]).width) + 2
            }
            box.backgroundColor = NSColor(Color.surfaceMuted)
            box.setWidth(12, type: .absoluteValueType, for: .padding)
            box.setWidth(MarkdownBox.toolbarHeight + 10, type: .absoluteValueType, for: .padding, edge: .minY)
            style.textBlocks = [box]
            style.lineSpacing = 4.5
            style.paragraphSpacing = 0
            style.defaultTabInterval = font.maximumAdvancement.width * 4
            style.tabStops = []
            var attrs: Attributes = [.font: font, .paragraphStyle: style, .foregroundColor: color]
            if code.isEmpty && last { attrs[.copySeparator] = "" }
            return NSAttributedString(string: code.isEmpty ? "\n" : code + end, attributes: attrs)
        case "rule":
            let line = NSTextBlock()
            line.setContentWidth(100, type: .percentageValueType)
            line.setWidth(1, type: .absoluteValueType, for: .border, edge: .minY)
            line.setBorderColor(NSColor(Color.hairline))
            style.textBlocks = [line]
            style.lineSpacing = 0
            var attrs: Attributes = [.font: NSFont.systemFont(ofSize: 1), .paragraphStyle: style]
            if last { attrs[.copySeparator] = "" }
            return NSAttributedString(string: "\n", attributes: attrs)
        default:
            if quote > 0 {
                let bar = NSTextBlock()
                bar.setContentWidth(100, type: .percentageValueType)
                bar.setWidth(5, type: .absoluteValueType, for: .padding)
                bar.setWidth(10, type: .absoluteValueType, for: .padding, edge: .minX)
                bar.setWidth(3, type: .absoluteValueType, for: .border, edge: .minX)
                bar.setBorderColor(NSColor(Color.clay.opacity(0.55)))
                bar.backgroundColor = NSColor(Color.rail.opacity(0.45))
                bar.setWidth(style.paragraphSpacing, type: .absoluteValueType, for: .margin, edge: .maxY)
                style.textBlocks = [bar]
                style.paragraphSpacing = 0
                color = NSColor(Color.inkSecondary)
            }
            if let marker {
                let font = NSFont.systemFont(ofSize: 15, weight: .semibold)
                style.headIndent += ceil((marker as NSString).size(withAttributes: [.font: font]).width) + 9
                style.tabStops = [NSTextTab(textAlignment: .left, location: style.headIndent)]
                result.append(NSAttributedString(string: marker + "\t", attributes: [
                    .font: font, .foregroundColor: NSColor(Color.clay.opacity(0.85))
                ]))
            }
            if let heading {
                style.headerLevel = heading
                style.paragraphSpacingBefore = 8
            }
            let size: CGFloat = [1: 22, 2: 19, 3: 17, 4: 15.5][heading ?? 0] ?? 15
            append(spans ?? [], to: result, size: size, bold: heading != nil, color: color)
            result.append(NSAttributedString(string: end, attributes: [.font: NSFont.systemFont(ofSize: size)]))
            result.addAttribute(.paragraphStyle, value: style, range: NSRange(location: 0, length: result.length))
            return result
        }
    }

    private func append(_ spans: [MarkdownSpan], to output: NSMutableAttributedString, size: CGFloat, bold: Bool, color: NSColor) {
        for span in spans {
            let weight: NSFont.Weight = bold || span.bold == true ? .semibold : .regular
            var attributes: Attributes = [.foregroundColor: color]
            var font = NSFont.systemFont(ofSize: size, weight: weight)
            if span.code == true {
                font = .monospacedSystemFont(ofSize: size * 0.9, weight: weight)
                attributes[.backgroundColor] = NSColor(Color.mist)
                attributes[.foregroundColor] = NSColor(Color.statusDanger)
            }
            if span.em == true { font = NSFontManager.shared.convert(font, toHaveTrait: .italicFontMask) }
            attributes[.font] = font
            if span.strike == true { attributes[.strikethroughStyle] = NSUnderlineStyle.single.rawValue }
            if let url = span.link.flatMap(URL.init(string:)),
               ["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") {
                attributes[.link] = url
            }
            output.append(NSAttributedString(string: span.text, attributes: attributes))
        }
    }

    private func table(box: MarkdownBox, last: Bool) -> NSAttributedString {
        guard let rows else { return NSAttributedString() }
        let output = NSMutableAttributedString()
        let table = NSTextTable()
        table.numberOfColumns = rows.first?.count ?? 0
        table.setContentWidth(100, type: .percentageValueType)
        box.minimumWidth = CGFloat(table.numberOfColumns) * 96
        for (i, row) in rows.enumerated() {
            for (j, cell) in row.enumerated() {
                let block = NSTextTableBlock(table: table, startingRow: i, rowSpan: 1, startingColumn: j, columnSpan: 1)
                block.setWidth(8, type: .absoluteValueType, for: .padding)
                block.backgroundColor = NSColor(i == 0 ? Color.rail : i.isMultiple(of: 2) ? Color.surfaceMuted : Color.surface)
                let style = NSMutableParagraphStyle()
                style.textBlocks = [box, block]
                style.alignment = cell.align == "right" ? .right : cell.align == "center" ? .center : .left
                let start = output.length
                append(cell.spans, to: output, size: 13.5, bold: i == 0, color: NSColor(Color.ink))
                var attributes: Attributes = [.font: NSFont.systemFont(ofSize: 13.5)]
                if j + 1 < row.count { attributes[.copySeparator] = "\t" }
                else if last && i + 1 == rows.count { attributes[.copySeparator] = "" }
                output.append(NSAttributedString(string: "\n", attributes: attributes))
                output.addAttribute(.paragraphStyle, value: style, range: NSRange(location: start, length: output.length - start))
            }
        }
        return output
    }
}

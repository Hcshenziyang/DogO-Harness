import SwiftUI
import AppKit

/// 直接嵌入会话滚动区，让 AppKit 处理拖选、键盘扩选、链接和系统拷贝菜单。
final class MarkdownTextView: NSTextView {
    private struct Toolbar {
        let box: MarkdownBox
        let view: NSHostingView<MarkdownTools>
    }

    private var toolbars = [Int: Toolbar]()
    private var blocks = [MarkdownBlock]()
    private var starts = [Int]()
    private var wrapped = Set<Int>()
    var review: ((String) -> Void)?

    /// 在原生文本菜单上追加复核，保留系统的复制、查找和选区操作。
    override func menu(for event: NSEvent) -> NSMenu? {
        let original = super.menu(for: event)
        guard review != nil, !string.isEmpty else { return original }
        let menu = original?.copy() as? NSMenu ?? NSMenu()
        if !menu.items.isEmpty { menu.addItem(.separator()) }
        let title = selectedRange().length > 0 ? "请其他助手复核选中内容" : "请其他助手复核"
        menu.addItem(withTitle: title, action: #selector(reviewText), keyEquivalent: "").target = self
        return menu
    }

    @objc func reviewText() {
        review?(selectedPlainText() ?? blocks.map(\.visibleText).joined(separator: "\n"))
    }

    convenience init() {
        self.init(usingTextLayoutManager: false)
        let container = MarkdownContainer(size: .init(width: 320, height: CGFloat.greatestFiniteMagnitude))
        replaceTextContainer(container)
        isEditable = false
        isSelectable = true
        isRichText = true
        drawsBackground = false
        clipsToBounds = true
        isVerticallyResizable = false
        isHorizontallyResizable = false
        textContainerInset = .zero
        container.widthTracksTextView = false
        container.heightTracksTextView = false
        container.lineFragmentPadding = 0
        linkTextAttributes = [.foregroundColor: NSColor(Color.clay), .underlineStyle: NSUnderlineStyle.single.rawValue]
    }

    func update(_ next: [MarkdownBlock], wrapped: Set<Int>, toggle: @escaping (Int) -> Void) {
        guard let storage = textStorage else { return }
        // 流式输出只替换首个变化块之后的内容。末段变成中间段时需要补上段间距和换行。
        var common = 0
        while common < min(blocks.count, next.count), blocks[common] == next[common],
              wrapped.contains(common) == self.wrapped.contains(common),
              (common == blocks.count - 1) == (common == next.count - 1) {
            common += 1
        }
        guard common < blocks.count || common < next.count else { return }

        let start = common < starts.count ? starts[common] : storage.length
        let selection = selectedRange()
        let selected = selection.length > 0 ? (string as NSString).substring(with: selection) : nil
        for index in toolbars.keys where index >= common {
            toolbars.removeValue(forKey: index)?.view.removeFromSuperview()
        }
        starts.removeSubrange(common...)
        blocks = next
        self.wrapped = wrapped
        let tail = NSMutableAttributedString()
        for index in common..<next.count {
            let block = next[index]
            let part = block.attributed(wrapped: wrapped.contains(index), last: index == next.count - 1)
            starts.append(start + tail.length)
            tail.append(part)
            if part.length > 0, let style = part.attribute(.paragraphStyle, at: 0, effectiveRange: nil) as? NSParagraphStyle,
               let box = style.textBlocks.first as? MarkdownBox {
                let tools = MarkdownTools(block: block, wrapped: wrapped.contains(index)) { toggle(index) }
                let bar = NSHostingView(rootView: tools)
                bar.sizingOptions = []
                addSubview(bar)
                toolbars[index] = Toolbar(box: box, view: bar)
            }
        }
        storage.replaceCharacters(in: NSRange(location: start, length: storage.length - start), with: tail)
        if let selected, NSMaxRange(selection) <= storage.length,
           (string as NSString).substring(with: selection) == selected {
            setSelectedRange(selection)
        } else if selection.length > 0 {
            setSelectedRange(NSRange(location: 0, length: 0))
        }
        needsLayout = true
        invalidateIntrinsicContentSize()
    }

    func height(for width: CGFloat) -> CGFloat {
        guard width > 0, let container = textContainer, let manager = layoutManager, !blocks.isEmpty else { return 0 }
        if container.size.width != width {
            for toolbar in toolbars.values { toolbar.box.offset = 0 }
            container.size.width = width
        }
        manager.ensureLayout(for: container)
        return ceil(manager.usedRect(for: container).maxY)
    }

    override func layout() {
        super.layout()
        guard bounds.width > 0, let manager = layoutManager else { return }
        _ = height(for: bounds.width)
        for (index, toolbar) in toolbars {
            let glyph = manager.glyphIndexForCharacter(at: starts[index])
            let top = manager.lineFragmentRect(forGlyphAt: glyph, effectiveRange: nil).minY
            let padding: CGFloat = blocks[index].kind == "code" ? 10 : 8
            toolbar.view.frame = NSRect(x: 0, y: top - padding - MarkdownBox.toolbarHeight,
                                       width: bounds.width, height: MarkdownBox.toolbarHeight)
        }
    }

    override func accessibilityChildren() -> [Any]? {
        // NSTextView 默认只暴露正文中的链接，补上嵌入的代码和表格按钮。
        let bars = toolbars.keys.sorted().compactMap { toolbars[$0]?.view }
        return (super.accessibilityChildren() ?? []) + NSAccessibility.unignoredChildren(from: bars)
    }

    override func scrollWheel(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        if abs(event.scrollingDeltaX) > abs(event.scrollingDeltaY), let manager = layoutManager, let storage = textStorage {
            for (index, toolbar) in toolbars {
                let glyph = manager.glyphIndexForCharacter(at: starts[index])
                let frame = manager.boundsRect(for: toolbar.box, at: glyph, effectiveRange: nil)
                guard frame.minY <= point.y, point.y <= frame.maxY, frame.width > bounds.width else { continue }
                let delta = event.scrollingDeltaX * (event.hasPreciseScrollingDeltas ? 1 : 12)
                toolbar.box.offset = min(frame.width - bounds.width, max(0, toolbar.box.offset - delta))
                let end = index + 1 < starts.count ? starts[index + 1] : storage.length
                let range = NSRange(location: starts[index], length: end - starts[index])
                manager.invalidateLayout(forCharacterRange: range, actualCharacterRange: nil)
                needsDisplay = true
                return
            }
        }
        super.scrollWheel(with: event)
    }

    override func writeSelection(to pasteboard: NSPasteboard, type: NSPasteboard.PasteboardType) -> Bool {
        // 系统“拷贝”仍会请求旧名称 NSStringPboardType，直接拷贝纯文本则传入 .string。
        guard type == .string || type.rawValue == "NSStringPboardType" else {
            return super.writeSelection(to: pasteboard, type: type)
        }
        guard let text = selectedPlainText() else { return false }
        return pasteboard.setString(text, forType: .string)
    }

    private func selectedPlainText() -> String? {
        guard let storage = textStorage else { return nil }
        let parts = selectedRanges.compactMap { value -> String? in
            let range = value.rangeValue
            guard range.length > 0 else { return nil }
            let part = storage.attributedSubstring(from: range)
            let text = NSMutableString(string: part.string)
            part.enumerateAttribute(.copySeparator, in: NSRange(location: 0, length: part.length), options: .reverse) { value, range, _ in
                if let separator = value as? String {
                    text.replaceCharacters(in: range, with: String(repeating: separator, count: range.length))
                }
            }
            return text as String
        }
        return parts.isEmpty ? nil : parts.joined(separator: "\n")
    }
}

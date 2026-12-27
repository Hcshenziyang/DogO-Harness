import AppKit
import SwiftUI

typealias LocalState<Value> = SwiftUI.State<Value>

@main
@MainActor
struct MarkdownSelectionTests {
    static func main() async {
        _ = NSApplication.shared
        let engine = MarkdownEngine(resources: URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true))
        let code = String(repeating: "value + ", count: 15) + "2"
        let source = """
        开始👩🏽‍💻这句话有**重点**。

        ## 第二节

        > 引用*例子*

        - 清单一
        - [x] 第二项

        | 角色 | 进展 |
        | --- | ---: |
        | 甲 | **完成** |

        ~~~swift
        let x = \(code)
        print(x)
        ~~~

        看[链接](https://example.org)和`变量`，到这里结束。
        """
        let blocks = await engine.parse(source)
        let view = MarkdownTextView()
        view.update(blocks, wrapped: []) { _ in }
        precondition(view.isSelectable && !view.isEditable)
        let text = view.string as NSString
        let storage = view.textStorage!
        let range = text.range(of: "这句话有重点。\n第二节\n引用例子\n•\t清单一\n☑\t第二项\n角色\n进展\n甲\n完成\nlet x = \(code)\nprint(x)\n看链接和变量")
        precondition(range.location != NSNotFound, view.string)
        precondition(storage.attribute(.link, at: text.range(of: "链接").location, effectiveRange: nil) as? URL == URL(string:"https://example.org"))
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        func copy(_ range: NSRange) -> String {
            view.setSelectedRange(range)
            board.clearContents()
            precondition(view.writeSelection(to: board, types: view.writablePasteboardTypes))
            return board.string(forType: .string)!
        }
        let expected = "这句话有重点。\n第二节\n引用例子\n•\t清单一\n☑\t第二项\n角色\t进展\n甲\t完成\nlet x = \(code)\nprint(x)\n看链接和变量"
        let selection = copy(range)
        precondition(selection == expected, selection)
        var reviewed: String?
        view.review = { reviewed = $0 }
        view.reviewText()
        precondition(reviewed == expected && view.selectedRange() == range)
        view.setSelectedRange(NSRange(location: 0, length: 0))
        view.reviewText()
        precondition(reviewed == MarkdownBody(blocks: blocks).plainText)
        print("PASS review only the selected text or the full visible reply")
        precondition(copy(NSRange(location: 0, length: text.length)) == MarkdownBody(blocks: blocks).plainText)
        print("PASS native copy across heading, list, quote, table, code and link")
        let narrow = view.height(for: 260)
        view.frame = NSRect(x: 0, y: 0, width: 260, height: narrow)
        view.layoutSubtreeIfNeeded()
        let manager = view.layoutManager!
        func line(_ phrase: String) -> NSRect {
            let char = text.range(of: phrase).location
            return manager.lineFragmentRect(forGlyphAt: manager.glyphIndexForCharacter(at: char), effectiveRange: nil)
        }
        precondition(narrow > 200 && narrow < 1000)
        precondition(line("角色").minY == line("进展").minY)
        precondition(line("let x").width > 260)
        precondition(line("看链接").width <= 260 && line("看链接").maxY <= narrow)
        let codeRange = text.range(of: "let x")
        let style = storage.attribute(.paragraphStyle, at: codeRange.location, effectiveRange: nil) as! NSParagraphStyle
        let box = style.textBlocks.first as! MarkdownBox
        let origin = line("let x").minX
        box.offset = 85
        manager.invalidateLayout(forCharacterRange: codeRange, actualCharacterRange: nil)
        manager.ensureLayout(for: view.textContainer!)
        precondition(line("let x").minX == origin - 85 && line("看链接").minX == 0)
        precondition(copy(range) == expected)
        let index = blocks.firstIndex { $0.kind == "code" }!
        view.setSelectedRange(range)
        view.update(blocks, wrapped: [index]) { _ in }
        let wrapped = view.height(for: 260)
        precondition(wrapped > narrow && line("let x").width <= 260)
        precondition(view.height(for: 680) < wrapped)
        precondition(view.selectedRange() == range)
        print("PASS native table cells, wrapping, resize and selection retention")
        let more = await engine.parse(source + " 新增\n\n继续输出。", stream: "test")
        view.update(more, wrapped: [index]) { _ in }
        precondition(view.selectedRange() == range && copy(range) == expected)
        view.update(more, wrapped: [index]) { _ in }
        precondition(view.selectedRange() == range)
        view.update([], wrapped: []) { _ in }
        precondition(view.string.isEmpty && view.selectedRange().length == 0)
        print("PASS selection retained across stream updates and cleared on replacement")

        for sample in ["段落\n\n---", "~~~swift\n~~~", "~~~swift\nabc\n\n~~~",
                       "|甲|乙|丙|丁|\n|-|-|-|-|\n|一||三||",
                       String(repeating: "## 小节\n\n跨段测试 👨‍👩‍👧‍👦 **正文**\n\n", count: 100) + "结束"] {
            let result = await engine.parse(sample)
            view.update(result, wrapped: []) { _ in }
            let height = view.height(for: 225)
            precondition(height.isFinite && height > 0)
            let all = copy(NSRange(location: 0, length: storage.length))
            precondition(all == MarkdownBody(blocks: result).plainText)
        }
        let fallback = await MarkdownEngine(resources: nil).parse("**第一段**\n\n第二段")
        precondition(fallback.first?.visibleText == "第一段\n\n第二段")
        print("PASS empty cells, terminal blocks, long answers and missing-resource fallback")
    }
}

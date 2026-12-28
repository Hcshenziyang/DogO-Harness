import Foundation
import JavaScriptCore

struct MarkdownSpan: Decodable, Sendable, Equatable {
    var text: String
    var code: Bool?
    var bold: Bool?
    var em: Bool?
    var strike: Bool?
    var link: String?
}

struct MarkdownCell: Decodable, Sendable, Equatable {
    var spans: [MarkdownSpan]
    var align: String?
}

struct MarkdownBlock: Decodable, Sendable, Equatable {
    var kind: String
    var indent: Int
    var quote: Int
    var marker: String?
    var heading: Int?
    var spans: [MarkdownSpan]?
    var language: String?
    var text: String?
    var rows: [[MarkdownCell]]?

    var visibleText: String {
        switch kind {
        case "code":
            var code = text ?? ""
            if code.hasSuffix("\n") { code.removeLast() }
            return code
        case "table": return tsv
        case "rule": return ""
        default: return (marker.map { $0 + "\t" } ?? "") + (spans ?? []).map(\.text).joined()
        }
    }

    var tsv: String {
        (rows ?? []).map { row in
            row.map { $0.spans.map(\.text).joined() }.joined(separator: "\t")
        }.joined(separator: "\n")
    }
}

actor MarkdownEngine {
    static let shared = MarkdownEngine()
    private let context: JSContext?
    // 回滚到已读段落时复用完成稿。流式前缀继续交给 JS 的增量解析，避免在缓存里保留每次增量。
    private final class Parsed {
        let blocks: [MarkdownBlock]
        init(_ blocks: [MarkdownBlock]) { self.blocks = blocks }
    }
    private let completed = NSCache<NSData, Parsed>()

    init(resources: URL? = Bundle.main.resourceURL) {
        completed.countLimit = 48
        completed.totalCostLimit = 2 * 1024 * 1024
        let js = JSContext()
        for script in ["markdown-it.min.js", "MarkdownBlocks.js"] {
            guard let url = resources?.appendingPathComponent(script),
                  let program = try? String(contentsOf: url, encoding: .utf8) else {
                context = nil
                return
            }
            js?.evaluateScript(program)
        }
        context = js
    }

    func parse(_ source: String, stream: String = "") -> [MarkdownBlock] {
        guard !source.isEmpty, !Task.isCancelled else { return [] }
        let key = stream.isEmpty && (128...262144).contains(source.utf8.count) ? Data(source.utf8) as NSData : nil
        if let key, let cached = completed.object(forKey: key) { return cached.blocks }
        guard let json = context?.objectForKeyedSubscript("dogoBlocks")?
                .call(withArguments: [source, stream])?.toString(),
              let blocks = try? JSONDecoder().decode([MarkdownBlock].self, from: Data(json.utf8)) else {
            // 资源不可用时仍保留可读、可复制的正文，不让整条消息消失。
            let value = try? AttributedString(markdown: source, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))
            let text = value.map { String($0.characters) } ?? source
            return [MarkdownBlock(kind: "text", indent: 0, quote: 0, spans: [MarkdownSpan(text: text)])]
        }
        if let key, !Task.isCancelled {
            let cost = key.length + json.utf8.count + blocks.count * MemoryLayout<MarkdownBlock>.stride
            if cost <= completed.totalCostLimit / 2 {
                completed.setObject(Parsed(blocks), forKey: key, cost: cost)
            }
        }
        return blocks
    }

    func forget(_ stream: String) {
        _ = context?.objectForKeyedSubscript("forgetStream")?.call(withArguments: [stream])
    }
}

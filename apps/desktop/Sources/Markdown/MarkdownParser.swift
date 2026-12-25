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

    var tsv: String {
        (rows ?? []).map { row in
            row.map { $0.spans.map(\.text).joined() }.joined(separator: "\t")
        }.joined(separator: "\n")
    }
}

actor MarkdownEngine {
    static let shared = MarkdownEngine()
    private let context: JSContext?

    init(resources: URL? = Bundle.main.resourceURL) {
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
        guard !Task.isCancelled,
              let json = context?.objectForKeyedSubscript("dogoBlocks")?
                .call(withArguments: [source, stream])?.toString() else { return [] }
        return (try? JSONDecoder().decode([MarkdownBlock].self, from: Data(json.utf8))) ?? []
    }

    func forget(_ stream: String) {
        _ = context?.objectForKeyedSubscript("forgetStream")?.call(withArguments: [stream])
    }
}

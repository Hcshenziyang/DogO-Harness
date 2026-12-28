import Foundation

@main struct MarkdownTests {
    static func main() async throws {
        let root = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
        let engine = MarkdownEngine(resources: root)
        let input = """
        # 任务 **进度**

        > 读 *说明*
        >
        > 3. 三
        >    - [x] 通过
        >    - [ ] 复查

        | 工作 | 结果 |
        |:---|---:|
        | A | ~~错~~ |

        [站点](https://example.org) [恶意](javascript:alert()) <script>1</script>

        ~~~swift
        print("好")
        ~~~
        """
        let results = await engine.parse(input)
        precondition(results.first?.heading == 1 && results.first?.spans?.contains { $0.bold == true } == true)
        precondition(results.contains { $0.quote == 1 && $0.marker == "3." })
        precondition(results.contains { $0.indent == 2 && $0.marker == "☑" })
        precondition(results.contains { $0.indent == 2 && $0.marker == "☐" })
        let table = results.first { $0.kind == "table" }
        precondition(table?.tsv == "工作\t结果\nA\t错")
        precondition(table?.rows?.last?.last?.align == "right")
        let links = results.flatMap { $0.spans ?? [] }.compactMap(\.link)
        precondition(links == ["https://example.org"])
        precondition(results.last?.language == "swift" && results.last?.text == "print(\"好\")\n")
        for n in 1...input.count {
            let source = String(input.prefix(n))
            let partial = await engine.parse(source, stream: "one")
            let expected = await engine.parse(source)
            precondition(String(describing: partial) == String(describing: expected), "partial \(n)")
        }
        await engine.forget("one")
        let long = String(repeating: input + "\n\n", count: 12)
        let original = await engine.parse(long)
        let another = await engine.parse(long + "\n# 尾段")
        let revisited = await engine.parse(long)
        let streaming = await engine.parse(long, stream: "revisit")
        precondition(original == revisited && original == streaming && another != original)
        await engine.forget("revisit")
        print("Native Markdown passed with \(input.count) streaming prefixes")
    }
}

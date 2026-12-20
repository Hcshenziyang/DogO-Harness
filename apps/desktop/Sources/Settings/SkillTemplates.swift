import Foundation

/// 和 Web 共用本地资源清单。编辑器只载入草稿，安装和授权仍走原有接口。
struct SkillTemplates {
    struct Entry: Decodable, Identifiable {
        let id: String
        let title: String
        let suggestName: Bool?

        func body(from resources: URL?) throws -> String {
            guard let resources, valid else { throw Problem(error: "技能模板路径无效") }
            let url = resources.appendingPathComponent("templates/\(id)/SKILL.md")
            let data = try Data(contentsOf: url)
            guard data.count <= 65536, let text = String(data: data, encoding: .utf8),
                  !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                throw Problem(error: "技能模板内容无效或超过 64 KiB")
            }
            return text
        }

        fileprivate var valid: Bool {
            id.range(of: #"^[A-Za-z0-9_-]{1,64}\z"#, options: .regularExpression) != nil
                && !title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
    }

    private struct Manifest: Decodable {
        let initial: String
        let entries: [Entry]
    }

    let entries: [Entry]
    let initialEntry: Entry

    static func load(from resources: URL?) throws -> SkillTemplates {
        guard let resources else { throw Problem(error: "无法定位技能模板") }
        let data = try Data(contentsOf: resources.appendingPathComponent("templates/catalog.json"))
        let manifest = try JSONDecoder().decode(Manifest.self, from: data)
        let entries = manifest.entries
        guard entries.allSatisfy(\.valid), Set(entries.map(\.id)).count == entries.count,
              let initial = entries.first(where: { $0.id == manifest.initial }) else {
            throw Problem(error: "技能模板清单无效")
        }
        return SkillTemplates(entries: entries, initialEntry: initial)
    }
}

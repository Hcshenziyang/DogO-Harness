import SwiftUI

/// 草稿只读，用户检查后再由技能管理页保存。
enum Experience {
    struct Draft: Decodable { let workspace_id: Int?, name: String, body: String }

    static func draft(_ api: API, _ source: String, _ workspace: Int?) async throws -> Draft {
        guard ClientFeatures.isVisible(.experience) else { throw Problem(error: "经验复用已关闭") }
        let draft: Draft = try await api.read(source)
        guard draft.workspace_id == workspace else { throw Problem(error: "请切回该任务的工作目录") }
        return draft
    }

    static func promote(_ api: API, _ path: String, _ id: Int, _ revision: Int, _ name: String) async throws -> Agent {
        guard ClientFeatures.isVisible(.experience) else { throw Problem(error: "经验复用已关闭") }
        return try await api.read(path + "/\(id)/promote", "POST", ["name": name, "revision": revision])
    }
}

// 让表单自己持有名称。连续切换工作流草稿和角色表单时，
// 文本框与保存按钮必须基于同一份初始值判断，不能依赖父视图的旧快照。
struct RolePromotion: View {
    let role: String?, model: String?
    @LocalState var name: String
    @Binding var busy: Bool
    let save: (String) -> Void
    let cancel: () -> Void

    var body: some View {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        VStack(alignment: .leading, spacing: 12) {
            Text("保存为固定助手").font(.headline)
            TextField("助手名称", text: $name).textFieldStyle(.roundedBorder)
            if let role, !role.isEmpty {
                Text(role).font(.callout.weight(.medium))
            }
            if let model, !model.isEmpty {
                Text(model).font(.caption).foregroundStyle(Color.inkSecondary)
            }
            Text("保留职责、模型和技能绑定。不会复制对话、私有记忆或工具授权。保存后可在设置中授权读取技能。")
                .font(.caption)
                .foregroundStyle(Color.inkSecondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("取消", action: cancel)
                Button("保存") { save(trimmed) }
                    .buttonStyle(.borderedProminent)
                    .disabled(trimmed.isEmpty)
            }
        }
        .disabled(busy)
        .padding(12)
        .background(Color.surface, in: RoundedRectangle(cornerRadius: 10))
    }
}

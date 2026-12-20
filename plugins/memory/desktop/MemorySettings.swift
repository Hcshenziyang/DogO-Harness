import SwiftUI

/// 私有正文与助手其他设置共用同一版本，提交仍由宿主的助手编辑器负责。
struct PrivateMemoryEditor: View {
    @Binding var memory: String

    var body: some View {
        SurfaceCard {
            VStack(alignment: .leading, spacing: 8) {
                HStack {
                    SectionHeading(title: "私有记忆")
                    Spacer()
                    Text("\(memory.count) / 4000")
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(memory.count > 4000 ? Color.statusDanger : Color.inkSecondary)
                }
                TextField("供此助手在不同会话中参考", text: $memory, axis: .vertical).lineLimit(2...6)
            }
        }
    }
}

struct MemorySources: View {
    @Binding var preferences: AssistantPreferences

    var body: some View {
        Toggle("读取个人共享记忆 · personal/MEMORY.md", isOn: $preferences.personal_notes)
        Toggle("读取项目笔记，跨会话复用", isOn: $preferences.project_notes)
    }
}

struct MemoryPermission: View {
    @Binding var allowed: Bool

    var body: some View {
        Toggle("更新私有记忆和补充文档", isOn: $allowed)
    }
}

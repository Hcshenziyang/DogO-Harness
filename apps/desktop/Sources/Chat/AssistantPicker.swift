import SwiftUI

/// 接收助手选择弹层，与目录、权限选择器保持同一套菜单语言。
struct AssistantPicker: View {
    @EnvironmentObject var store: Workspace
    let dismiss: () -> Void

    private var defaultSubtitle: String {
        guard let agent = store.selected else { return "跟随会话设置" }
        let model = store.inference?.model
        return agent.displayName(in: store.models, override: model)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(spacing: 1) {
                Button {
                    store.recipient = nil
                    store.inference = nil
                    dismiss()
                } label: {
                    row(
                        title: "会话默认助手",
                        subtitle: defaultSubtitle,
                        selected: store.recipient == nil
                    )
                }
                .buttonStyle(PickerRowStyle())
            }
            .padding(.horizontal, 6)
            .padding(.top, 6)

            if !store.agents.isEmpty {
                Divider()
                    .overlay(Color.hairline)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 4)

                Text("指定接收助手")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(Color.inkSecondary)
                    .padding(.horizontal, 15)
                    .padding(.bottom, 4)

                if store.agents.count > 7 {
                    ScrollView {
                        agentRows
                    }
                    .frame(maxHeight: 260)
                } else {
                    agentRows
                }
            }
        }
        .frame(width: 296)
        .padding(.bottom, 6)
    }

    private var agentRows: some View {
        VStack(spacing: 1) {
            ForEach(store.agents) { choice in
                Button {
                    store.recipient = choice.id
                    store.inference = nil
                    dismiss()
                } label: {
                    let model = store.models.first { $0.id == choice.model }?.menuName ?? choice.localModel ?? choice.model
                    row(
                        title: choice.name,
                        subtitle: model,
                        selected: store.recipient == choice.id
                    )
                }
                .buttonStyle(PickerRowStyle())
            }
        }
        .padding(.horizontal, 6)
    }

    private func row(title: String, subtitle: String, selected: Bool) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "person.crop.circle")
                .font(.system(size: 14))
                .foregroundStyle(selected ? Color.ink : Color.inkSecondary)
                .frame(width: 18)
            VStack(alignment: .leading, spacing: 2) {
                Text(title)
                    .font(.system(size: 12.5, weight: selected ? .medium : .regular))
                    .foregroundStyle(Color.ink)
                    .lineLimit(1)
                    .truncationMode(.middle)
                Text(subtitle)
                    .font(.system(size: 10.5))
                    .foregroundStyle(Color.inkSecondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            Spacer(minLength: 8)
            if selected {
                Image(systemName: "checkmark")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.ink)
                    .frame(width: 14)
            }
        }
        .padding(.horizontal, 9)
        .frame(minHeight: 44)
        .contentShape(Rectangle())
    }
}

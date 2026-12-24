import SwiftUI

/// 工作目录 / 项目目录的自定义选择弹层，替代系统 Menu 长列表。
struct SpacePicker: View {
    @EnvironmentObject var store: Workspace
    let manageProject: (Int) -> Void
    let newProject: () -> Void
    let dismiss: () -> Void

    private var currentProjectName: String {
        store.projects.first { $0.id == store.project }?.name ?? "当前项目"
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(store.project == nil ? "选择项目目录" : "工作目录")
                    .font(.system(size: 13, weight: .medium))
                    .foregroundStyle(Color.ink)
                Spacer(minLength: 12)
                Text(store.project == nil ? "普通会话" : currentProjectName)
                    .font(.system(size: 11))
                    .foregroundStyle(Color.inkSecondary)
                    .lineLimit(1)
                    .truncationMode(.middle)
            }
            .padding(.horizontal, 14)
            .frame(height: 38)

            if let project = store.project {
                projectSpaces(project)
            } else {
                projectScopes
            }
        }
        .frame(width: 328)
    }

    @ViewBuilder private func projectSpaces(_ project: Int) -> some View {
        if store.needsSpace {
            Label("请选择本轮使用的工作目录", systemImage: "exclamationmark.circle")
                .font(.system(size: 11))
                .foregroundStyle(Color.clay)
                .padding(.horizontal, 14)
                .padding(.bottom, 8)
        }

        VStack(spacing: 1) {
            if store.spaces.count > 5 {
                ScrollView {
                    VStack(spacing: 1) {
                        ForEach(store.spaces) { space in spaceRow(space) }
                    }
                }
                .frame(maxHeight: 250)
            } else {
                ForEach(store.spaces) { space in
                    spaceRow(space)
                }
            }
            if store.spaces.isEmpty {
                if store.needsSpace {
                    Button {
                        store.missingSpace = false
                        dismiss()
                    } label: {
                        optionLabel(
                            icon: "bubble.left",
                            title: "不使用工作目录，继续聊天",
                            subtitle: "本次不关联项目文件目录",
                            selected: false
                        )
                    }
                    .buttonStyle(PickerRowStyle())
                } else {
                    optionLabel(
                        icon: "folder",
                        title: "尚未关联目录",
                        subtitle: "可在项目设置中关联工作目录",
                        selected: false
                    )
                }
            }
        }
        .padding(.horizontal, 6)

        Divider()
            .overlay(Color.hairline)
            .padding(.horizontal, 12)
            .padding(.top, 6)

        Button {
            dismiss()
            manageProject(project)
        } label: {
            footerLabel(icon: "gearshape", title: "管理关联目录…")
        }
        .buttonStyle(PickerRowStyle(radius: 0))
    }

    private var projectScopes: some View {
        VStack(spacing: 0) {
            VStack(spacing: 1) {
                Button {
                    store.select(nil)
                    dismiss()
                } label: {
                    optionLabel(
                        icon: "folder",
                        title: "普通会话",
                        subtitle: "使用默认工作目录，不绑定项目",
                        selected: store.project == nil
                    )
                }
                .buttonStyle(PickerRowStyle())

                if !store.projects.isEmpty {
                    HStack {
                        Text("项目")
                            .font(.system(size: 11, weight: .medium))
                            .foregroundStyle(Color.inkSecondary)
                        Spacer()
                    }
                    .padding(.horizontal, 10)
                    .padding(.top, 8)
                    .padding(.bottom, 3)

                    if store.projects.count > 6 {
                        ScrollView {
                            VStack(spacing: 1) { projectRows }
                        }
                        .frame(maxHeight: 250)
                    } else {
                        projectRows
                    }
                }
            }
            .padding(.horizontal, 6)

            Divider()
                .overlay(Color.hairline)
                .padding(.horizontal, 12)
                .padding(.top, 6)

            Button {
                dismiss()
                newProject()
            } label: {
                footerLabel(icon: "plus", title: "新建项目…")
            }
            .buttonStyle(PickerRowStyle(radius: 0))
        }
    }

    private var projectRows: some View {
        ForEach(store.projects) { project in
            Button {
                store.select(nil, project: project.id)
                dismiss()
            } label: {
                optionLabel(
                    icon: "folder",
                    title: project.name,
                    subtitle: project.workspace_root ?? "未指定默认目录",
                    selected: store.project == project.id
                )
            }
            .buttonStyle(PickerRowStyle())
        }
    }

    private func spaceRow(_ space: FileWorkspace) -> some View {
        let selected = space.id == store.selectedSpace
        let url = URL(fileURLWithPath: space.root)
        let isDefault = store.folder?.workspace_root == space.root
        return Button {
            store.chooseSpace(space.id)
            dismiss()
        } label: {
            optionLabel(
                icon: "folder",
                title: url.lastPathComponent,
                subtitle: space.root,
                selected: selected,
                tag: isDefault ? "默认" : nil
            )
        }
        .buttonStyle(PickerRowStyle())
        .accessibilityLabel("工作目录 " + space.root)
        .accessibilityValue(selected ? "当前目录" : (isDefault ? "项目默认目录" : ""))
    }

    private func optionLabel(
        icon: String,
        title: String,
        subtitle: String,
        selected: Bool,
        tag: String? = nil
    ) -> some View {
        HStack(spacing: 10) {
            Image(systemName: icon)
                .font(.system(size: 13))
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
            if let tag {
                Text(tag)
                    .font(.system(size: 10.5))
                    .foregroundStyle(Color.inkSecondary)
            }
            if selected {
                Image(systemName: "checkmark")
                    .font(.system(size: 11, weight: .semibold))
                    .foregroundStyle(Color.ink)
                    .frame(width: 14)
            }
        }
        .padding(.horizontal, 9)
        .frame(minHeight: 46)
        .contentShape(Rectangle())
    }

    private func footerLabel(icon: String, title: String) -> some View {
        HStack(spacing: 9) {
            Image(systemName: icon)
                .font(.system(size: 11.5))
                .foregroundStyle(Color.inkSecondary)
                .frame(width: 16)
            Text(title)
                .font(.system(size: 12.5))
                .foregroundStyle(Color.ink)
            Spacer()
        }
        .padding(.horizontal, 14)
        .frame(height: 36)
        .contentShape(Rectangle())
    }
}

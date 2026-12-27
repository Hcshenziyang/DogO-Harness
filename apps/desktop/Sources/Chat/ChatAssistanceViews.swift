import SwiftUI

/// 把选择、分工和模型都收进一个弹层，正文只保留一行邀请摘要。
struct ChatAssistancePicker: View {
    @EnvironmentObject private var store: Workspace
    let openSettings: () -> Void
    @LocalState private var role = ""
    @LocalState private var model = ""
    @LocalState private var addingRole = false

    private var prefs: AssistantPreferences? { store.invitationProfile?.preferences }
    private var remaining: Int {
        max(0, 6 - (store.guidanceTarget?.assistance?.count ?? 0) - store.invitation.members.count)
    }
    private var permittedModels: [ModelChoice] {
        store.models.filter { !$0.id.hasPrefix("cli/") && prefs?.temporary_models.contains($0.id) == true }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("邀请协助").font(.headline)
                Text(store.agentName(store.invitationLead) ?? "主助手")
                    .lineLimit(1).truncationMode(.middle).font(.caption).foregroundStyle(Color.inkSecondary)
                Spacer()
                Button("完成") { store.invitationOpen = false }
                    .buttonStyle(SoftPillStyle(tint: .clay))
                    .keyboardShortcut(.defaultAction)
            }
            if !store.invitationIsCurrent {
                Text("主助手或回合已变化，请重新选择。")
                Button("清空本次邀请") { store.invitation = ChatInvitation() }
            } else if store.invitationMode == .readOnly {
                Text("只读模式禁止委派。可在输入框下方调整权限。")
            } else if store.invitationTools == nil {
                ProgressView("正在读取助手权限…").controlSize(.small)
            } else if store.invitationTools?.delegate_task != true {
                Text("请在主助手的「工具权限」里打开「委派子任务」。")
                settings
            } else {
                pickerBody
            }
        }
        .padding(16)
        .frame(width: 368, alignment: .leading)
        .font(.callout)
    }

    private var settings: some View {
        Button("管理助手权限…") {
            store.invitationOpen = false
            openSettings()
        }.buttonStyle(.link)
    }

    @ViewBuilder private var pickerBody: some View {
        Picker("处理方式", selection: $store.invitation.background) {
            Text("统一汇总").tag(false)
            Text("后台协助").tag(true)
        }
        .labelsHidden().pickerStyle(.segmented)
        Text(store.invitation.background
             ? "主助手照常回答。意见单独保留，需要时再汇总。"
             : "成员独立处理，主助手收到结果后统一回答。")
            .foregroundStyle(Color.inkSecondary).font(.caption)
        ScrollView {
            VStack(alignment: .leading, spacing: 8) {
                if !store.invitation.isEmpty {
                    HStack {
                        Text("本次分工").font(.callout.weight(.medium))
                        Spacer()
                        Button("清空") { store.invitation.members.removeAll() }
                            .font(.caption).buttonStyle(.plain).foregroundStyle(Color.inkSecondary)
                    }
                    ForEach(Array(store.invitation.members.enumerated()), id: \.offset) { index, member in
                        VStack(alignment: .leading, spacing: 5) {
                            HStack(spacing: 6) {
                                Image(systemName: member.agent_id == nil ? "person.crop.circle.dashed" : "person.crop.circle")
                                    .foregroundStyle(Color.clay)
                                Text(store.memberName(member)).fontWeight(.medium).lineLimit(1)
                                Text(display(member.model.isEmpty ? store.invitationModel : member.model))
                                    .foregroundStyle(Color.inkSecondary).font(.caption).lineLimit(1)
                                Spacer(minLength: 0)
                                Button {
                                    if store.invitation.members.indices.contains(index) {
                                        store.invitation.members.remove(at: index)
                                    }
                                } label: { Image(systemName: "xmark.circle.fill") }
                                .buttonStyle(.plain).foregroundStyle(Color.inkSecondary)
                                .help("移除成员")
                            }
                            TextField("分工（选填），例如只检查重试条件", text: taskBinding(index), axis: .vertical)
                                .textFieldStyle(.plain).lineLimit(1...3).font(.callout)
                        }
                        .padding(9).background(Color.mist, in: RoundedRectangle(cornerRadius: 9))
                    }
                    Divider()
                }
                if remaining > 0 {
                    let others = store.assistanceCandidates.filter { agent in
                        !store.invitation.members.contains { $0.agent_id == agent.id }
                    }
                    ForEach(others) { agent in
                        Button { store.invite(InvitedMember(agent_id: agent.id, model: agent.model)) } label: {
                            HStack(spacing: 9) {
                                Image(systemName: "person.crop.circle").font(.title3).foregroundStyle(Color.inkSecondary)
                                VStack(alignment: .leading, spacing: 3) {
                                    Text(agent.name).lineLimit(1)
                                    Text(display(agent.model)).font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                                }
                                Spacer()
                                Image(systemName: "plus").foregroundStyle(Color.inkSecondary)
                            }
                            .padding(6).contentShape(Rectangle())
                        }
                        .buttonStyle(PickerRowStyle())
                    }
                    if prefs?.allow_temporary == true {
                        temporary
                    } else {
                        Text("在主助手的工具权限中开启「允许临时助手」后，可添加一次性角色。")
                            .foregroundStyle(Color.inkSecondary).font(.caption)
                        settings
                    }
                } else {
                    Text("已达到本轮 6 位成员上限").font(.caption).foregroundStyle(Color.inkSecondary)
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
        .frame(maxHeight: 320)
        .scrollBounceBehavior(.basedOnSize)
        Divider()
        Text("成员会收到原问题、本次补充和自己的分工，可读取共同授权的文件。不共享历史与图片，不允许写入、命令或桌面操作。")
            .font(.caption).foregroundStyle(Color.inkSecondary).fixedSize(horizontal: false, vertical: true)
    }

    private func display(_ id: String) -> String {
        store.models.first { $0.id == id }?.sourcedName ?? id
    }

    private func taskBinding(_ index: Int) -> Binding<String> {
        Binding {
            store.invitation.members.indices.contains(index) ? store.invitation.members[index].task : ""
        } set: { text in
            guard store.invitation.members.indices.contains(index) else { return }
            store.invitation.members[index].task = text
        }
    }

    @ViewBuilder private var temporary: some View {
        Button { addingRole.toggle() } label: {
            Label("临时助手", systemImage: addingRole ? "minus.circle" : "plus.circle")
                .font(.callout.weight(.medium)).foregroundStyle(Color.clay)
                .padding(.vertical, 5)
        }.buttonStyle(.plain)
        if addingRole {
            let title = role.trimmingCharacters(in: .whitespacesAndNewlines)
            TextField("本次职责，例如数据库审查员", text: $role)
                .textFieldStyle(.roundedBorder)
            HStack {
                Picker("模型", selection: $model) {
                    Text("跟随本轮模型").tag("")
                    ForEach(permittedModels) { option in Text(option.sourcedName).tag(option.id) }
                }.labelsHidden()
                Button("添加") {
                    store.invite(InvitedMember(role: title, model: model))
                    role = ""
                    addingRole = false
                }
                .disabled(title.isEmpty || title.count > 80 ||
                          (model.isEmpty && store.invitationModel.hasPrefix("cli/")) ||
                          store.invitation.members.contains { $0.role == title && $0.model == model })
            }
            if title.count > 80 { Text("职责最多 80 字").font(.caption).foregroundStyle(Color.clay) }
            if model.isEmpty && store.invitationModel.hasPrefix("cli/") {
                Text("请选择已授权的非命令行模型。").font(.caption).foregroundStyle(Color.clay)
            }
        }
    }
}

struct InvitationStrip: View {
    @EnvironmentObject var store: Workspace
    var body: some View {
        HStack(spacing: 7) {
            Button { store.invitationOpen = true } label: {
                HStack(spacing: 7) {
                    Image(systemName: "person.2")
                    Text(store.invitationIsCurrent ? store.invitation.mode : "请重新选择")
                        .fontWeight(.medium)
                    Text(store.invitation.members.map { store.memberName($0) }.joined(separator: "、"))
                        .lineLimit(1).truncationMode(.middle)
                    Image(systemName: "chevron.down").font(.caption2)
                }
            }.help("调整成员、分工与汇总方式")
            Button { store.invitation = ChatInvitation() } label: {
                Image(systemName: "xmark.circle.fill")
            }.help("取消本次邀请")
        }
        .buttonStyle(.plain).font(.caption).foregroundStyle(Color.clay)
        .padding(.horizontal, 10).padding(.vertical, 6)
        .background(Color.claySoft, in: Capsule()).disabled(store.sending)
    }
}

/// 折叠时一行显示状态，展开后按邀请顺序查看原文和单个成员的错误。
struct AssistanceDisclosure: View {
    @EnvironmentObject private var store: Workspace
    let results: [AssistanceResult]
    let question: String
    let run: Int
    var active = false
    let onExpand: () -> Void
    @LocalState private var expanded = false

    private var pending: Bool { results.contains(where: \.pending) }
    private var hasError: Bool { results.contains { !$0.pending && $0.status != "succeeded" } }
    private var title: String {
        let done = results.filter { $0.status == "succeeded" }.count
        let mode = results.allSatisfy(\.background) ? "后台协助" : "协助"
        let error = hasError ? (done == 0 && !pending ? " · 未完成" : " · 部分未完成") : ""
        return "\(results.count) 位成员\(mode) · \(done)/\(results.count) 已返回" + error
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Button {
                if !expanded { onExpand() }
                expanded.toggle()
            } label: {
                HStack(spacing: 7) {
                    if pending { ProgressView().controlSize(.small) }
                    else { Image(systemName: hasError ? "exclamationmark.circle" : "person.2") }
                    Text(title).lineLimit(1)
                    Image(systemName: expanded ? "chevron.up" : "chevron.down").font(.caption2)
                }
                .font(.callout.weight(.medium))
                .foregroundStyle(hasError ? Color.statusWarning : Color.inkSecondary)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            if expanded {
                ForEach(results) { item in
                    VStack(alignment: .leading, spacing: 7) {
                        HStack(spacing: 7) {
                            Text(item.name ?? store.memberName(item.member)).fontWeight(.medium)
                            if let model = item.model {
                                Text(store.models.first { $0.id == model }?.sourcedName ?? model)
                                    .font(.caption).lineLimit(1).truncationMode(.middle).foregroundStyle(Color.inkSecondary)
                            }
                            if item.background { Text("后台").font(.caption).foregroundStyle(Color.inkSecondary) }
                            Spacer(minLength: 0)
                            Text(item.statusLabel).foregroundStyle(item.error == nil ? Color.inkSecondary : Color.statusDanger)
                            if let answer = item.answer { CopyButton(text: answer) }
                        }.font(.callout)
                        if item.background, let supplement = item.supplement {
                            Text(supplement).font(.callout).foregroundStyle(Color.inkSecondary).textSelection(.enabled)
                        }
                        if !item.member.task.isEmpty {
                            Text(item.member.task).font(.callout).foregroundStyle(Color.inkSecondary).textSelection(.enabled)
                        }
                        if let text = item.answer { MarkdownText(source: text) }
                        if let error = item.error {
                            Text(error).font(.callout).foregroundStyle(Color.statusDanger).textSelection(.enabled)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(12).background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                }
                if !active && pending {
                    Button("停止后台协助") { Task { await store.stopAssistance(run) } }.buttonStyle(SoftPillStyle())
                } else if !active && results.contains(where: { $0.background && $0.answer != nil }) {
                    Button("请主助手汇总") { store.draftSummary(question: question, results: results) }
                        .buttonStyle(SoftPillStyle(tint: .clay))
                        .disabled(!store.draftEmpty || store.sending || store.history?.progress.turns.isEmpty == false)
                        .help("把意见带入输入框，确认后发送")
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

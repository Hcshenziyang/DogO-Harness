import SwiftUI

/// 编辑副本，取消时保留原分工。只有点完成才会改变流程顺序。
struct RoomSeatEditor: View {
    @EnvironmentObject private var desk: RoomController
    @Environment(\.dismiss) private var dismiss
    @LocalState var member: RoomSeat
    @LocalState var position: Int
    private var adding: Bool { !desk.seats.contains { $0.id == member.id } }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                RoomSeal(index: position, size: 33)
                Text(adding ? "添加成员" : "调整成员").font(.title3.weight(.semibold))
                Spacer()
                if !adding && desk.seats.count > 2 {
                    Button("移除成员", role: .destructive) {
                        desk.seats.removeAll { $0.id == member.id }
                        dismiss()
                    }.buttonStyle(.plain).foregroundStyle(Color.statusDanger)
                }
            }
            Grid(alignment: .leading, horizontalSpacing: 14, verticalSpacing: 14) {
                GridRow {
                    Text("助手")
                    Picker("助手", selection: Binding(get: { member.agentID }, set: { member = desk.replacingAgent($0, in: member) })) {
                        if !desk.people.contains(where: { $0.id == member.agentID }) {
                            Text("请选择可用助手").tag(member.agentID)
                        }
                        ForEach(desk.people) { agent in Text(agent.name).tag(agent.id) }
                    }.labelsHidden()
                }
                GridRow {
                    Text("模型")
                    Picker("模型", selection: $member.model) {
                        if !desk.models.contains(where: { $0.id == member.model }) {
                            Text("请选择可用模型").tag(member.model)
                        }
                        ForEach(desk.models) { model in Text(model.sourcedName).tag(model.id) }
                    }.labelsHidden()
                }
                GridRow {
                    Text("顺序")
                    Picker("分工顺序", selection: $position) {
                        ForEach(0..<(desk.seats.count + (adding ? 1 : 0)), id: \.self) { i in
                            Text(desk.mode == .compare ? "第 \(i + 1) 席" : desk.mode.role(i)).tag(i)
                        }
                    }.labelsHidden()
                }
                if desk.mode != .compare {
                    GridRow(alignment: .top) {
                        Text("分工")
                        TextField("分工", text: $member.perspective, prompt: Text(desk.mode.role(position)), axis: .vertical)
                            .lineLimit(2...5).textFieldStyle(.roundedBorder)
                    }
                }
            }
            let overLimit = member.perspective.unicodeScalars.count > 160
            Text(overLimit ? "分工最多 160 字" : "仅用于本次讨论，不改变助手的默认设置。第一席负责按需综合。")
                .font(.callout).foregroundStyle(overLimit ? Color.statusDanger : .inkSecondary)
            HStack {
                Spacer()
                Button("取消") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(adding ? "添加" : "完成") {
                    desk.applySeat(member, at: position)
                    dismiss()
                }
                .keyboardShortcut(.defaultAction).disabled(overLimit || !desk.available(member))
            }
        }.padding(24).frame(width: 410)
    }

}

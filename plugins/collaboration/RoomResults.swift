import SwiftUI
import AppKit

/// 只并列同一轮的答案。匿名顺序在发起时确定，揭晓姓名后不交换位置。
struct RoomComparison: View {
    @EnvironmentObject private var desk: RoomController
    @LocalState private var selected = 0

    var body: some View {
        if let room = desk.room {
            let choices = room.rounds.indices.filter { room.rounds[$0].answers.count > 1 }
            let index = choices.contains(selected) ? selected : 0
            let turn = room.rounds[index]
            let positions = index == 0 && room.mode == .compare ? room.order : Array(turn.answers.indices)
            VStack(alignment: .leading, spacing: 16) {
                HStack(spacing: 12) {
                    if choices.count > 1 {
                        Picker("轮次", selection: $selected) {
                            ForEach(choices, id: \.self) { i in Text("第 \(i+1) 轮").tag(i) }
                        }.labelsHidden().frame(width: 105)
                    }
                    Text(turn.question).font(.system(size: 19, weight: .semibold))
                        .lineLimit(2).help(turn.question).textSelection(.enabled)
                    Spacer()
                    if room.mode == .compare && index == 0 && room.rounds.count == 1 {
                        Button {
                            desk.toggleAuthors()
                        } label: {
                            Label(room.anonymous ? "揭晓作者" : "隐藏作者", systemImage: room.anonymous ? "eye" : "eye.slash")
                        }
                    }
                    if !room.anonymous && !desk.busy { RoomSynthesize() }
                }
                if room.mode == .relay && index == 0 {
                    Text("接力审稿按交稿次序排列，每一稿都看过上一份内容。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                }
                GeometryReader { geo in
                    let width = positions.count == 2 ? (geo.size.width - 16) / 2 : max(345, (geo.size.width - 32) / 3)
                    ScrollView(.horizontal) {
                        HStack(alignment: .top, spacing: 15) {
                            ForEach(positions, id: \.self) { i in
                                ScrollView {
                                    RoomResponse(round: index, position: i, item: turn.answers[i], anonymous: room.anonymous)
                                        .padding(20)
                                }
                                .frame(width: width, height: geo.size.height - 14)
                                .background(Color.surface, in: RoundedRectangle(cornerRadius: 17))
                                .overlay(RoundedRectangle(cornerRadius: 17).stroke(Color.hairline))
                            }
                        }.padding(0.5)
                    }.id(turn.id)
                }
                if room.anonymous {
                    Text("作者和模型已隐藏，回答顺序已打乱。可以直接选段、写入共创稿，或揭晓后继续追问。")
                        .font(.callout).foregroundStyle(Color.inkSecondary)
                } else if positions.count > 3 {
                    Text("左右滚动查看其他成员的回答").font(.callout).foregroundStyle(Color.inkSecondary)
                }
            }.padding(24).background(Color.surfaceMuted)
        }
    }
}

struct RoomDocument: View {
    @EnvironmentObject private var desk: RoomController
    let close: () -> Void
    @LocalState private var undoWarning = false
    @LocalState private var returning = false
    @FocusState private var writing: Bool

    var body: some View {
        if let room = desk.room {
            VStack(alignment: .leading, spacing: 0) {
                HStack {
                    Label("共创稿", systemImage: "doc.text").font(.headline)
                    Text("\(room.draft.count) 字").font(.caption).foregroundStyle(Color.inkSecondary)
                    Spacer()
                    Button { undoWarning = true } label: { Image(systemName: "arrow.uturn.backward") }
                        .buttonStyle(ToolbarIconStyle()).disabled(room.versions.isEmpty)
                        .help("恢复上次采纳前的文稿").accessibilityLabel("撤回上次采纳")
                    Button(desk.preview ? "编辑" : "预览") { desk.preview.toggle() }.disabled(room.draft.isEmpty)
                    CopyButton(text: room.draft).disabled(room.draft.isEmpty)
                    Button { Task { await export(room) } } label: { Label("导出", systemImage: "square.and.arrow.up") }
                        .disabled(room.draft.isEmpty)
                }.padding(.horizontal, 26).frame(height: 53)
                Divider()
                Text(room.title).font(.system(size: 21, weight: .semibold)).lineLimit(2)
                    .padding(.horizontal, 32).padding(.top, 26)
                if desk.preview && !room.draft.isEmpty {
                    ScrollView {
                        MarkdownText(source: room.draft, showFooter: false).padding(32)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                } else {
                    TextEditor(text: Binding(get: { desk.room?.draft ?? "" }, set: { desk.edit($0) }))
                        .font(.system(size: 15)).lineSpacing(5).scrollContentBackground(.hidden)
                        .accessibilityLabel("编辑共创稿").focused($writing)
                        .overlay(alignment: .topLeading) {
                            if room.draft.isEmpty {
                                Text("直接写，或从右侧选取成员的回答。")
                                    .foregroundStyle(Color.inkSecondary).padding(.leading, 6).allowsHitTesting(false)
                            }
                        }.padding(.horizontal, 26).padding(.vertical, 20)
                }
                HStack {
                    Label("随会话保存，不自动发送", systemImage: "lock")
                        .font(.caption).foregroundStyle(Color.inkSecondary)
                    Spacer()
                    Button {
                        returning = true
                        Task {
                            if await desk.bringBack() { close() }
                            returning = false
                        }
                    } label: {
                        Label("带回会话", systemImage: "arrow.uturn.backward")
                    }
                    .buttonStyle(RoomPrimary())
                    .disabled(returning || room.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .help("追加到原会话草稿，保留已有输入，手动发送")
                }.padding(20)
            }
            .confirmationDialog("恢复上次采纳前的文稿？此后的手动编辑也将撤销。", isPresented: $undoWarning, titleVisibility: .visible) {
                Button("恢复上一版") { desk.undo() }
                Button("取消", role: .cancel) {}
            }
        }
    }

    private func export(_ room: RoomRecord) async {
        let panel = NSSavePanel()
        panel.title = "导出共创稿"
        let title = room.title.components(separatedBy: CharacterSet(charactersIn: "/:")).joined(separator: "-")
        panel.nameFieldStringValue = String(title.prefix(45)) + ".md"
        guard await panel.begin() == .OK, let url = panel.url else { return }
        do { try room.draft.write(to: url, atomically: true, encoding: .utf8) }
        catch { desk.issue = error.localizedDescription }
    }
}

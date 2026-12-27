import SwiftUI

/// 讨论只按用户发起的轮次分组。失败和中途收到的正文都留在原成员下面。
struct RoomDiscussion: View {
    @EnvironmentObject private var desk: RoomController

    var body: some View {
        if let room = desk.room {
            VStack(spacing: 0) {
                HStack {
                    if let i = desk.focusSeat {
                        Button {
                            desk.focusSeat = nil
                            desk.target = nil
                        } label: { Image(systemName: "chevron.backward") }.buttonStyle(ToolbarIconStyle())
                        Text(room.displayName(i)).lineLimit(1).font(.headline)
                    } else {
                        Text("讨论记录").font(.headline)
                    }
                    Spacer()
                    if room.anonymous {
                        Button("揭晓作者") { desk.toggleAuthors() }
                    } else if room.succeeded && !desk.busy {
                        RoomSynthesize()
                    }
                }.padding(.horizontal, 20).frame(height: 53)
                Divider()
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(alignment: .leading, spacing: 20) {
                            ForEach(Array(room.rounds.enumerated()), id: \.element.id) { r, turn in
                                let indices = ordered(turn, in: room).filter { desk.focusSeat == nil || turn.answers[$0].seat == desk.focusSeat }
                                if !indices.isEmpty {
                                    HStack {
                                        VStack(alignment: .leading, spacing: 5) {
                                            Text(turn.step == .synthesis ? "邀请主持人综合" : r == 0 ? "我的议题" : "我的追问")
                                                .font(.caption).foregroundStyle(Color.inkSecondary)
                                            Text(verbatim: turn.question).lineSpacing(3).textSelection(.enabled)
                                                .fixedSize(horizontal: false, vertical: true)
                                        }
                                        Spacer(minLength: 0)
                                    }
                                    .padding(13).background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 12)).id(turn.id)
                                    ForEach(indices, id: \.self) { i in
                                        RoomResponse(round: r, position: i, item: turn.answers[i], anonymous: room.anonymous)
                                    }
                                }
                            }
                        }.padding(20)
                    }
                    .id(desk.focusSeat)
                    .onChange(of: room.rounds.last?.id) { _, id in
                        if let id { proxy.scrollTo(id, anchor: .top) }
                    }
                }
                Divider()
                compose(room)
            }
        }
    }

    private func ordered(_ round: RoomRound, in room: RoomRecord) -> [Int] {
        if room.mode == .compare && round.step == .opening { return room.order }
        return Array(round.answers.indices)
    }

    @ViewBuilder private func compose(_ room: RoomRecord) -> some View {
        if room.anonymous {
            Label("揭晓作者后可以继续追问", systemImage: "eye.slash")
                .font(.callout).foregroundStyle(Color.inkSecondary).padding(20)
        } else {
            guidedInput(room)
        }
    }

    private func guidedInput(_ room: RoomRecord) -> some View {
        VStack(spacing: 9) {
            TextField("继续追问…", text: $desk.followUp, axis: .vertical)
                .textFieldStyle(.plain).lineLimit(2...5).font(.system(size: 14))
                .accessibilityLabel("继续追问")
            HStack {
                Menu {
                    Button("全体成员") { desk.target = nil; desk.focusSeat = nil }
                    Divider()
                    ForEach(room.members.indices, id: \.self) { i in
                        Button("\(room.members[i].name) · \(room.members[i].role(room.mode,i))") {
                            desk.target = i
                            desk.focusSeat = i
                        }
                    }
                } label: {
                    Label(desk.target.map { room.members[$0].name } ?? "全体成员", systemImage: "at")
                        .lineLimit(1)
                }
                .menuStyle(.borderlessButton).fixedSize(horizontal: false, vertical: true).frame(maxWidth: 135)
                Spacer()
                if desk.followUp.unicodeScalars.count > 8000 {
                    Text("最多 8000 字").font(.caption).foregroundStyle(Color.statusDanger)
                } else if desk.busy {
                    Text("本轮结束后可追问").font(.caption).foregroundStyle(Color.inkSecondary)
                } else {
                    Text("\(desk.target == nil ? room.members.count : 1) 次请求").font(.caption).foregroundStyle(Color.inkSecondary)
                }
                Button { desk.ask() } label: {
                    Image(systemName: "arrow.up").font(.system(size: 14, weight: .bold))
                        .foregroundStyle(.white).frame(width: 29, height: 29).background(Color.clay, in: Circle())
                }
                .buttonStyle(.plain).disabled(!room.succeeded || !canSend)
                .opacity(canSend && room.succeeded ? 1 : 0.38)
                .keyboardShortcut(.return, modifiers: .command)
                .accessibilityLabel("发送追问").help("发送追问并附上本室最近的讨论")
            }
        }
        .padding(12).background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 13))
        .overlay(RoundedRectangle(cornerRadius: 13).stroke(Color.hairline)).padding(16)
    }
    private var canSend: Bool {
        !desk.busy && desk.ready && !desk.followUp.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && desk.followUp.unicodeScalars.count <= 8000
    }
}

struct RoomSynthesize: View {
    @EnvironmentObject private var desk: RoomController
    var body: some View {
        Button { desk.ask(synthesize: true) } label: {
            Label("综合成稿", systemImage: "text.badge.checkmark")
        }
        .help("将本室已完成的讨论交给首席成员 \(desk.room?.members.first?.name ?? "")，额外发起 1 次请求")
        .disabled(!desk.ready || desk.busy || desk.room?.succeeded != true)
    }
}

struct RoomResponse: View {
    @EnvironmentObject private var desk: RoomController
    let round: Int, position: Int, item: RoomAnswer, anonymous: Bool
    @LocalState private var picking = false

    var body: some View {
        MarkdownContent(source: item.text, streaming: item.state.busy) { reply in
            response(reply)
        }
    }

    @ViewBuilder private func response(_ reply: MarkdownBody) -> some View {
        if let room = desk.room {
            let person = room.members[item.seat]
            let code = room.letter(item.seat)
            VStack(alignment: .leading, spacing: 11) {
                HStack(spacing: 9) {
                    if anonymous {
                        Text(code).font(.system(size: 15, weight: .semibold, design: .rounded))
                            .foregroundStyle(Color.clay).frame(width: 33, height: 33)
                            .background(Color.claySoft, in: Circle())
                    } else {
                        RoomSeal(index: item.seat, size: 34)
                    }
                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 7) {
                            Text(anonymous ? "方案 \(code)" : (room.mode == .compare && round == 0 ? "\(code) · " : "") + person.name)
                                .font(.system(size: 14, weight: .semibold)).lineLimit(1)
                            if !anonymous {
                                Text(room.rounds[round].step == .synthesis ? "主持人综合" : person.role(room.mode, item.seat))
                                    .font(.caption).foregroundStyle(Color.inkSecondary).lineLimit(1)
                            }
                        }
                        if !anonymous {
                            Text(person.modelName).font(.caption).lineLimit(1).truncationMode(.middle)
                                .foregroundStyle(Color.inkSecondary).help(person.modelName)
                        }
                    }
                    Spacer(minLength: 0)
                    if item.state.busy {
                        ProgressView().controlSize(.small)
                    }
                    if item.state != .done || anonymous {
                        Text(item.state.label).font(.caption).foregroundStyle(item.state.tint)
                    } else if let count = item.tokens {
                        Text("\(item.estimated == true ? "约 " : "")\(count) tokens").font(.caption2)
                            .foregroundStyle(Color.inkSecondary)
                    }
                }
                if room.mode == .relay, round == 0, position > 0, item.state == .done,
                   room.rounds[0].answers[position - 1].state == .done {
                    RoomRevisionView(before: room.rounds[0].answers[position - 1].text, reply: reply)
                } else if !item.text.isEmpty {
                    reply
                }
                if let failure = item.failure {
                    Text(anonymous ? "本次请求失败，揭晓作者后可查看原因。" : failure)
                        .foregroundStyle(Color.statusDanger).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if !item.previous.isEmpty && !anonymous {
                    DisclosureGroup("之前的尝试 · \(item.previous.count)") {
                        ForEach(item.previous.indices, id: \.self) { i in
                            MarkdownText(source: item.previous[i])
                                .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 4)
                        }
                    }.font(.callout).foregroundStyle(Color.inkSecondary)
                }
                if !item.state.busy {
                    HStack(spacing: 12) {
                        if !reply.blocks.isEmpty { CopyButton(text: reply.plainText) }
                        if item.state == .done {
                            if !anonymous {
                                Button("追问") { desk.target = item.seat; desk.focusSeat = item.seat; desk.page = .editor }
                                    .help("单独追问这位成员")
                            }
                            Spacer()
                            if paragraphs.count > 1 {
                                Button("选段") { picking = true }
                                    .popover(isPresented: $picking) { paragraphPicker }
                            }
                            Button {
                                desk.adopt(item.text)
                            } label: {
                                Label(room.draft.isEmpty ? "写入共创稿" : "追加到稿末", systemImage: "plus")
                            }.foregroundStyle(Color.clay)
                        } else if item.state == .failed || item.state == .stopped {
                            Spacer()
                            if room.mode != .relay || round != 0 || position == 0 || room.rounds[0].answers[position-1].state == .done {
                                Button(room.mode == .relay && round == 0 ? "从这里继续" : "单独重试") {
                                    desk.retry(round: round, answer: position)
                                }.foregroundStyle(Color.clay).disabled(desk.busy || !desk.ready)
                            }
                        }
                    }.font(.callout).foregroundStyle(Color.inkSecondary).buttonStyle(.plain)
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var paragraphs: [String] {
        item.text.components(separatedBy: "\n\n").map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }
    private var paragraphPicker: some View {
        VStack(alignment: .leading, spacing: 12) {
            Text("选择要写入共创稿的段落").font(.headline)
            ScrollView {
                LazyVStack(spacing: 13) {
                    ForEach(Array(paragraphs.enumerated()), id: \.offset) { _, paragraph in
                        Button {
                            picking = false
                            desk.adopt(paragraph)
                        } label: {
                            HStack(alignment: .top) {
                                MarkdownContent(source: paragraph) { excerpt in
                                    Text(verbatim: excerpt.plainText).lineLimit(6).multilineTextAlignment(.leading)
                                        .frame(maxWidth: .infinity, alignment: .leading)
                                }
                                Image(systemName: "plus.circle").foregroundStyle(Color.clay)
                            }.padding(12).background(Color.surfaceMuted, in: RoundedRectangle(cornerRadius: 10))
                        }.buttonStyle(.plain)
                    }
                }
            }
        }.padding(18).frame(width: 390, height: 350)
    }
}

/// 两稿都按可见文字比较，整条复制取本稿。采纳仍使用带排版的内容。
private struct RoomRevisionView: View {
    let before: String
    let reply: MarkdownBody
    @LocalState private var changes: AttributedString?

    var body: some View {
        MarkdownContent(source: before) { previous in
            comparison(previous.plainText, reply.plainText)
        }
    }

    @ViewBuilder private func comparison(_ before: String, _ after: String) -> some View {
        HStack(spacing: 10) {
            Button(changes == nil ? "对比上一稿" : "查看本稿") {
                changes = changes == nil ? annotated(before, after) : nil
            }.buttonStyle(.plain).foregroundStyle(Color.clay)
                .disabled(before.isEmpty || after.isEmpty)
            if changes != nil {
                if before == after {
                    Text("两稿文字相同").foregroundStyle(Color.inkSecondary)
                } else {
                    Text("删除").strikethrough().foregroundStyle(Color.statusDanger)
                    Text("新增").underline().foregroundStyle(Color.statusSuccess)
                }
            }
        }.font(.callout)
        if let changes {
            Text(changes).textSelection(.enabled).lineSpacing(4).fixedSize(horizontal: false, vertical: true)
        } else {
            reply
        }
    }

    private func annotated(_ before: String, _ after: String) -> AttributedString {
        var output = AttributedString()
        for span in RoomRevision.changes(from: before, to: after) {
            var text = AttributedString(span.text)
            switch span.kind {
            case .removed:
                text.strikethroughStyle = .single
                text.foregroundColor = Color.statusDanger
            case .added:
                text.underlineStyle = .single
                text.foregroundColor = Color.statusSuccess
            case .kept: break
            }
            output.append(text)
        }
        return output
    }
}

import SwiftUI

struct RoomDiscussion: View {
    @EnvironmentObject private var desk: RoomController

    var body: some View {
        if let room = desk.room {
            VStack(spacing: 0) {
                RoomTranscript(reading: $desk.reading) {
                    let summary = room.lastSummary ?? 0
                    ForEach(Array(room.rounds.enumerated()), id: \.element.id) { r, turn in
                        round(room, r, turn, summarized: r < summary)
                    }
                }
                if room.anonymous {
                    Button("揭晓作者") { desk.toggleAuthors() }.padding(16)
                } else {
                    RoomComposer(reply: $desk.reply, seats: room.members.indices.map { i in
                        "\(i + 1) · \(room.members[i].name) · \(room.members[i].role(room.mode, i))"
                    }, placeholder: "继续追问…", enabled: room.succeeded && !desk.busy && desk.ready,
                       send: { desk.ask() }) {
                        if desk.busy {
                            Text("本轮结束后可追问").font(.caption).foregroundStyle(Color.inkSecondary)
                        } else if room.succeeded {
                            Text(room.freeDiscussion == true && desk.reply.target == nil
                                 ? "按 @ 接话 · 自动综合" : "追问 \(desk.reply.target == nil ? room.members.count : 1) 人")
                                .font(.caption).foregroundStyle(Color.inkSecondary)
                            RoomSynthesize().buttonStyle(.plain).foregroundStyle(Color.clay).font(.callout)
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder private func round(_ room: RoomRecord, _ r: Int, _ turn: RoomRound, summarized: Bool) -> some View {
        let positions = room.positions(r)
        let isOpen = desk.reading.isOpen(turn.id, canFold: turn.canFold, summarized: summarized)
        if turn.step == .opening || turn.step == .followUp {
            RoomQuestion(text: turn.question).id(turn.id)
        }
        if let reason = turn.reason, turn.step == .synthesis {
            Label(reason + " · 主持人综合", systemImage: "arrow.triangle.merge")
                .font(.callout).foregroundStyle(Color.inkSecondary)
        }
        if positions.count > 1 || turn.step == .exchange {
            let done = turn.answers.filter { $0.state == .done }.count
            let count = turn.answers.filter { $0.passed != true }.count
            let title = turn.step == .exchange
                ? RoomContinuation.status(wave: room.wave(at: r), done: done, total: positions.count,
                                          responder: positions.count == 1 ? room.displayName(turn.answers[positions[0]].seat) : nil)
                : (turn.complete ? "\(count) 份发言" : "已完成 \(done) / \(positions.count)")
            RoomRoundBar(seats: positions.map { turn.answers[$0].seat }, anonymous: room.anonymous,
                         title: title, opened: isOpen, toggle: turn.canFold ? {
                desk.reading.expanded[turn.id] = !isOpen
            } : nil, compare: positions.count > 1 ? { desk.compare(r) } : nil)
        }
        if isOpen {
            ForEach(positions, id: \.self) { i in
                let answer = turn.answers[i]
                RoomResponse(room: room, round: r, position: i)
                    .roomHighlight(desk.reading.highlight == answer.id)
                    .id(answer.id)
            }
        }
    }
}

/// 已发起的讨论固定成员和分工。查看流程只跳转到发言，不暗改追问收件人。
struct RoomDetails: View {
    @EnvironmentObject private var desk: RoomController
    @LocalState private var hovered: Int?
    let room: RoomRecord
    var body: some View {
        RoomPanelButton(title: "流程", symbol: "point.3.connected.trianglepath.dotted") { dismiss in
            RoomFlow(hovered: $hovered) { seat in
                dismiss()
                desk.showAnswer(round: 0, seat: seat)
            }
            if room.rounds.count > 1 {
                ForEach(1..<room.rounds.count, id: \.self) { index in
                    let turn = room.rounds[index]
                    if turn.step == .exchange {
                        Text(turn.question).font(.callout.weight(.medium))
                        ForEach(turn.answers) { answer in
                            Button {
                                dismiss()
                                desk.showAnswer(round: index, seat: answer.seat)
                            } label: {
                                HStack(spacing: 8) {
                                    Text(room.displayName(answer.seat)).lineLimit(1)
                                    ExchangeLabel(seat: answer.seat, target: answer.addressedTo, names: room.members.map(\.name))
                                    Spacer()
                                    Text(answer.passed == true ? "无补充" : answer.state.label)
                                        .font(.caption).foregroundStyle(Color.inkSecondary)
                                }
                            }.buttonStyle(RailButton())
                        }
                    } else {
                        laterRound(turn, index: index, dismiss: dismiss)
                    }
                }
            }
        }
        people
    }

    private func laterRound(_ turn: RoomRound, index: Int, dismiss: @escaping () -> Void) -> some View {
        Button {
            dismiss()
            if let first = turn.answers.first { desk.showAnswer(round: index, seat: first.seat) }
        } label: {
            HStack(spacing: 8) {
                Image(systemName: turn.step == .synthesis ? "arrow.triangle.merge" : "bubble.left")
                Text(turn.step == .synthesis ? "主持人综合" : turn.question).lineLimit(1)
                Spacer()
                Text("\(turn.answers.filter { $0.state == .done }.count) / \(turn.answers.count)")
                    .foregroundStyle(Color.inkSecondary)
            }
        }.buttonStyle(RailButton())
    }

    private var people: some View {
        RoomPanelButton(title: "成员与分工", symbol: "slider.horizontal.3", iconOnly: true) { dismiss in
            Text("\(room.mode.title) · \(room.members.count) 位成员").font(.callout).foregroundStyle(Color.inkSecondary)
            ForEach(room.order, id: \.self) { i in
                let member = room.members[i]
                Button {
                    dismiss()
                    desk.showAnswer(round: 0, seat: i)
                } label: {
                    RoomMemberLine(seat: i, name: room.displayName(i), role: room.anonymous ? "" : member.role(room.mode, i),
                                   model: room.anonymous ? "" : member.modelName,
                                   mask: room.anonymous ? room.letter(i) : nil)
                }.buttonStyle(RailButton())
            }
            if !room.context.isEmpty { RoomQuotes(fixed: room.context) }
        }
    }
}

struct RoomSynthesize: View {
    @EnvironmentObject private var desk: RoomController
    var body: some View {
        Button { desk.ask(synthesize: true) } label: {
            Label(desk.room?.rounds.last?.step == .synthesis ? "重新综合" : "综合成稿", systemImage: "text.badge.checkmark")
        }
        .help("将本室已完成的讨论交给首席成员 \(desk.room?.members.first?.name ?? "")，额外发起 1 次请求")
        .disabled(!desk.ready || desk.busy || desk.room?.succeeded != true)
    }
}

struct RoomResponse: View {
    @EnvironmentObject private var desk: RoomController
    // 切换历史时，旧视图的 Markdown 解析可能比新记录更晚结束。轮次和席位始终取自同一份记录。
    let room: RoomRecord
    let round, position: Int
    private var item: RoomAnswer { room.rounds[round].answers[position] }
    private var anonymous: Bool { room.anonymous }
    @LocalState private var picking = false

    private func toggleAnswer() {
        desk.reading.foldedAnswers.formSymmetricDifference([item.id])
    }

    var body: some View {
        MarkdownContent(source: item.text, streaming: item.state.busy) { reply in
            response(reply)
        }
    }

    @ViewBuilder private func response(_ reply: MarkdownBody) -> some View {
        if desk.room?.id == room.id && desk.room?.anonymous == anonymous {
            let person = room.members[item.seat]
            let code = room.letter(item.seat)
            let canFold = desk.page == .conversation && (item.state == .done || item.state == .running)
                && !item.text.isEmpty && item.passed != true && item.failure == nil
            let folded = canFold && desk.reading.foldedAnswers.contains(item.id)
            VStack(alignment: .leading, spacing: folded ? 5 : 11) {
                RoomAnswerHeader(folded: folded, toggle: canFold ? toggleAnswer : nil) {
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
                        ProgressView().controlSize(.small).accessibilityHidden(true)
                    }
                    if item.state != .done || anonymous {
                        Text(item.state.label).font(.caption).foregroundStyle(item.state.tint)
                    } else if let count = item.tokens {
                        Text("\(item.estimated == true ? "约 " : "")\(count) tokens").font(.caption2)
                            .foregroundStyle(Color.inkSecondary)
                    }
                }
                if room.rounds[round].step == .exchange || item.addressedTo != nil {
                    ExchangeLabel(seat: item.seat, target: item.addressedTo, names: room.members.map(\.name))
                }
                if folded {
                    RoomAnswerPreview(reply: reply, expand: toggleAnswer)
                        .padding(.leading, 43)
                } else if item.passed == true {
                    Text("本轮没有补充").font(.callout).foregroundStyle(Color.inkSecondary)
                } else if room.mode == .relay, round == 0, position > 0, item.state == .done,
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
                if !folded && !item.previous.isEmpty && !anonymous {
                    DisclosureGroup("之前的尝试 · \(item.previous.count)") {
                        ForEach(item.previous.indices, id: \.self) { i in
                            MarkdownText(source: item.previous[i])
                                .frame(maxWidth: .infinity, alignment: .leading).padding(.vertical, 4)
                        }
                    }.font(.callout).foregroundStyle(Color.inkSecondary)
                }
                if !folded && !item.state.busy && item.passed != true {
                    HStack(spacing: 12) {
                        if !reply.blocks.isEmpty { CopyButton(text: reply.plainText) }
                        if item.state == .done {
                            if !anonymous {
                                Button("引用") {
                                    desk.reply.cite(reply.plainText)
                                    desk.page = .conversation
                                }.disabled(reply.blocks.isEmpty)
                                Button(room.rounds[round].step == .synthesis ? "追问主持人" : "追问") {
                                    desk.reply.address(item.seat)
                                    desk.page = .conversation
                                }.help("单独追问这位成员")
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

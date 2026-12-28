import Foundation
import Combine

enum RoomPage: String, CaseIterable { case conversation = "对话", compare = "对照", draft = "共创稿" }
struct RoomCapabilities: Decodable { let plugins: [String] }

/// 仅使用发起窗口的管道。控制器固定在一条会话上，切换窗口或会话不会改变运行中的请求。
@MainActor
final class RoomController: ObservableObject {
    let store: Workspace
    private var api: API { store.api }
    private var job: Task<Void, Never>?
    private var saveTask: Task<Void, Never>?
    private var writing: Task<Bool, Never>?
    private var revision = 0, change = 0, saved = 0
    private var lastSaved = ContinuousClock.now
    private var prepared = false
    private var continuation: RoomContinuation?
    @Published private(set) var chat: Chat?
    @Published private(set) var connecting = false
    @Published private(set) var starting = false
    @Published private(set) var switching = false
    @Published private(set) var saveFailed = false
    @Published var ready = false
    @Published var issue: String?
    @Published var area: RoomArea = .text
    @Published var mode: RoomMode = .discuss
    @Published var freeDiscussion = false
    @Published var question = ""
    @Published var people: [Agent] = []
    @Published var models: [ModelChoice] = []
    @Published var seats: [RoomSeat] = []
    @Published var room: RoomRecord? { didSet { change += 1 } }
    @Published var history: [RoomEntry] = []
    @Published var excerpts: [RoomExcerpt] = []
    @Published var selected: Set<String> = []
    @Published var page: RoomPage = .conversation
    @Published var reading = RoomReading<UUID>()
    @Published var reply = RoomReply()
    @Published var busy = false
    @Published var stopping = false
    @Published var preview = false
    @Published var historyOpen = false

    init(store: Workspace) {
        self.store = store
        chat = store.active
    }

    var current: Bool {
        store.active?.id == chat?.id && store.active?.archived != true && !store.managingData
    }
    var sessionTitle: String {
        let title = (current ? store.active : chat)?.title.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return title.isEmpty ? "新会话" : title
    }
    var snippets: [RoomExcerpt] { excerpts.filter { selected.contains($0.id) } }
    private func path(_ id: Int) -> String { "plugins/collaboration/sessions/\(id)" }

    func connect() async {
        guard !connecting && !busy else { return }
        connecting = true
        defer { connecting = false }
        do {
            guard current else { throw Problem(error: "请切回原会话") }
            try await loadMembers(api)
            try await loadIndex()
            if !prepared && room == nil, let entry = history.first { try await restore(entry.id) }
            ready = true
            prepared = true
            issue = nil
        } catch {
            ready = false
            issue = error.localizedDescription
        }
    }

    private func loadMembers(_ client: API) async throws {
        let caps: RoomCapabilities = try await client.read("capabilities")
        guard caps.plugins.contains("collaboration") else { throw Problem(error: "此服务未启用协作室插件") }
        let list: Agents = try await client.read("agents")
        let catalog: ModelChoices = try await client.read("models")
        models = catalog.models.filter { !$0.id.hasPrefix("cli/") }
        people = list.agents
        #if DOGO_ROOM_PREVIEW
        // 体验版使用独立数据库，只在首次使用时配置第二位真实的本机助手。
        models = models.filter { $0.id.hasPrefix("omlx/") }
        if people.count == 1, let first = people.first, let model = models.first(where: { $0.id != first.model }) ?? models.first {
            let second: Agent = try await client.read("agents", "POST", [
                "name": "独立评审", "model": model.id,
                "instructions": "独立检验方案是否可行，优先指出有依据的取舍和遗漏。"
            ])
            people.append(second)
        }
        #endif
        if seats.isEmpty, let lead = people.first(where: { $0.id == (store.receiver?.id ?? chat?.default_agent_id ?? list.default_agent_id) }) ?? people.first {
            seats = [seat(for: lead)]
            if let chosen = store.selectedModel, models.contains(where: { $0.id == chosen }) { chooseModel(chosen, at: 0) }
            addSeat()
            #if DOGO_ROOM_PREVIEW
            // 上一次启动可能没有模型，或 oMLX 的模型目录已经变动。只调整本次席位。
            for i in seats.indices where !available(seats[i]) {
                if let model = models.first(where: { choice in !seats.contains { $0.model == choice.id } }) ?? models.first {
                    chooseModel(model.id, at: i)
                }
            }
            #endif
        }
        for i in seats.indices {
            if let person = people.first(where: { $0.id == seats[i].agentID }) {
                seats[i].name = person.name
                seats[i].modelName = label(for: seats[i].model)
            }
        }
    }

    private func loadIndex() async throws {
        guard let chat else { return }
        let index: RoomIndex = try await api.read(path(chat.id))
        history = index.rooms
        let existing = excerpts
        excerpts = index.context
        // 仅保留用户亲自勾选且仍和预览一致的正文。
        selected = selected.filter { id in
            guard let old = existing.first(where: { $0.id == id }) else { return false }
            return excerpts.contains(old)
        }
    }

    func label(for id: String) -> String { models.first { $0.id == id }?.sourcedName ?? id }
    private func seat(for agent: Agent) -> RoomSeat {
        RoomSeat(agentID: agent.id, name: agent.name, model: agent.model, modelName: label(for: agent.model))
    }
    func suggestedSeat() -> RoomSeat? {
        guard seats.count < 4 else { return nil }
        let used = Set(seats.map(\.agentID))
        let person = people.first { agent in
            !used.contains(agent.id) && models.contains { $0.id == agent.model }
        } ?? people.first { $0.id == seats.first?.agentID } ?? people.first
        return person.map(seat(for:))
    }
    func addSeat() {
        if let next = suggestedSeat() { seats.append(next) }
    }

    /// 一次性提交整席变更。调整顺序时，成员的模型、自定义分工和身份一起移动。
    func applySeat(_ member: RoomSeat, at position: Int) {
        guard room == nil, !starting, !switching, available(member),
              member.perspective.unicodeScalars.count <= 160 else { return }
        var updated = seats.filter { $0.id != member.id }
        guard (1...3).contains(updated.count), (0...updated.count).contains(position) else { return }
        var selected = member
        selected.modelName = label(for: member.model)
        updated.insert(selected, at: position)
        seats = updated
    }
    func replacingAgent(_ id: Int, in member: RoomSeat) -> RoomSeat {
        guard let agent = people.first(where: { $0.id == id }) else { return member }
        var updated = seat(for: agent)
        updated.id = member.id
        updated.perspective = member.perspective
        return updated
    }
    func chooseModel(_ model: String, at i: Int) {
        guard seats.indices.contains(i) else { return }
        seats[i].model = model
        seats[i].modelName = label(for: model)
    }
    func available(_ seat: RoomSeat) -> Bool {
        people.contains { $0.id == seat.agentID } && models.contains { $0.id == seat.model }
    }
    var canStart: Bool {
        ready && room == nil && !starting && !switching && current && !busy && !connecting && (2...4).contains(seats.count) && seats.allSatisfy(available)
            && seats.allSatisfy { $0.perspective.unicodeScalars.count <= 160 }
            && !question.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && question.unicodeScalars.count <= 8000
    }

    /// 一条讨论使用同一个修订号。多个成员同时完成时按快照顺序写回，避免丢失前一份答复。
    @discardableResult func persist() async -> Bool {
        guard let snapshot = room, change != saved else { return true }
        let version = change, earlier = writing
        let write = Task { @MainActor [self] in
            _ = await earlier?.value
            guard snapshot.id == room?.id else { return false }
            if version <= saved { return true }
            do {
                struct Receipt: Decodable { let revision: Int; let next: RoomContinuation? }
                let record = try JSONSerialization.jsonObject(with: JSONEncoder().encode(snapshot))
                let url = path(snapshot.conversationID) + "/rooms/" + snapshot.id.uuidString
                let next: Receipt = try await api.read(url, "PUT", ["revision": revision, "record": record])
                revision = next.revision
                continuation = next.next
                if saveFailed { issue = nil; saveFailed = false }
                saved = version
                lastSaved = .now
                history.removeAll { $0.id == snapshot.id }
                history.insert(.init(id: snapshot.id, title: snapshot.title,
                                     modified: Int64(Date().timeIntervalSince1970 * 1000)), at: 0)
                return true
            } catch {
                saveFailed = true
                issue = "未保存到原会话。\(error.localizedDescription)"
                return false
            }
        }
        writing = write
        return await write.value
    }

    private func saveSoon(delay: Int = 0) {
        saveTask?.cancel()
        saveTask = Task { [weak self] in
            if delay > 0 {
                do { try await Task.sleep(for: .milliseconds(delay)) } catch { return }
            }
            await self?.persist()
        }
    }

    func edit(_ text: String) {
        room?.draft = text
        saveSoon(delay: 300)
    }
    /// 只有在用户确认放弃未保存修改后才离开，服务端已有版本不受影响。
    func discardUnsaved() {
        guard saveFailed && !busy else { return }
        saveTask?.cancel()
        room = nil
        issue = nil
        saveFailed = false
    }
    func adopt(_ text: String) {
        room?.adopt(text)
        preview = false
        page = .draft
        saveSoon()
    }
    func undo() {
        guard let last = room?.versions.popLast() else { return }
        room?.draft = last
        saveSoon()
    }

    func open(_ id: UUID?) async {
        guard !busy && !switching && !starting && !connecting else { return }
        switching = true
        defer { switching = false }
        guard await persist() else { return }
        do {
            if let id { try await restore(id) }
            else {
                try await loadIndex()
                room = nil
                selected.removeAll()
                freeDiscussion = false
                revision = 0
                page = .conversation
            }
            reading = RoomReading()
            reply = RoomReply()
            continuation = nil
            preview = false
            historyOpen = false
            issue = nil
        } catch { issue = error.localizedDescription }
    }

    private func restore(_ id: UUID) async throws {
        guard let chat else { throw Problem(error: "请先选择会话") }
        var data: SavedRoom = try await api.read(path(chat.id) + "/rooms/" + id.uuidString)
        try data.record.validate()
        guard data.record.id == id, data.record.conversationID == chat.id else {
            throw Problem(error: "讨论所属会话不匹配")
        }
        data.record.interrupt()
        room = data.record
        revision = data.revision
        saved = change
        page = data.record.anonymous ? .compare : .conversation
    }

    func ensureProjectChat(title: String) async throws -> Chat {
        guard current, !starting, store.project != nil else { throw Problem(error: "请先选择项目") }
        if let chat { return chat }
        starting = true
        defer { starting = false }
        let created = try await store.beginConversation(title: String(title.prefix(40)))
        chat = created
        return created
    }

    func start() async {
        guard canStart else { return }
        starting = true
        defer { starting = false }
        let input = question.trimmingCharacters(in: .whitespacesAndNewlines)
        if chat == nil {
            do {
                chat = try await store.beginConversation(title: String(input.split(whereSeparator: \.isWhitespace).joined(separator: " ").prefix(40)))
            } catch { issue = error.localizedDescription; return }
        }
        guard current, let chat else { issue = "会话已切换，未发出请求"; return }
        room = RoomRecord(conversation: chat.id, context: snippets, question: input, mode: mode, members: seats,
                          freeDiscussion: freeDiscussion)
        revision = 0
        continuation = nil
        reading = RoomReading()
        reply = RoomReply()
        page = mode == .compare ? .compare : .conversation
        guard await persist() else { room = nil; return }
        question = ""
        execute(round: 0, positions: Array(seats.indices))
    }

    /// 明确点击后只追加到原窗口的输入草稿，保留用户已写内容、附件、模型与权限选择。
    func bringBack() async -> Bool {
        guard let item = room, !item.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              !switching, await persist() else { return false }
        guard current, store.active?.id == item.conversationID, !store.sending else {
            issue = "原会话已变化或正在发送，未改动输入框。"
            return false
        }
        let message = "【协作结论】\n" + item.draft
        let proposed = store.draft + (store.draft.isEmpty ? "" : "\n\n") + message
        guard proposed.utf8.count + store.draftFiles.reduce(0,{ $0 + $1.content.utf8.count }) <= 64 * 1024 else {
            issue = "超过会话输入限制，请精简文稿后带回或直接导出。"
            return false
        }
        store.draft = proposed
        store.persist()
        return true
    }

    func ask(synthesize: Bool = false) {
        guard !busy, ready, !switching, current, let item = room, item.succeeded, !item.anonymous else { return }
        guard synthesize || reply.valid else { return }
        let text = synthesize ? "请综合本室讨论，按最初议题的格式直接交付最终稿。" : reply.question
        let ids = synthesize ? [0] : reply.target.map { [$0] } ?? Array(item.members.indices)
        guard ids.allSatisfy(item.members.indices.contains) else { return }
        let answers = ids.map { RoomAnswer(seat: $0) }
        let next = RoomRound(step: synthesize ? .synthesis : .followUp, question: text, answers: answers)
        room?.rounds.append(next)
        if !synthesize { reply.sent() }
        reading.highlight = nil
        reading.destination = synthesize ? answers.first?.id : next.id
        page = .conversation
        execute(round: item.rounds.count, positions: Array(answers.indices))
    }

    func toggleAuthors() {
        guard let item = room, item.mode == .compare, item.rounds.count == 1 else { return }
        reading = RoomReading()
        reply.target = nil
        room?.anonymous.toggle()
        saveSoon()
    }

    func showAnswer(round: Int, seat: Int) {
        guard let room, room.rounds.indices.contains(round),
              let answer = room.rounds[round].answers.first(where: { $0.seat == seat }) else { return }
        reading.reveal(answer.id, group: room.rounds[round].id)
        page = .conversation
    }

    func compare(_ index: Int) {
        reading.comparison = index
        page = .compare
    }

    func retry(round r: Int, answer a: Int) {
        guard !busy, ready, !switching, current, let item = room, item.rounds.indices.contains(r) else { return }
        let current = item.rounds[r]
        guard current.answers.indices.contains(a), [.stopped, .failed].contains(current.answers[a].state) else { return }
        let relay = item.mode == .relay && r == 0
        if relay && a > 0 && current.answers[a-1].state != .done { return }
        let positions = relay ? Array(a..<current.answers.count) : [a]
        for i in positions {
            reading.foldedAnswers.remove(current.answers[i].id)
            room?.rounds[r].answers[i].prepareRetry()
        }
        // 重试后的新回复不在旧综合里。重试期间和完成后都保留原文。
        reading.expanded[current.id] = true
        execute(round: r, positions: positions)
    }

    func stop() {
        guard busy else { return }
        stopping = true
        job?.cancel()
    }

    /// 每轮完成后先保存，再按服务端回执唤醒指定席位。失败或停止后不再自动增加请求。
    private func execute(round r: Int, positions: [Int]) {
        busy = true
        stopping = false
        let serial = room?.mode == .relay && r == 0
        job = Task {
            defer {
                busy = false
                stopping = false
                job = nil
            }
            var index = r
            var batch = positions
            while true {
                guard await persist() else { room?.interrupt(); return }
                let turn = index
                if serial {
                    for i in batch {
                        guard !Task.isCancelled, await respond(turn, i),
                              room?.rounds[turn].answers[i].state == .done else { break }
                    }
                } else {
                    await withTaskGroup(of: Void.self) { group in
                        for i in batch { group.addTask { _ = await self.respond(turn, i) } }
                    }
                }
                room?.interrupt()
                guard await persist(), !Task.isCancelled, !stopping, let item = room,
                      index == item.rounds.count - 1, let decision = continuation,
                      let next = item.nextRound(decision) else { return }
                continuation = nil
                room?.rounds.append(next)
                index += 1
                batch = Array(next.answers.indices)
            }
        }
    }

    private struct Reply: Decodable {
        struct Usage: Decodable { let tokens: Int, estimated: Bool }
        let state: String, text: String
        var reason: String?, usage: Usage?
        var addressedTo: Int?, passed: Bool?
    }

    private func respond(_ r: Int, _ i: Int) async -> Bool {
        guard !Task.isCancelled, let data = room else { return false }
        let token = UUID().uuidString, client = api
        let base = path(data.conversationID), url = base + "/turns/" + token
        var submitted = false
        room?.rounds[r].answers[i].state = .running
        do {
            let body: [String: Any] = ["id": token, "round": r, "answer": i]
            // 先确认本地受理结果。停止与受理交错时仍能按唯一编号撤销已启动的席位任务。
            try Task.checkCancellation()
            _ = try await Task {
                try await client.request(base + "/rooms/" + data.id.uuidString + "/turns", "POST", body)
            }.value
            submitted = true
            while true {
                try Task.checkCancellation()
                let reply: Reply = try await client.read(url)
                if reply.text != room?.rounds[r].answers[i].text {
                    room?.rounds[r].answers[i].text = reply.text
                    if reply.state == "running", lastSaved.duration(to: .now) >= .seconds(4) { await persist() }
                }
                if reply.state == "done" {
                    room?.rounds[r].answers[i].addressedTo = reply.addressedTo
                    room?.rounds[r].answers[i].passed = reply.passed
                    room?.rounds[r].answers[i].tokens = reply.usage?.tokens
                    room?.rounds[r].answers[i].estimated = reply.usage?.estimated
                    room?.rounds[r].answers[i].state = .done
                    break
                }
                guard reply.state == "running" else { throw Problem(error: reply.reason ?? "没有收到回复") }
                try await Task.sleep(for: .milliseconds(450))
            }
        } catch {
            if Task.isCancelled {
                room?.rounds[r].answers[i].state = .stopped
            } else {
                room?.rounds[r].answers[i].state = .failed
                room?.rounds[r].answers[i].failure = error.localizedDescription
            }
        }
        if submitted || Task.isCancelled {
            await Task { _ = try? await client.request(url, "DELETE") }.value
        }
        return await persist()
    }
}

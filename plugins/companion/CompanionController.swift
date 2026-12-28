import AppKit
import Combine

@MainActor final class CompanionController: ObservableObject {
    enum Page { case talk, memories, preferences, handoff }
    let store: Workspace
    let brain: CompanionBrain
    let audio = CompanionAudio()
    private let folder: URL
    private var writable = true
    @Published var book: CompanionBook {
        didSet {
            guard writable else { return }
            do { try book.save(at: folder) }
            catch { issue = "没有写入记忆本，请检查存储空间。" }
        }
    }
    @Published var page = Page.talk
    @Published var input = ""
    @Published var scene = CompanionScene()
    @Published var cue: CompanionScene.Cue?
    @Published var preview: String?
    @Published var handoff: CompanionHandoff?
    @Published var sending = false
    @Published var issue: String?
    @Published var partial = ""
    @Published var thinking: CompanionBrain.Purpose?
    @Published var models: [String] = []
    @Published var refreshing = false
    @Published var focus = UUID()
    @Published var sleeping = false
    @Published var unread = false
    @Published var editorText = ""
    @Published var editing: UUID?
    @Published var adding = false
    @Published var retryable = false
    private var interaction: Task<Void, Never>?
    private var operation = UUID()
    private var changed: AnyCancellable?
    private var pending: Task<Void, Never>?
    private var idle: Task<Void, Never>?
    private var foreground = true
    private var observed = false
    private var lastInput = Date.distantPast
    private var lastRequest: (String, CompanionBrain.Purpose, String?)?
    private var lastSpontaneousID: UUID?

    init(store: Workspace, brain: CompanionBrain = .init()) {
        self.store = store
        self.brain = brain
        folder = store.service.root.appendingPathComponent("Companion", isDirectory: true)
        do { book = try CompanionBook.load(at: folder) }
        catch {
            book = CompanionBook()
            writable = false
            issue = "原记忆本无法读取，已保留文件。本次聊天暂不写入磁盘。"
        }
        scene = .read(store)
        audio.recognized = { [weak self] words, send in
            guard let self, !book.collapsed, page == .talk, foreground else { self?.audio.stop(); return }
            if !input.isEmpty { input.append(" ") }
            input += words
            if send { submit() } else { focus = UUID() }
        }
    }

    var busy: Bool { thinking != nil || sending }
    var model: String { models.contains(book.model) ? book.model : models.first ?? "" }
    var hasPublicTurn: Bool { scene.phase == .failed || (scene.last != nil && scene.phase == .ready) }
    var canRecord: Bool { !busy && page == .talk && CompanionVoicePipe.available }
    var label: String {
        if audio.active { return audio.stage.label }
        if sending { return "正在交给助手" }
        if thinking == .reflect || thinking == .correction { return "在想刚才的事" }
        if thinking != nil { return "在想怎么回答" }
        if book.quiet { return "安静陪你" }
        if models.isEmpty && !refreshing { return "等本机模型连接" }
        return scene.subtitle
    }

    func connect() async {
        if changed == nil {
            changed = store.objectWillChange
                .throttle(for: .milliseconds(210), scheduler: RunLoop.main, latest: true)
                .sink { [weak self] in
                    Task { @MainActor in
                        guard let self else { return }
                        self.observe(.read(self.store))
                    }
                }
        }
        observe(.read(store))
        await refresh()
        scheduleIdle()
    }

    func refresh() async {
        guard !refreshing else { return }
        refreshing = true
        defer { refreshing = false }
        do {
            let result = try await brain.models()
            guard !Task.isCancelled else { return }
            models = result
        } catch { if !Task.isCancelled { models = [] } }
    }

    func setForeground(_ value: Bool) {
        foreground = value
        if value { scheduleIdle() }
        else {
            if audio.stage != .asking { audio.stop() }
            idle?.cancel()
            pending?.cancel()
            if thinking == .curiosity { cancel() }
        }
    }

    func disconnect() {
        changed?.cancel()
        changed = nil
        pending?.cancel()
        idle?.cancel()
        cancel()
    }

    func toggle() {
        guard !sending else { return }
        book.collapsed.toggle()
        if book.collapsed {
            audio.stop()
            idle?.cancel()
            if thinking == .curiosity { cancel() }
        } else {
            unread = false
            sleeping = false
            scheduleIdle()
            if page == .talk { focus = UUID() }
        }
    }

    func show(_ newPage: Page) {
        guard !sending else { return }
        audio.stop()
        if thinking == .curiosity { cancel() }
        if newPage != .handoff { handoff = nil }
        page = newPage
        if page == .talk { focus = UUID() }
        scheduleIdle()
    }

    func observe(_ next: CompanionScene) {
        let old = scene
        guard old != next || !observed else { return }
        scene = next
        let moved = old.chat != next.chat || old.project != next.project
        if moved || old.last != next.last || old.failure != next.failure || old.run != next.run {
            preview = nil
            cue = nil
            pending?.cancel()
        }
        guard observed else { observed = next.phase != .away; return }
        guard let proposal = next.proposal(after: old, frequency: book.frequency), foreground else { return }
        pending?.cancel()
        pending = Task { [weak self] in
            do { try await Task.sleep(for: .milliseconds(1050)) } catch { return }
            guard let self, scene == next, canInitiate, page == .talk else { return }
            let cooldown: TimeInterval = next.phase == .failed || next.phase == .approval ? 20 : 90
            guard Date().timeIntervalSince(book.lastInitiative ?? .distantPast) >= cooldown else { return }
            cue = proposal
            sleeping = false
            book.lastInitiative = Date()
        }
    }

    private var canInitiate: Bool {
        foreground && !book.quiet && !busy && !audio.active && !audio.continuous &&
            input.isEmpty && store.input.text.isEmpty && !store.sending && !store.managingData &&
            Date().timeIntervalSince(lastInput) > 4
    }

    func typed() {
        sleeping = false
        lastInput = Date()
        if thinking == .curiosity { cancel() }
        scheduleIdle()
    }

    func setQuiet(_ frequency: CompanionFrequency) {
        book.frequency = frequency
        book.snoozeUntil = nil
        cue = nil
        pending?.cancel()
        if thinking == .curiosity { cancel() }
        scheduleIdle()
    }

    func snooze() {
        book.snoozeUntil = Date().addingTimeInterval(3600)
        cue = nil
        pending?.cancel()
        if thinking == .curiosity { cancel() }
    }

    /// 每一轮安静下来后最多主动接话一次。主会话工作中、用户输入中、离开前台时都不抢模型。
    private func scheduleIdle() {
        idle?.cancel()
        idle = Task { [weak self] in
            do { try await Task.sleep(for: .seconds(75)) } catch { return }
            guard let self, !busy, !audio.active, input.isEmpty else { return }
            sleeping = true
            guard canInitiate, cue == nil, !book.collapsed, page == .talk, book.frequency == .normal,
                  store.tasks.isEmpty, scene.phase == .ready, !model.isEmpty,
                  let last = book.lines.last, last.kind == .answer, last.id != lastSpontaneousID,
                  !last.text.hasSuffix("？"), !last.text.hasSuffix("?"), last.shareLabel == nil,
                  Date().timeIntervalSince(book.lastInitiative ?? .distantPast) >= 600,
                  Date().timeIntervalSince(last.time) < 600 else { return }
            lastSpontaneousID = last.id
            start("想接着问我什么？", purpose: .curiosity, record: false)
        }
    }

    func acceptCue() {
        guard let value = cue else { return }
        if book.collapsed { toggle() }
        cue = nil
        switch value.action {
        case .review: review()
        case .reflect: reflect()
        case .plan, .discuss:
            book.append(CompanionLine(kind: .invitation, text: value.text))
            focus = UUID()
        case .see: break
        }
    }

    func review() {
        guard let history = store.history, history.conversation.id == store.active?.id,
              let value = CompanionScene.excerpt(history), hasPublicTurn else {
            issue = "等主会话这一轮结束，就能一起看了。"; return
        }
        cue = nil
        preview = value
        focus = UUID()
    }

    func reflect() {
        guard !busy else { return }
        guard !book.context.isEmpty else {
            start("你希望先了解我什么？", purpose: .curiosity, record: false)
            return
        }
        start("回想一下刚才的交流，你哪里没接住我的意思？下次能怎么做？", purpose: .reflect)
    }

    func submit() {
        guard !busy, !audio.active || audio.playing else { return }
        var value = input.trimmingCharacters(in: .whitespacesAndNewlines)
        if value.isEmpty && preview != nil { value = "帮我看看这一轮，哪一点最值得跟进？" }
        guard !value.isEmpty else { return }
        guard value.count <= 4000 else { issue = "这次先聊 4000 个字以内的内容吧。"; return }
        if audio.playing { audio.stop() }
        sleeping = false
        let shared = preview
        if shared != nil && scene != .read(store) { preview = nil; issue = "会话刚刚变了，请重新选择这一轮。"; return }
        issue = nil
        retryable = false
        cue = nil
        preview = nil
        if let note = CompanionBook.explicitNote(value), shared == nil {
            do { try book.remember(note) }
            catch { issue = error.localizedDescription; return }
            input = ""
            book.append(.init(kind: .user, text: value))
            respond(.init(kind: .receipt, text: "记住啦。以后你想改，点上面的记忆本就能找到。"))
            return
        }
        if shared == nil, let job = Self.requestedTask(value), !audio.continuous {
            prepareTask(job)
            return
        }
        input = ""
        let correction = ["你误会", "不是这个意思", "你说错", "你理解错", "我说的是", "不对，", "不对啊", "我不是让你"]
            .contains { value.contains($0) }
        start(value, purpose: shared != nil ? .review : correction ? .correction : .chat, share: shared)
    }

    static func requestedTask(_ value: String) -> String? {
        for tag in ["交给agent", "交给 agent", "让agent", "让 agent", "交给助手", "让助手", "请助手"] {
            if value.lowercased().hasPrefix(tag) {
                return String(value.dropFirst(tag.count)).trimmingCharacters(in: CharacterSet(charactersIn: " ：:，,"))
            }
        }
        return nil
    }

    func retry() {
        guard let (question, purpose, share) = lastRequest, !busy else { return }
        if share != nil { issue = "请重新点「看这一轮」，核对后再分享。"; retryable = false; return }
        start(question, purpose: purpose, record: false)
    }

    private func start(_ question: String, purpose: CompanionBrain.Purpose, share: String? = nil, record: Bool = true) {
        guard !busy else { return }
        if audio.playing { audio.stop() }
        let key = UUID()
        operation = key
        idle?.cancel()
        partial = ""
        issue = nil
        retryable = false
        thinking = purpose
        sleeping = false
        var context = book.context
        if !record && context.last?["role"] == "user" && context.last?["content"] == question { context.removeLast() }
        let material = "DogO 状态：" + scene.subtitle + (share.map { "\n用户本次分享：\n" + $0 } ?? "")
        let tag = share == nil ? nil : "本轮摘录"
        if record { book.append(.init(kind: .user, text: question, shareLabel: tag)) }
        lastRequest = (question, purpose, share == nil ? nil : "")
        let memory = book.relevant(to: question)
        interaction = Task { [weak self] in
            guard let self else { return }
            do {
                if model.isEmpty { await refresh() }
                try Task.checkCancellation()
                let answer = try await brain.complete(model: model, purpose: purpose, context: material,
                                                      memory: memory, history: context, question: question) { [weak self] value in
                    if self?.operation == key { self?.partial = value }
                }
                guard operation == key, !Task.isCancelled else { return }
                thinking = nil
                partial = ""
                lastRequest = nil
                var line = CompanionLine(kind: .answer, text: answer, shareLabel: tag)
                if purpose == .correction || purpose == .reflect {
                    let result = CompanionBrain.reflection(answer)
                    line = CompanionLine(kind: .thought, text: result.reply)
                    if let note = result.note, (3...120).contains(note.count), !CompanionBook.looksPrivate(note) {
                        line.note = note
                    }
                } else if purpose == .curiosity {
                    line = CompanionLine(kind: .invitation, text: answer)
                    book.lastInitiative = Date()
                } else if share == nil { line.note = CompanionBook.suggestedNote(question) }
                if book.notes.contains(where: { $0.text == line.note }) { line.note = nil }
                respond(line)
            } catch {
                guard operation == key, !Task.isCancelled else { return }
                thinking = nil
                partial = ""
                audio.stop()
                if purpose != .curiosity || !record && book.lines.isEmpty {
                    issue = error is URLError ? "本机模型暂时没回应，请检查 oMLX。" : error.localizedDescription
                    retryable = true
                }
            }
        }
    }

    private func respond(_ line: CompanionLine) {
        book.append(line)
        if book.collapsed || page != .talk { unread = true }
        if foreground && !book.collapsed && page == .talk &&
            (audio.continuous || (book.readAloud && line.kind != .invitation && !book.quiet)) {
            audio.speak(line.text, voice: book.voice, speed: book.speed, resume: true)
        }
        scheduleIdle()
    }

    func cancel() {
        operation = UUID()
        interaction?.cancel()
        interaction = nil
        partial = ""
        thinking = nil
        audio.stop()
    }

    func remember(_ text: String, replacing: UUID? = nil) {
        do {
            try book.remember(text, replacing: replacing)
            editing = nil
            adding = false
            editorText = ""
            issue = nil
        } catch { issue = error.localizedDescription }
    }

    func clearHistory() {
        cancel()
        book.lines = []
        preview = nil
        issue = nil
        cue = nil
        lastRequest = nil
        retryable = false
        unread = false
    }

    func prepareTask(_ text: String? = nil) {
        guard !busy else { return }
        let direct = text ?? input.trimmingCharacters(in: .whitespacesAndNewlines)
        handoff = CompanionHandoff(store, text: direct)
        issue = nil
        show(.handoff)
    }

    func sendTask() async {
        guard !busy, page == .handoff, var request = handoff else { return }
        sending = true
        defer { sending = false }
        do {
            let (chat, _) = try await request.deliver(store)
            let name = store.agents.first { $0.id == request.agent }?.name ?? "助手"
            let draft = input.trimmingCharacters(in: .whitespacesAndNewlines)
            if draft == request.text || Self.requestedTask(draft) == request.text { input = "" }
            page = .talk
            handoff = nil
            issue = nil
            cue = nil
            book.append(.init(kind: .receipt, text: "已交给「\(name)」。进度和结果会显示在主会话里。", chatID: chat.id))
        } catch {
            handoff = request
            issue = error.localizedDescription
        }
    }
}

import Foundation
import Observation

/// 同一窗口内切换面板时保留编辑内容。草稿不写入偏好设置，也不跨窗口共享。
@MainActor
final class InspectorDrafts {
    private var notes: [Int: NoteDraft] = [:]
    private var schedules: [Int: ScheduleDraft] = [:]

    func note(for project: Int) -> NoteDraft {
        if let draft = notes[project] { return draft }
        let draft = NoteDraft()
        notes[project] = draft
        return draft
    }

    func schedule(for chat: Int) -> ScheduleDraft {
        if let draft = schedules[chat] { return draft }
        let draft = ScheduleDraft()
        schedules[chat] = draft
        return draft
    }
}

@MainActor @Observable
final class NoteDraft {
    var text = ""
    var saving = false
    private(set) var revision: Int?
    private var original = ""
    var changed: Bool { text != original }

    /// 重新打开时保留未保存的原文和版本号，不能把别人的新版本当成自己的保存基线。
    func refresh(body: String, revision: Int, replacingEdits: Bool = false) -> Bool {
        guard !changed || replacingEdits else { return self.revision == revision }
        text = body
        saved(body: body, revision: revision)
        return true
    }

    func saved(body: String, revision: Int) {
        original = body
        self.revision = revision
    }
}

@MainActor @Observable
final class ScheduleDraft {
    var instruction = ""
    var watch = ""
    var trigger = 0
    var minutes = 60
    var start = Date()
    var busy = false
}

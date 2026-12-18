import Foundation

@main
struct DesktopLayoutTests {
    @MainActor
    static func main() {
        for width in 820...1800 {
            for sidebar in [false, true] {
                for inspecting in [false, true] {
                    let layout = DesktopLayout(width: CGFloat(width), wantsSidebar: sidebar, inspecting: inspecting)
                    precondition(layout.chatWidth >= DesktopLayout.minimumChat)
                    precondition(layout.showSidebar == (sidebar && (!inspecting || width >= 1218)))
                    precondition(layout.overlay == (inspecting && width < 961))
                }
            }
        }
        let focus = TraceFocus(chat: 3, run: 42)
        precondition(focus.run(in: 3) == 42 && focus.run(in: 4) == nil)
        let window = InspectorDrafts()
        let project = window.note(for: 3)
        precondition(project.refresh(body: "旧笔记", revision: 1))
        project.text = "编辑中"
        precondition(window.note(for: 4).text.isEmpty)
        precondition(!window.note(for: 3).refresh(body: "外部更改", revision: 2))
        precondition(project.changed && project.revision == 1 && project.text == "编辑中")
        precondition(project.refresh(body: "外部更改", revision: 2, replacingEdits: true))
        precondition(!project.changed && project.text == "外部更改" && project.revision == 2)
        project.text = "修改后"
        project.saved(body: project.text, revision: 3)
        precondition(!project.changed && project.refresh(body: "最新内容", revision: 4))
        precondition(project.text == "最新内容")
        window.schedule(for: 3).instruction = "任务 A"
        precondition(window.schedule(for: 4).instruction.isEmpty)
        precondition(window.schedule(for: 3).instruction == "任务 A")
        precondition(InspectorDrafts().schedule(for: 3).instruction.isEmpty)
        print("PASS adaptive layout, trace ownership, note conflicts and isolated drafts")
    }
}

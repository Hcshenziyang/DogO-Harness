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
                    precondition(layout.showSidebar == sidebar)
                    precondition(layout.overlay == (inspecting && width < (sidebar ? 1218 : 961)))
                }
            }
        }
        let focus = TraceFocus(chat: 3, run: 42)
        precondition(focus.run(in: 3) == 42 && focus.run(in: 4) == nil)
        print("PASS adaptive layout and trace ownership")
    }
}

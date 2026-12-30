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
                    let split = DesktopLayout(width: CGFloat(width), wantsSidebar: sidebar, inspecting: inspecting, split: true)
                    precondition(split.chatWidth >= DesktopLayout.minimumSplit)
                    precondition(split.showSidebar == (sidebar && width >= 961))
                    if split.showSidebar { precondition(split.sidebarWidth >= DesktopLayout.minimumSidebarWidth) }
                }
            }
        }
        let custom = DesktopLayout(
            width: 1800, wantsSidebar: true, inspecting: true,
            sidebarWidth: 340, inspectorWidth: 620
        )
        precondition(!custom.overlay)
        precondition(custom.sidebarWidth == 340 && custom.inspectorWidth == 620)
        precondition(custom.chatWidth == 1800 - 621 - 341)

        let halfSidebar = DesktopLayout(
            width: 1800, wantsSidebar: true, inspecting: true,
            sidebarWidth: 900, inspectorWidth: 440
        )
        precondition(halfSidebar.overlay)
        precondition(halfSidebar.sidebarWidth == 900)

        let bigInspector = DesktopLayout(
            width: 1400, wantsSidebar: true, inspecting: true,
            sidebarWidth: 256, inspectorWidth: 900
        )
        precondition(bigInspector.overlay)
        precondition(bigInspector.inspectorWidth == 900)

        let frozen = DesktopLayout(
            width: 1400, wantsSidebar: true, inspecting: true,
            sidebarWidth: 800, inspectorWidth: 440, keepDocked: true
        )
        precondition(!frozen.overlay && frozen.chatWidth > 120)

        precondition(DesktopLayout.sidebarMaximum(windowWidth: 1600, reservedInspector: 0) >= 800)
        precondition(DesktopLayout.inspectorMaximum(windowWidth: 1600) >= 800)
        precondition(DesktopLayout.resizeResult(proposed: 119, minimumVisible: 140, collapseBelow: 120, maximum: 1000) == nil)
        precondition(DesktopLayout.resizeResult(proposed: 120, minimumVisible: 140, collapseBelow: 120, maximum: 1000) == 140)
        precondition(DesktopLayout.resizeResult(proposed: 199, minimumVisible: 240, collapseBelow: 200, maximum: 1000) == nil)
        precondition(DesktopLayout.resizeResult(proposed: 200, minimumVisible: 240, collapseBelow: 200, maximum: 1000) == 240)
        precondition(DesktopLayout.resizeResult(proposed: 900, minimumVisible: 140, collapseBelow: 120, maximum: 1152) == 900)

        precondition(DesktopLayout.resizeResult(proposed: 145, minimumVisible: 140, collapseBelow: 120, maximum: 1000) == 140)
        precondition(DesktopLayout.resizeResult(proposed: 995, minimumVisible: 140, collapseBelow: 120, maximum: 1000) == 1000)
        precondition(DesktopLayout.resizeResult(proposed: 994, minimumVisible: 140, collapseBelow: 120, maximum: 1000) == 994)

        let focus = TraceFocus(chat: 3, run: 42)
        precondition(focus.run(in: 3) == 42 && focus.run(in: 4) == nil)
        precondition(focus.all.chat == 3 && focus.all.run == nil)
        precondition(focus.all.all == focus.all)
        print("PASS adaptive layout and trace ownership")
    }
}

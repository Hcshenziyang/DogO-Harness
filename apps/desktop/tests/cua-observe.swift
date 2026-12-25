// Only reports whether a particular foreground fixture stayed active and whether
// the pasteboard generation changed. Never reads clipboard or window contents.
import AppKit
import Darwin

let foreground = Int32(CommandLine.arguments[1])!
let workspace = NSWorkspace.shared
let originalClipboard = NSPasteboard.general.changeCount
let observer = workspace.notificationCenter.addObserver(forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main) { event in
    if let app = event.userInfo?[NSWorkspace.applicationUserInfoKey] as? NSRunningApplication, app.processIdentifier != foreground {
        print("focus-changed")
        fflush(stdout)
    }
}
guard workspace.frontmostApplication?.processIdentifier == foreground else {
    print("not-frontmost")
    exit(1)
}
print("ready")
fflush(stdout)
DispatchQueue.global().async {
    _ = readLine()
    DispatchQueue.main.async { CFRunLoopStop(CFRunLoopGetMain()) }
}
CFRunLoopRun()
print("foreground=\(workspace.frontmostApplication?.processIdentifier == foreground)")
print("clipboard=\(originalClipboard == NSPasteboard.general.changeCount)")
workspace.notificationCenter.removeObserver(observer)

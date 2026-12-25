// Manual P0 fixture. No Cua dependency, permission prompts, or access to other apps.
import AppKit

@MainActor
final class Fixture: NSObject, NSApplicationDelegate, NSTextFieldDelegate {
    private let foreground = (Bundle.main.object(forInfoDictionaryKey: "DogOFixtureRole") as? String) == "foreground"
    private let field = NSTextField(string: "")
    private let status = NSTextField(wrappingLabelWithString: "")
    private var window: NSWindow?
    private var timer: Timer?
    private var watching = false
    private var focusChanges = 0
    private var clickCount = 0
    private var pasteboardCount = 0
    private var sequenceIntact = true
    private var maxInputLength = 0
    private var lastMetrics = Data()
    private var arming = 0
    private lazy var stageURL = Bundle.main.bundleURL.deletingLastPathComponent()

    func applicationDidFinishLaunching(_ notification: Notification) {
        let title = foreground ? "DogO Cua · Foreground" : "DogO Cua · Target"
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 680, height: 270),
                              styleMask: [.titled, .closable, .miniaturizable],
                              backing: .buffered, defer: false)
        window.title = title
        self.window = window
        let hint = NSTextField(wrappingLabelWithString: foreground
            ? "Click Arm Foreground Watch, then type asdf repeatedly (no spaces or editing) until the test ends. Do not enter real data."
            : "Only this test window is the driver target. Never enter real data.")
        let label = foreground ? "Fixture User Input" : "Fixture Test Field"
        field.setAccessibilityLabel(label)
        field.placeholderString = label
        field.delegate = self
        let button = foreground
            ? NSButton(title: "Arm Foreground Watch", target: self, action: #selector(arm))
            : NSButton(title: "Fixture Test Click", target: self, action: #selector(clicked))
        let stack = NSStackView(views: [hint, field, button, status])
        stack.orientation = .vertical
        stack.alignment = .leading
        stack.spacing = 12
        stack.translatesAutoresizingMaskIntoConstraints = false
        guard let content = window.contentView else { preconditionFailure("No content view") }
        content.addSubview(stack)
        NSLayoutConstraint.activate([
            stack.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 20),
            stack.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -20),
            stack.topAnchor.constraint(equalTo: content.topAnchor, constant: 20),
            field.widthAnchor.constraint(equalTo: stack.widthAnchor),
            hint.widthAnchor.constraint(equalTo: stack.widthAnchor),
            status.widthAnchor.constraint(equalTo: stack.widthAnchor),
        ])
        NotificationCenter.default.addObserver(self, selector: #selector(lostForeground),
            name: NSApplication.didResignActiveNotification, object: NSApp)
        NotificationCenter.default.addObserver(self, selector: #selector(gainedKeyWindow),
            name: NSWindow.didBecomeKeyNotification, object: window)
        window.center()
        window.makeKeyAndOrderFront(nil)
        updateStatus()
    }

    @objc private func clicked() {
        clickCount += 1
        updateStatus()
    }

    @objc private func arm() {
        window?.makeFirstResponder(nil)
        field.stringValue = ""
        watching = true
        arming += 1
        focusChanges = 0
        maxInputLength = 0
        sequenceIntact = true
        pasteboardCount = NSPasteboard.general.changeCount
        window?.makeFirstResponder(field)
        timer?.invalidate()
        timer = Timer.scheduledTimer(timeInterval: 0.25, target: self,
            selector: #selector(updateStatus), userInfo: nil, repeats: true)
        updateStatus()
    }

    @objc private func lostForeground() {
        if watching && foreground { focusChanges += 1; updateStatus() }
    }

    @objc private func gainedKeyWindow() {
        if !foreground { focusChanges += 1; updateStatus() }
    }

    func controlTextDidChange(_ notification: Notification) { updateStatus() }
    func controlTextDidEndEditing(_ notification: Notification) { updateStatus() }
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    @objc private func updateStatus() {
        let value = (field.currentEditor() as? NSTextView)?.string ?? field.stringValue
        let text: String
        if foreground {
            let clipboardUnchanged = NSPasteboard.general.changeCount == pasteboardCount
            let clipboard = !watching ? "not armed" : (clipboardUnchanged ? "unchanged" : "changed")
            if watching {
                let pattern = Array("asdf".utf8)
                let length = value.utf8.count
                sequenceIntact = sequenceIntact && length >= maxInputLength && value.utf8.enumerated().allSatisfy {
                    $0.element == pattern[$0.offset % pattern.count]
                }
                maxInputLength = max(length, maxInputLength)
                // Persist only counters; never the field contents or key events.
                let metrics: [String: Any] = ["arm": arming, "pid": ProcessInfo.processInfo.processIdentifier,
                    "length": length, "sequence_intact": sequenceIntact, "focus_losses": focusChanges,
                    "clipboard_unchanged": clipboardUnchanged,
                    "input_focused": NSApp.isActive && window?.isKeyWindow == true && field.currentEditor() != nil]
                if let data = try? JSONSerialization.data(withJSONObject: metrics, options: .sortedKeys), data != lastMetrics {
                    do {
                        try data.write(to: stageURL.appendingPathComponent("foreground-metrics.json"), options: .atomic)
                        lastMetrics = data
                    } catch {
                        status.stringValue = "Could not write test counters; stop here."
                        return
                    }
                }
            }
            text = "Input: \(value.count)  |  Sequence: \(watching ? (sequenceIntact ? "OK" : "mismatch") : "not armed")  |  Focus losses: \(focusChanges)  |  Clipboard: \(clipboard)"
        } else {
            let matches = clickCount > 0 && value == "dogo-cua-p0-\(clickCount)"
            text = "Fixture clicks: \(clickCount)  |  Test value matched: \(matches ? "yes" : "no")  |  Became key: \(focusChanges)"
        }
        if status.stringValue != text { status.stringValue = text }
    }
}

MainActor.assumeIsolated {
    let app = NSApplication.shared
    let fixture = Fixture()
    app.delegate = fixture
    app.setActivationPolicy(.regular)
    app.run()
}

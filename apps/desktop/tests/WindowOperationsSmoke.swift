// Run with DOGO_WINDOW_AX=1 via check-desktop.zsh.
// Never prompts for permissions. With no grant, verifies that requests fail closed.
import AppKit
import Darwin

@main
struct WindowOperationsSmoke {
    enum Failure: Error { case arguments, fixture, window, control, readback, permissions }

    @MainActor
    static func main() async {
        do { try await run() }
        catch {
            FileHandle.standardError.write(Data("FAIL: \(error)\n".utf8))
            exit(1)
        }
    }

    @MainActor
    private static func run() async throws {
        guard WindowOperations.permitted else {
            let unused = WindowOperations.App(id: -1, name: "Unavailable fixture", instance: .current)
            do {
                _ = try await WindowOperations.windows(in: unused)
                throw Failure.permissions
            } catch WindowOperations.Failure.permissions {
                print("PASS: missing Accessibility permission is rejected; SKIP: window read and click require a grant")
                return
            }
        }
        guard CommandLine.arguments.count >= 2 else { throw Failure.arguments }
        let stage = URL(fileURLWithPath: CommandLine.arguments[1], isDirectory: true)
        let url = stage.appendingPathComponent("DogO Cua target.app", isDirectory: true)
        guard Bundle(url: url)?.bundleIdentifier == "com.dogo.tests.cua-fixture.target" else { throw Failure.fixture }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.createsNewApplicationInstance = true
        configuration.promptsUserIfNeeded = false
        configuration.addsToRecentItems = false
        let fixture = try await NSWorkspace.shared.openApplication(at: url, configuration: configuration)
        defer { _ = fixture.terminate() }
        for _ in 0..<15 {
            if let app = WindowOperations.App.running().first(where: { $0.id == fixture.processIdentifier }),
               let windows = try? await WindowOperations.windows(in: app),
               windows.count == 1, let window = windows.first, window.title == "DogO Cua · Target" {
                try await exercise(window)
                #if WINDOW_CHAT
                try await chat(window, root: stage)
                #endif
                print("PASS: selected fixture read, single click read back, stale click refused")
                return
            }
            try await Task.sleep(for: .milliseconds(200))
        }
        throw Failure.window
    }

    private static func exercise(_ window: WindowOperations.Window) async throws {
        let before = try await WindowOperations.read(window)
        let buttons = before.clickable.filter { $0.name == "Fixture Test Click" }
        guard before.tree.contains("Fixture clicks: 0"), buttons.count == 1, let button = buttons.first else { throw Failure.control }
        let after = try await WindowOperations.click(button, shown: before, window: window)
        guard after.tree.contains("Fixture clicks: 1") else { throw Failure.readback }
        do {
            _ = try await WindowOperations.click(button, shown: before, window: window)
            throw Failure.readback
        } catch WindowOperations.Failure.stale { }
        let check = try await WindowOperations.read(window)
        guard check.tree.contains("Fixture clicks: 1") else { throw Failure.readback }
    }

    #if WINDOW_CHAT
    @MainActor private static func chat(_ window: WindowOperations.Window, root: URL) async throws {
        let binary = URL(fileURLWithPath: CommandLine.arguments[2])
        let config = ["DOGO_DB_PATH": root.appendingPathComponent("test.sqlite3").path, "DOGO_OMLX_MODEL":"",
                      "DOGO_OMLX_PORT":"1", "DOGO_DEFAULT_WORKSPACE":root.appendingPathComponent("empty").path,
                      "LLM_API_URL":"http://127.0.0.1:\(CommandLine.arguments[3])/chat/completions",
                      "LLM_API_KEY":"fixture", "LLM_MODEL":"fixture", "NO_PROXY":"127.0.0.1"]
        let policyRoot = root.appendingPathComponent("supervisor")
        try FileManager.default.createDirectory(at: policyRoot, withIntermediateDirectories: true)
        try "---\nenabled: false\n---\nfixture".write(to: policyRoot.appendingPathComponent("POLICY.md"), atomically: true, encoding: .utf8)
        let api = try API(pipe: HarnessPipe(binary: binary, folder: root, config: config))
        let store = Workspace(api: api, root: root)
        await store.connect()
        store.select(nil)
        var policy: AssistantTools = try await api.read("agents/1/tools")
        policy.computer_use = true
        _ = try await api.request("agents/1/tools", "PUT", JSONSerialization.jsonObject(with: JSONEncoder().encode(policy)) as? [String:Any])
        store.conversationMode = .workspace
        store.draft = "window-fixture"
        await store.submit()
        for _ in 0..<400 {
            if let issue = store.issue { throw Problem(error: issue) }
            if let turn = store.history?.progress.turns.first, let request = turn.command, request.pending {
                guard let name = request.tool, ["computer_click","computer_type","computer_open"].contains(name) else { throw Failure.permissions }
                await store.decide(turn, allow: true)
            }
            if store.history?.messages.last?.content == "fixture-ok" { break }
            try await Task.sleep(for: .milliseconds(50))
        }
        await api.pipe?.close()
        let final = try await WindowOperations.read(window)
        guard final.tree.contains("Fixture clicks: 2"), final.tree.contains("dogo-cua-p0-2"),
              store.history?.messages.last?.content == "fixture-ok" else { throw Failure.readback }
        print("PASS: chat → window discovery → automatic read, text input, AXPress and readback")
    }
    #endif
}

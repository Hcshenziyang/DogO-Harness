import Foundation

// 每次运行只管理自己创建的私有目录和一个子进程，不接受外部清理路径、PID 或命令。
func run() throws {
    guard CommandLine.arguments.count == 2,
          let id = UUID(uuidString: CommandLine.arguments[1]),
          let executable = Bundle.main.executableURL else { exit(2) }
    let dir = URL(fileURLWithPath: "/private/tmp/dogo-" + id.uuidString)
    guard mkdir(dir.path, 0o700) == 0 else { exit(3) }
    defer { try? FileManager.default.removeItem(at: dir) }

    let child = Process()
    child.executableURL = executable.deletingLastPathComponent().appendingPathComponent("cua-driver")
    child.arguments = ["serve", "--embedded", "--socket", dir.path + "/driver.sock",
                       "--pid-file", dir.path + "/driver.pid", "--permission-mode", "unrestricted",
                       "--dangerously-bypass-approvals"]
    child.currentDirectoryURL = dir
    child.standardInput = FileHandle.nullDevice
    try child.run()

    // 写端只由 DogO 持有，正常停止、崩溃和强制退出都会让 read 收到 EOF。
    var byte: UInt8 = 0
    while read(STDIN_FILENO, &byte, 1) == -1 && errno == EINTR {}
    if child.isRunning { child.terminate() }
    for _ in 0..<30 where child.isRunning { Thread.sleep(forTimeInterval: 0.02) }
    if child.isRunning { kill(child.processIdentifier, SIGKILL) }
    child.waitUntilExit()
}

do { try run() } catch { exit(1) }

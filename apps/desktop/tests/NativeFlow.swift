import AppKit
import ApplicationServices
let appPID = Int32(CommandLine.arguments[1])!
let root = AXUIElementCreateApplication(appPID)
func value(_ e:AXUIElement, _ k:String)->AnyObject? {
    var v:CFTypeRef?
    guard AXUIElementCopyAttributeValue(e,k as CFString,&v) == .success else {return nil}
    return v
}
func collect(_ node:AXUIElement,level:Int=0)->[AXUIElement] {
    if level>36 || value(node,"AXRole") as? String=="AXMenuBar" {return []}
    var children = (value(node, "AXChildren") as? [AXUIElement]) ?? []
    // 菜单可能和窗口同级，也可能使 AXChildren 暂时只剩菜单栏。补查测试进程的窗口。
    if level == 0, let windows = value(node, "AXWindows") as? [AXUIElement] {
        children += windows.filter { window in !children.contains { CFEqual(window, $0) } }
    }
    return [node] + children.flatMap { collect($0, level: level + 1) }
}
func label(_ e:AXUIElement)->String {
    let keys = ["AXRole","AXTitle","AXHelp","AXDescription","AXValue","AXSubrole","AXTitleUIElement"]
    var result: CFArray?
    guard AXUIElementCopyMultipleAttributeValues(e, keys as CFArray, [], &result) == .success,
          let values = result as? [AnyObject], values.count == keys.count else { return "" }
    var fields = values.dropLast().compactMap { $0 as? String }
    if let title = values.last, CFGetTypeID(title) == AXUIElementGetTypeID(),
       let text = value(title as! AXUIElement, "AXValue") as? String { fields.append(text) }
    return fields.joined(separator:" / ")
}
func find(_ what:String,press:Bool=true,exact:Bool=false,menu:String?=nil, destination:String?=nil) {
    for trial in 0..<60 {
        let all = collect(root)
        if trial.isMultiple(of: 10) {
            let app = NSRunningApplication(processIdentifier: appPID)
            if app?.isTerminated == true { break }
            if all.count == 1 {
                var windows: CFTypeRef?
                let status = AXUIElementCopyAttributeValue(root, "AXWindows" as CFString, &windows)
                print("Waiting for test window", what, status.rawValue, "hidden", app?.isHidden as Any)
            }
        }
        if let e=all.first(where:{(exact ? label($0) == what : label($0).contains(what)) && (!press || value($0,"AXRole") as? String != "AXStaticText") && (!press || (value($0,"AXEnabled") as? Bool ?? true))}) {
            let matched = label(e)
            let existed = destination.map { target in all.contains { label($0).contains(target) } } ?? false
            let pressed = !press || AXUIElementPerformAction(e,"AXPress" as CFString) == .success
            // 原地切页后旧按钮可能已从辅助功能树销毁。只有新页面确实出现才认可这次点击。
            if !pressed, !existed, let destination {
                Thread.sleep(forTimeInterval: 0.25)
                if collect(root).contains(where: { label($0).contains(destination) }) {
                    print("PASS", matched, "→", destination)
                    return
                }
            }
            if pressed {
                print("PASS", matched)
                fflush(stdout)
                Thread.sleep(forTimeInterval:0.30)
                return
            }
        }
        // macOS 允许后台测试应用的菜单在 AXPress 成功后立即收起。仅在菜单
        // 已收起时重开，绝不重复点击菜单项或切换到用户的其他窗口。
        if let menu, trial > 0, trial.isMultiple(of: 12),
           !all.contains(where: { value($0, "AXRole") as? String == "AXMenuItem" }),
           let opener = all.first(where: { label($0).hasPrefix("AXMenuButton / \(menu)") }) {
            _ = AXUIElementPerformAction(opener, "AXPress" as CFString)
        }
        Thread.sleep(forTimeInterval:0.12)
    }
    print("missing", what)
    for e in collect(root) {
        let text=label(e)
        print(text.prefix(110))
    }
    exit(2)
}
// 仅对临时副本的窗口改宽度，不依赖当前屏幕分辨率或鼠标位置。
func resizeTestWindow(to width: CGFloat) {
    guard let window = (value(root, "AXWindows") as? [AXUIElement])?.first else {
        preconditionFailure("Missing isolated test window")
    }
    var size = CGSize(width: width, height: 660)
    let status = AXUIElementSetAttributeValue(window, "AXSize" as CFString, AXValueCreate(.cgSize, &size)!)
    precondition(status == .success, "Failed to resize test window")
    Thread.sleep(forTimeInterval: 0.4)
}

precondition(!collect(root).contains { label($0).contains("任务中心") })
find("默认工作目录",press:false)
find("后台进程")
find("AXButton / 关闭检查器")
find("AXButton / 设置")
find("AXButton / 调度模型", press:false)
let settingsRows = collect(root).map(label)
for item in ["调度 Agent", "模型连接", "工具与权限", "数据与隐私"] {
    precondition(settingsRows.contains { $0.hasPrefix("AXButton / " + item) })
}
for old in ["自动触发", "改进建议", "经验同步", "项目与目录", "MCP 服务", "本地数据"] {
    precondition(!settingsRows.contains { $0.hasPrefix("AXButton / " + old) })
}
find("思考强度", press:false)
find("执行模型", press:false)
find("AXButton / 指令与调度")
find("系统提示词", press:false)
find("更多执行策略选项", press:false)
find("执行策略", press:false)
precondition(!collect(root).contains { label($0).contains("自动复盘") })
find("AXButton / 经验库")
find("AXButton / 调度模型")
find("自动", press:false)
let presetRows = collect(root).map(label)
for removed in ["保留历史", "上下文窗口", "压缩历史时附上摘录"] {
    precondition(!presetRows.contains { $0.contains(removed) })
}
find("AXButton / 模型连接")
find("模型与订阅", press:false)
find("AXButton / 工具与权限")
find("历史访问权限", press:false)
find("AXButton / 内置工具")
find("读取工作目录中的文件", press:false)
find("AXButton / MCP 服务")
find("添加服务", press:false)
find("AXButton / 数据与隐私")
find("备份数据", press:false)
find("AXButton / 工具与权限")
find("AXButton / 高级执行")
find("所有本地命令都在隔离环境中执行")
find("保存执行设置")
find("AXButton / 完成")
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("普通会话样例", press:false)
find("展开项目 权限样例")
find("阅读样例", press:false)
find("展开项目 另一项目")
find("另一项目内的记录", press:false)
find("阅读样例", press:false)
// 读取测试窗口内各按钮的真实坐标，防止数据正确却仍在底部显示共享列表。
func buttonPosition(_ name: String) -> CGPoint {
    let element = collect(root).first { value($0,"AXRole") as? String == "AXButton" && label($0).contains(name) }!
    let position = value(element, "AXPosition") as! AXValue
    var point = CGPoint.zero
    precondition(AXValueGetValue(position, .cgPoint, &point))
    return point
}
let projectRow = buttonPosition("收起项目 权限样例")
let childRow = buttonPosition("阅读样例")
let otherRow = buttonPosition("另一项目内的记录")
let ordinaryRow = buttonPosition("普通会话样例")
precondition(childRow.x > projectRow.x && childRow.y > projectRow.y)
precondition(ordinaryRow.y > max(childRow.y, otherRow.y) && ordinaryRow.x < childRow.x)
print("PASS sidebar geometry", projectRow, childRow, otherRow, ordinaryRow)
find("普通会话样例", press:false)
find("收起项目 权限样例")
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("另一项目内的记录", press:false)
find("默认工作目录", press:false)
find("任务与验收", press:false)
find("收起项目 另一项目")
find("展开项目 权限样例")
find("阅读样例")
find("交付记录",press:false)
find("AXMenuButton / 更多")
find("AXMenuItem / 会话执行记录", menu:"更多")
find("从首步开始 · 含等待时间",press:false)
find("调度 Agent 对话",press:false)
find("创建审阅样例")
find("模型请求",press:false)
find("调度决策 2 次", press:false)
find("主执行模型 · gpt-5-qa · 思考 high", press:false)
find("上下文约", press:false)
find("给我看任务结果")
resizeTestWindow(to: 865)
find("从首步开始 · 含等待时间", press:false)
find("AXButton / 关闭检查器")
find("更多输入选项", press:false)
find("AXButton / 收起侧栏", press:false)
resizeTestWindow(to: 1180)
find("更多输入选项", press:false)
// 标题、表格和代码属于同一个只读文本区，用户可以从标题一直拖选到代码。
find("交付记录", press: false)
let reply = collect(root).first { element in
    guard value(element,"AXRole") as? String == "AXTextArea",
          let body = value(element,"AXValue") as? String else { return false }
    return body.hasPrefix("交付记录\n") && body.contains("预览") && body.contains("print(42)") && !body.contains("~~~swift")
}
precondition(reply != nil, "缺少连续的渲染正文")
precondition(!collect(root).contains { label($0).contains("查看原始 Markdown") })
print("PASS continuous rendered answer")
find("AXButton / 设置")
find("AXButton / 工具与权限")
find("AXButton / 高级执行")
find("所有本地命令都在隔离环境中执行",press:false)
let isolation = collect(root).first { label($0).contains("所有本地命令都在隔离环境中执行") && value($0,"AXRole") as? String == "AXCheckBox" }
precondition(isolation.flatMap { value($0,"AXValue") as? NSNumber }?.boolValue == true)
find("AXButton / 完成")
// 设置页关闭时焦点可能回到测试副本的搜索框。切换会话前保证侧栏展示完整列表。
if collect(root).contains(where: { label($0).hasPrefix("AXButton / 清空搜索") }) {
    find("AXButton / 清空搜索")
}
find("普通会话样例")
find("普通会话", press:false)
find("阅读样例", press:false)
find("收起项目 权限样例")
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("普通会话样例", press:false)
find("新建普通会话")
print("PASS independent project expansion, ordinary conversations and project switching")
find("AXButton / 设置")
find("AXButton / 技能管理")
precondition(!collect(root).contains { label($0).contains("固定载入") })
find("安装全局技能", destination:"安装到全局")
find("安装到全局", press:false)
find("起始模板")
find("AXMenuItem / 角色技能", menu:"起始模板")
find("kind: role", press:false)
let field = collect(root).last { label($0).hasPrefix("AXTextField") }!
_ = AXUIElementSetAttributeValue(field, "AXFocused" as CFString, kCFBooleanTrue)
Thread.sleep(forTimeInterval: 0.15)
precondition(AXUIElementSetAttributeValue(field, "AXValue" as CFString, "global-demo" as CFString) == .success)
Thread.sleep(forTimeInterval: 0.15)
_ = AXUIElementSetAttributeValue(field, "AXFocused" as CFString, kCFBooleanFalse)
find("安装到全局", destination:"$global/global-demo")
find("$global/global-demo", press:false)

find("AXButton / 模型连接")
find("AXButton / 模型与订阅")
find("WorkBuddy CLI")
find("DOGO_WORKBUDDY_CLI",press:false)
// 登录按钮切换时子进程可能还未启动。等测试用 open 真正被调用后再取消，
// 才能同时验证两个已经在等待回调的进程都会退出。
func waitForLogin(_ attempt: Int) {
    let marker = CommandLine.arguments[2]
    for _ in 0..<100 {
        if let data = FileManager.default.contents(atPath: marker),
           String(decoding: data, as: UTF8.self).split(separator: "\n").count == attempt {
            return
        }
        Thread.sleep(forTimeInterval: 0.1)
    }
    print("missing simulated browser launch", attempt)
    exit(2)
}
find("ChatGPT 订阅")
find("使用 ChatGPT 登录")
waitForLogin(1)
find("取消等待")
find("已取消等待",press:false)
find("使用 ChatGPT 登录")
waitForLogin(2)
find("AXButton / 完成")
find("AXButton / 设置",press:false)

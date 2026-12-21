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
func find(_ what:String,press:Bool=true,exact:Bool=false,menu:String?=nil, destination:String?=nil, last:Bool=false) {
    for trial in 0..<60 {
        var all = collect(root)
        if last { all.reverse() }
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
find("终端与后台服务")
find("关闭检查器后后台继续运行", press:false)
find("AXButton / 关闭检查器")
find("AXButton / 运行监视")
find("所有项目与普通会话",press:false)
find("本月模型调用",press:false)
find("最近运行")
find("进入会话",press:false)
find("后台计划")
find("AXButton / 完成")
find("AXButton / 设置")
find("AXButton / 工具权限")
find("助手执行设置与临时授权")
find("所有本地命令都在隔离环境中执行")
find("保存执行设置")
find("AXButton / 协作流程")
find("允许按需创建临时助手")
find("未保存", press:false)
find("AXButton / 全局模型")
find("继续编辑")
find("允许按需创建临时助手",press:false)
find("AXButton / 流程模板", destination:"载入步骤")
find("载入步骤", destination:"AXButton / 流程模板")
find("AXButton / 保存")
find("AXButton / 协作流程")
find("主助手自动拆分")
find("AXButton / 保存")
find("已保存", press:false)
find("AXButton / 完成")
find("AXMenuButton / 添加 / 附件、技能")
find("AXMenuItem / 协作流程", menu:"添加")
find("自动拆分 →",press:false)
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("跨助手普通样例", press:false)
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
let projectRow = buttonPosition("sample / 权限样例")
let childRow = buttonPosition("阅读样例")
let otherRow = buttonPosition("另一项目内的记录")
let ordinaryRow = buttonPosition("跨助手普通样例")
precondition(childRow.x > projectRow.x && childRow.y > projectRow.y)
precondition(ordinaryRow.y > max(childRow.y, otherRow.y) && ordinaryRow.x < childRow.x)
print("PASS sidebar geometry", projectRow, childRow, otherRow, ordinaryRow)
find("跨助手普通样例", press:false)
find("收起项目 权限样例")
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("另一项目内的记录", press:false)
find("默认工作目录", press:false)
find("收起项目 另一项目")
find("sample / 权限样例")
find("阅读样例")
find("交付记录",press:false)
precondition(!collect(root).contains { label($0).contains("保存为固定助手") })
find("协作完成")
find("样例检查",press:false)
find("固定 1 步 · 临时 1 步",press:false)
find("保存为流程技能")
find("从成功任务提取技能",press:false)
find("workflow-",press:false)
find("AXButton / 取消")
find("保存为固定助手",destination:"保留职责、模型和技能绑定")
find("AXButton / 保存",exact:true,destination:"已保存")
find("已保存",press:false)
find("协作完成")
find("预览 HTML")
find("AXHeading / HTML验证完成",press:false)
find("AXCheckBox / AXSwitch / 允许本页内联脚本")
find("AXHeading / 本页脚本已启用", press:false)
find("AXRadioButton / 源码")
find("AXButton / 完成")
find("AXMenuButton / 更多")
find("AXMenuItem / 会话执行记录", menu:"更多")
find("从首步开始 · 含等待时间",press:false)
find("模型请求",press:false)
find("读取文件",press:false)
find("创建审阅样例")
find("文件变更与撤销")
find("全不选")
find("应用此文件所选变更",press:false)
find("撤销本次文件变更",press:false)
find("给我看任务结果")
resizeTestWindow(to: 865)
find("从首步开始 · 含等待时间", press:false)
find("AXButton / 关闭检查器")
find("附件、技能", press:false)
find("AXButton / 收起侧栏", press:false)
resizeTestWindow(to: 1180)
find("附件、技能", press:false)
// 前一轮文件写入也有独立的原文按钮，定位最后一条交付回复。
find("切换 Markdown 与原始文本 / 原文",last:true)
find("# 交付记录",press:false)
find("切换 Markdown 与原始文本 / 排版",last:true)
find("AXButton / 设置")
find("AXButton / 工具权限")
find("助手执行设置与临时授权")
find("所有本地命令都在隔离环境中执行",press:false)
let isolation = collect(root).first { label($0).contains("所有本地命令都在隔离环境中执行") && value($0,"AXRole") as? String == "AXCheckBox" }
precondition(isolation.flatMap { value($0,"AXValue") as? NSNumber }?.boolValue == true)
find("AXButton / 关闭")

find("AXButton / 完成")
find("跨助手普通样例")
find("普通会话", press:false)
find("阅读样例", press:false)
find("收起项目 权限样例")
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("跨助手普通样例", press:false)
find("新建普通会话")
print("PASS independent project expansion, ordinary conversations and project switching")
find("AXButton / 设置")
find("AXButton / 技能管理")
find("安装全局技能", destination:"安装到全局")
find("安装到全局", press:false)
find("起始模板")
find("AXMenuItem / 角色技能", menu:"起始模板")
find("kind: role", press:false)
find("AXButton / 取消")
find("AXButton / 技能管理")
find("安装全局技能", destination:"安装到全局")
find("起始模板")
find("AXMenuItem / 协作流程", menu:"起始模板")
find("dogo-workflow", press:false)
let field = collect(root).last { label($0).hasPrefix("AXTextField") }!
_ = AXUIElementSetAttributeValue(field, "AXFocused" as CFString, kCFBooleanTrue)
Thread.sleep(forTimeInterval: 0.15)
precondition(AXUIElementSetAttributeValue(field, "AXValue" as CFString, "global-demo" as CFString) == .success)
Thread.sleep(forTimeInterval: 0.15)
_ = AXUIElementSetAttributeValue(field, "AXFocused" as CFString, kCFBooleanFalse)
find("安装到全局", destination:"$global/global-demo")
find("$global/global-demo", press:false)

find("记忆文档")
find("MEMORY.md",press:false)
find("命令行助手")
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
find("全局模型")
find("使用 ChatGPT 登录")
waitForLogin(1)
find("取消等待")
find("已取消等待",press:false)
find("使用 ChatGPT 登录")
waitForLogin(2)
find("AXButton / 完成")
find("AXButton / 设置",press:false)

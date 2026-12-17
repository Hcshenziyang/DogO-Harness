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
    var fields=["AXRole","AXTitle","AXHelp","AXDescription","AXValue","AXSubrole"].compactMap{value(e,$0) as? String}
    if let title=value(e,"AXTitleUIElement"),let text=value(title as! AXUIElement,"AXValue") as? String {fields.append(text)}
    return fields.joined(separator:" / ")
}
func find(_ what:String,press:Bool=true,exact:Bool=false,menu:String?=nil) {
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
            if !press || AXUIElementPerformAction(e,"AXPress" as CFString) == .success {
                print("PASS", matched)
                fflush(stdout)
                Thread.sleep(forTimeInterval:0.45)
                return
            }
        }
        // macOS 允许后台测试应用的菜单在 AXPress 成功后立即收起。仅在菜单
        // 已收起时重开，绝不重复点击菜单项或切换到用户的其他窗口。
        if let menu, trial > 0, trial.isMultiple(of: 12),
           !all.contains(where: { value($0, "AXRole") as? String == "AXMenuItem" }),
           let opener = all.first(where: { label($0) == "AXMenuButton / \(menu)" }) {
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
precondition(!collect(root).contains { label($0).contains("任务中心") })
find("本轮使用默认工作目录",press:false)
find("终端与后台服务",press:false)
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
find("AXButton / 取消")
find("AXButton / 协作流程")
find("允许按需创建临时助手")
find("流程模板")
find("载入步骤")
find("AXButton / 保存")
find("AXButton / 协作流程")
find("主助手自动拆分")
find("AXButton / 保存")
find("AXButton / 完成")
find("AXCheckBox / AXSwitch / 协作流程")
find("自动拆分 →",press:false)
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("权限样例")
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
find("保存为固定助手")
find("AXButton / 保存",exact:true)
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
find("AXButton / 完成",exact:true)
find("切换 Markdown 与原始文本 / 原文")
find("# 交付记录",press:false)
find("切换 Markdown 与原始文本 / 排版")
find("AXButton / 设置")
find("AXButton / 工具权限")
find("助手执行设置与临时授权")
find("所有本地命令都在隔离环境中执行",press:false)
let isolation = collect(root).first { label($0).contains("所有本地命令都在隔离环境中执行") && value($0,"AXRole") as? String == "AXCheckBox" }
precondition(isolation.flatMap { value($0,"AXValue") as? NSNumber }?.boolValue == true)
find("AXButton / 关闭")
find("AXButton / 取消")

find("AXButton / 完成")
find("返回普通会话")
find("普通会话", press:false)
precondition(!collect(root).contains { label($0).contains("阅读样例") })
find("AXButton / 设置")
find("AXButton / 技能管理")
find("安装全局技能")
find("安装到全局", press:false)
find("起始模板")
find("AXMenuItem / 角色技能", menu:"起始模板")
find("kind: role", press:false)
find("AXButton / 取消")
find("AXButton / 技能管理")
find("安装全局技能")
find("起始模板")
find("AXMenuItem / 协作流程", menu:"起始模板")
find("dogo-workflow", press:false)
let field = collect(root).last { label($0).hasPrefix("AXTextField") }!
precondition(AXUIElementSetAttributeValue(field, "AXValue" as CFString, "global-demo" as CFString) == .success)
find("安装到全局")
find("$global/global-demo", press:false)
find("AXButton / 取消")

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

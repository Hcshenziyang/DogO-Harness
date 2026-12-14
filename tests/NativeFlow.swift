import AppKit
import ApplicationServices
let root=AXUIElementCreateApplication(Int32(CommandLine.arguments[1])!)
func value(_ e:AXUIElement, _ k:String)->AnyObject? {
    var v:CFTypeRef?
    guard AXUIElementCopyAttributeValue(e,k as CFString,&v) == .success else {return nil}
    return v
}
func collect(_ node:AXUIElement,level:Int=0)->[AXUIElement] {
    if level>22 || value(node,"AXRole") as? String=="AXMenuBar" {return []}
    return [node]+((value(node,"AXChildren") as? [AXUIElement]) ?? []).flatMap{collect($0,level:level+1)}
}
func label(_ e:AXUIElement)->String {
    var fields=["AXRole","AXTitle","AXHelp","AXDescription","AXValue","AXSubrole"].compactMap{value(e,$0) as? String}
    if let title=value(e,"AXTitleUIElement"),let text=value(title as! AXUIElement,"AXValue") as? String {fields.append(text)}
    return fields.joined(separator:" / ")
}
func find(_ what:String,press:Bool=true) {
    for _ in 0..<45 {
        let all=collect(root)
        if let e=all.first(where:{label($0).contains(what) && (!press || value($0,"AXRole") as? String != "AXStaticText") && (value($0,"AXEnabled") as? Bool ?? true)}) {
            if !press || AXUIElementPerformAction(e,"AXPress" as CFString) == .success {
                print("PASS", label(e))
                Thread.sleep(forTimeInterval:0.45)
                return
            }
        }
        Thread.sleep(forTimeInterval:0.12)
    }
    print("missing",what)
    for e in collect(root) {
        let text=label(e)
        print(text.prefix(110))
    }
    exit(2)
}
find("任务中心")
find("计划与触发器")
find("项目资源")
find("AXButton / 完成")
find("设置参与者与协作步骤")
find("流程模板")
find("载入步骤")
find("AXButton / 保存")
find("设置参与者与协作步骤")
find("主助手自动拆分")
find("AXButton / 保存")
find("AXCheckBox / AXSwitch / 协作流程")
find("自动拆分 →",press:false)
find("阅读样例")
find("交付记录",press:false)
find("切换 Markdown 与原始文本 / 原文")
find("# 交付记录",press:false)
find("切换 Markdown 与原始文本 / 排版")
find("设置参与者与协作步骤")
find("AXRadioButton / 权限 / AXSegment")
find("项目权限与命令规则")
find("所有本地命令都在隔离环境中执行")
find("保存项目权限")
find("AXButton / 取消")

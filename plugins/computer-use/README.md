# DogO Computer Use

标准版在构建时编译本目录的 Swift 插件，随包分发 [Cua Driver 0.86.0](https://github.com/trycua/cua/releases/tag/cua-driver-rs-v0.86.0) 的 macOS 签名二进制及 [MIT 许可](LICENSE.md)。[构建脚本](embed.zsh)按架构固定归档哈希、验证签名和 Team ID。首次构建需要访问 GitHub Releases，之后可复用 target/cua 缓存。升级时同步核对两种架构、工具协议和授权模式。精简版不下载驱动，保留原生 AX 工具。

## 使用与权限

1. 在助手的「工具权限」开启「Computer Use · 自动操作电脑」。默认关闭。已有开关会保留，升级前已开启的助手也能获得新版能力。
2. macOS 在「隐私与安全性」中单独管理 DogO 的辅助功能、屏幕录制等权限。授权后如系统要求，退出并重新打开 DogO。浏览器或目标应用也可能要求系统授权。
3. 告诉助手要处理的任务。浮窗显示执行者和最近的操作。明确给出 PID 和窗口 ID 时，DogO 对该窗口画框，并用 ScreenCaptureKit 每隔约半秒刷新本地预览。只传控件令牌或浏览器目标时，可沿用同一会话最近 32 个绑定中的对应窗口。未绑定具体窗口的操作（例如全局命令或脚本内部切窗）无法保证逐个标记。预览不会作为模型输入。
4. 浮窗「暂停」停止驱动并请求暂停本轮，「我来接管」还会尝试将目标应用切到前台，「停止」取消本轮。暂停后可在运行记录中恢复，需重新定位窗口。已经执行的操作不会撤回。

**只对信任的固定助手开启。** 驱动按 unrestricted 模式运行。助手可使用该版本实际公开的全部 MCP 工具，包括剪贴板、脚本、浏览器、应用管理、录制和桌面输入。DogO 没有额外的逐次授权弹窗或工具白名单。已有全局工具策略仍能对 computer_call 和 computer_tools 生效。文件、命令的只读模式无法约束桌面操作。定时或委派执行同样检查实际执行助手的开关，临时角色不继承。关闭开关可阻止后续调用，已领取的调用需主动停止。

## 调用链

- [Harness](../../crates/dogo-harness/src/tools/computer.rs) 在提供工具、执行和领取请求时校验助手权限，复用本地管道的步骤编号。模型调用 computer_tools 查询目录或单个工具的参数，再用 computer_call 传入 name 和 arguments。例子为 `{"name":"list_windows","arguments":{"app":"TextEdit"}}`。
- [桌面管道](../../apps/desktop/Sources/Core/Service.swift) 按运行持有 [CuaSession](Session.swift)。首次使用时由 [Driver](Driver.swift) 启动 MCP 代理和[回收程序](guard/main.swift)，后者启动本次内嵌服务，代理经私有 Unix socket 连接。DogO 异常退出时，管道关闭，回收程序会停止它创建的服务并清理临时目录。切换执行助手、运行结束或服务断开时清理进程和[浮窗](Monitor.swift)。没有独立安装的 CuaDriver.app 依赖。
- 当前执行模型支持图像输入且本批最后一次 computer_call 返回图片时，才会给下一步推理附加这张截图。截图不写入普通消息和断点。文字、工具参数、页面内容与助手复述仍可能保存或发往远程供应商。主动调用驱动录制或指定截图文件是独立的落盘操作。
- 传输断开或执行超时不能证明操作没发生。DogO 不重发原请求，重新观察后再判断。恢复时向模型提示最近 24 项操作的名称和状态，排除原参数、窗口内容和截图。应用退出或驱动重启后须重新取控件令牌。

## 本地验证

先运行 `./apps/desktop/build.sh`，再从仓库根目录执行 `python3 plugins/computer-use/tests/smoke.py`。测试需运行宿主具备辅助功能和屏幕录制权限。它使用独立的 AppKit 目标、临时数据库和回环模拟模型，检查关闭授权、启用、工具目录、截图、单次点击、读回、撤权和历史过滤。测试宿主的授权不代表安装到 Applications 的 DogO 已获授权。

- 运行 `python3 plugins/computer-use/tests/boundary.py --waves 64 --width 32` 复验 32 并发的领取、撤权、回执、断点、视觉输入和停滞保护。模型与桌面由脚本模拟，Rust 服务使用真实二进制。
- 运行 `python3 plugins/computer-use/tests/browser_stress.py --rounds 4 --artifacts target/cua/browser-artifacts` 检查 Edge 双窗口。脚本会复制并验证本机 Edge，在两个独立临时配置中打开离线页面，检查写入、页面事件、确认计数和截图。两个脚本的 `--binary` 分别接受 Rust 程序路径与应用的 Contents/MacOS 目录。
- [安装版端到端验收](../../docs/验收/Computer-Use安装版.md) 记录了测试环境、异常退出及并行输入的观察结果。

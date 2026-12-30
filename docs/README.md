# DogO 文档

**架构讨论稿** · [全局调度与任务调度](规划/全局调度与任务调度.md)

从“更新本机时插入一项调研”看消息归属、任务依赖和上下文隔离。可直接跳到[两层如何配合](规划/全局调度与任务调度.md#四两层如何配合)或[五阶段实施与验收](规划/全局调度与任务调度.md#十二分阶段交付)。方案尚未实施，当前同一会话仍按顺序执行。

## 当前实现

| 想了解什么 | 阅读入口 |
| --- | --- |
| 安装、使用与源码结构 | [项目说明](../README.md) · [开发分层](architecture.md) |
| 调度何时介入、如何授权、如何交接 | [主任务与运行](architecture.md#主任务与运行) · [调度能力与验收](规划/Harness调度能力.md) |
| 工具、Skill、MCP 和插件的边界 | [核心能力与功能插件](规划/Harness核心能力与功能插件.md) · [工具调用策略](规划/工具调用策略.md) · [策略示例](规划/tool-policy.example.json) |
| 计划、问候、通知与回传 | [会话触发与插件接口](规划/会话触发与插件接口.md) |
| 会话管理、重新生成、备份与恢复 | [项目与会话管理](规划/项目与会话管理.md) |
| 通信、运行并发、存储和搜索 | [桌面通信与请求调度](规划/桌面通信与请求调度优化.md) · [SQLite 存储与会话搜索](规划/SQLite存储与会话搜索优化.md) |
| 窗口操作与审批 | [标准版桌面插件](../plugins/computer-use/README.md) · [精简版原生窗口操作](规划/Cua-Driver接入与测试.md#精简版的原生窗口操作) |

## 验证与复现

以下命令在仓库根目录执行。桌面综合回归会生成本地构建缓存，安装替换测试使用临时目录。

| 范围 | 命令与证据 |
| --- | --- |
| 调度与任务连续性 | `cargo test --locked -p dogoharness --test desktop supervisor_` 和 `cargo test --locked -p dogoharness --test desktop task_lifecycle` |
| 工作区与无插件路径 | `cargo test --locked --workspace` 和 `cargo test --locked -p dogoharness --no-default-features` |
| 桌面、签名和安装替换 | 先运行 `zsh apps/desktop/tests/check-desktop.zsh`，再运行 `zsh apps/desktop/tests/installation.zsh` |
| 性能基准 | [桌面通信与存储实测](验收/桌面通信与存储性能.md) · [基准脚本](../apps/desktop/tests/performance.zsh) |
| Computer Use | [隔离夹具与操作步骤](规划/Cua-Driver接入与测试.md) · [安装版实测](验收/Computer-Use安装版.md) |

实测记录保留测试当时的环境、数据和未覆盖项。功能变化后需重新验证。

## 其他设计参考

- [工具体系与插件演进](规划/工具体系与插件演进.md)区分现有调用路径和后续工具发现方案。
- [Computer Use 与个人助理路线](规划/Computer-Use与个人助理路线.md)保留桌面驱动选型依据和复验要点。

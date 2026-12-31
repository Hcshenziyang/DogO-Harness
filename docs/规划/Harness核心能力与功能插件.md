# DogO Harness 核心能力与功能插件

本文说明功能归属。当前调用顺序见[开发分层](../architecture.md)，跨任务协调见[全局调度与任务调度讨论稿](全局调度与任务调度.md)。

## 为什么要划分边界

DogO 主要供个人使用。希望临时加一个功能时，能把业务代码、界面和测试放在一起。几个月后想停用或删除它，也能一眼看出哪些代码属于它。让 AI 改代码时，先看 Git 文件列表就能判断是否超出预期，再细读具体实现。

衡量抽象是否有效，可以问两个问题。

- 去掉所有可选功能，普通助手还能否独立完成一次带工具调用、审批和历史记录的对话？
- 新增语音输入、定时提醒或另一种 Agent 工作模式时，是否必须在通用队列和推理循环里增加该功能的专属判断？

优先让已有能力方便复用。当前不追求通用任务平台、第三方插件市场、动态加载或热更新，也不为每个模块都引入 Trait。

## 已确定的分层

| 层级 | 负责什么 | 不需要知道什么 |
| --- | --- | --- |
| dogo-ai | 一次模型推理，处理请求、响应和流式协议 | 会话、项目和产品功能 |
| dogo-agent | 驱动单个 Agent 循环，处理模型回复、工具结果和消息配对 | SQLite、桌面窗口和具体业务模式 |
| dogo-harness | 为 Agent 提供会话、工作环境、运行控制和授权保障 | 问候语、定时计划等具体业务规则 |
| 功能插件 | 提供触发条件、专属状态和交互 | 宿主内部的队列锁、数据库表和模型请求拼装 |
| 应用装配层 | 选择并注册已编译的功能，连接客户端与服务端 | 插件内部的业务算法 |

依赖方向为应用装配层引用插件和 Harness，插件通过宿主公开能力工作，Harness 不反向引用具体插件。客户界面也遵循相同边界。

**功能插件和 Agent 能力分属两个层次。** 插件扩展 DogO 本身，可以只提供界面，也可以同时提供服务端逻辑。MCP、Skill、工具由 Harness 在运行时管理，供助手使用。插件可以贡献这些能力，但注册不等于授权。现有的参数检查、审批和权限复核仍然有效，详见[工具调用策略](工具调用策略.md)。

## Harness 保留的七组能力

下面是职责地图，便于讨论代码归属。无需先把现有目录全部改名。

```text
dogo-harness/
├── agent/      内置执行身份与主线预设
├── session/    会话管理
├── project/    项目与工作空间
├── runtime/    Agent 运行管理
├── context/    上下文组装
├── tools/      工具与权限
└── events/     事件订阅
```

| 能力 | 宿主保留的职责 | 现有代码入口 |
| --- | --- | --- |
| agent | 单一执行身份、指令、模型偏好和工具配置 | [agent](../../crates/dogo-harness/src/agent) |
| session | 创建会话、历史读写、恢复及对话分支关联 | [session](../../crates/dogo-harness/src/session)、[会话存储](../../crates/dogo-storage/src/sqlite/conversations.rs) |
| project | 项目与工作目录绑定、隔离、访问边界、写回前的版本校验 | [project](../../crates/dogo-harness/src/project)、[workspace](../../crates/dogo-storage/src/workspace) |
| runtime | 运行提交、排队、取消、暂停、恢复、追加指令、分工和资源上限 | [RunService](../../crates/dogo-harness/src/runtime/mod.rs)、[调度器](../../crates/dogo-harness/src/runtime/turn/supervisor/mod.rs) |
| context | 汇总指令、历史和补充材料，按权限与预算裁剪 | [推理准备](../../crates/dogo-harness/src/runtime/turn/step/inference.rs)、[上下文窗口](../../crates/dogo-harness/src/context/window.rs) |
| tools | 工具发现和路由、MCP、Skill、授权、审批、审计及结果回传 | [tools](../../crates/dogo-harness/src/tools) |
| events | 传递运行状态、正文增量、工具进度及结束原因，让外部能按运行观察 | [Agent 事件](../../crates/dogo-agent/src/event.rs)、[当前宿主接入](../../crates/dogo-harness/src/events/mod.rs) |

## 当前功能归属

| 功能 | 插件或应用负责 | Harness 负责 |
| --- | --- | --- |
| [每天首次打开 DogO](../../plugins/greeting)与[定期执行](../../plugins/scheduler) | 触发时间、来源和投递目标 | [投递去重、权限校验、排队与完成回传](会话触发与插件接口.md) |
| [历史压缩](../../plugins/compression) | 提供压缩实现 | 判断何时整理、自动收短工具结果、控制原文回看 |
| [对话树](../../plugins/conversation-tree) | 分支导航、并排阅读和变更选择 | 创建分支、复核范围、校验版本和写回 |
| [桌面操作](../../plugins/computer-use) | 标准版集成 Cua Driver 与操作预览 | 权限复核、审批、取消、审计与结果状态 |
| [小柚](../../plugins/companion) | 仅在独立体验构建中装配陪伴功能 | 沿用运行和工具边界 |

以下能力由 Harness 直接管理，关闭触发插件后仍可使用。

- 用户给出目标和主任务权限。[调度器](../../crates/dogo-harness/src/runtime/turn/supervisor/mod.rs)负责自动分工、独立复核、临时执行和交付判断。
- 复盘根据已有任务的证据提出个人策略候选。宿主管理项目外的策略版本。「指令与调度」中的开关和外部编辑共用同一份规则文件，进行中的任务沿用原规则。
- 观察者可以展示进度。授权检查、断点保存和用量记录由执行路径完成，不能依赖某个观察者是否启用。

## 复用运行入口

- [提交入口](../../crates/dogo-harness/src/runtime/submit.rs) 已有后台执行、等待结果和恢复路径。[队列](../../crates/dogo-harness/src/runtime/queue.rs) 已处理同会话顺序和并发限制。可以先复用这些实现。
- [计划任务](../../plugins/scheduler/server.rs) 已将触发时机与正常会话提交分开，是判断功能边界的好例子。
- [运行入口](../../crates/dogo-harness/src/runtime/worker.rs)使用唯一的 DogO 执行身份。调度、复核与临时执行共享用户上限，插件不能配置执行身份。
- [桌面管道](../../apps/server/src/api/pipe.rs)由服务事件唤醒。外部 Rust 模块可以直接按一次运行订阅[运行事件](../../crates/dogo-harness/src/events/run.rs)。事件广播不保存完整历史，断线后重新读取快照。

当前调用方式如下。

```rust
let run = service.run(conversation_id, RunRequest::new("检查报告"))?;
let mut events = run.subscribe();
let result = run.wait().await?;
```

丢弃句柄不会取消工作。明确停止、暂停、恢复、审批和重新接回运行的语义见[统一调用入口](../architecture.md#统一调用入口运行句柄与事件)。

## 编译期插件与改动范围

[服务端装配](../../apps/server/src/plugins/mod.rs)根据编译特性和运行开关加载已编译的能力。[桌面构建](../../apps/desktop/build.sh)选择 Swift 源码和随包资源。新增可执行代码需要重建对应端。[extensions](../../extensions) 主要用于模板打包，后续工具贡献方案见[工具体系与插件演进](工具体系与插件演进.md)。

| 改动目的 | 预期审查范围 |
| --- | --- |
| 修改某个插件的规则或界面 | 该功能目录和测试 |
| 增删编译期插件 | 功能目录、应用注册入口和必要构建声明 |
| 新增普通工具 | 现有工具模块与注册表，或 MCP 配置 |
| 调整通用运行、权限或历史规则 | 对应核心模块与回归测试 |

如果一次普通功能修改涉及核心循环、通用队列、审批或存储结构，审查时先问缺少哪项公共能力、哪些现有功能会受影响、关闭该功能后普通对话是否仍可工作。以这个标准约束改动范围，避免为尚未出现的需求提前增加抽象。

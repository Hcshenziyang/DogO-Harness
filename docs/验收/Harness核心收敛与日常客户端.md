# Harness 核心收敛与日常客户端

## 日常范围

[桌面构建](../../apps/desktop/build.sh)、[Web 本地入口](../../apps/web/serve.py)和[静态资源构建](../../resources/build_assets.py)默认使用 `minimal`。桌面服务使用 `--no-default-features`，Swift 只编译基础客户端，Web 的产品组件清单为空。即使连接启用了插件的服务，最小客户端也不展示对应面板。

| 保留 | 暂停日常维护，留在 Full |
| --- | --- |
| 助手与模型、单助手对话、项目与历史、Skill 和 MCP | 多助手协作、交付检查与返工、经验复用、记忆与笔记 |
| 任务队列、引导、暂停、恢复、取消、当前会话执行记录 | 计划任务、全局运行监视、用量面板 |
| 文件工具、命令审批、进程管理、变更记录、安全写回、Markdown | 交互式终端、变更审阅面板、HTML 预览 |

日常包保留数据，不加载插件后台任务。历史流程只读，停用后不可继续依赖插件的操作。需要操作待审改动、恢复协作或运行原有计划时，先核对任务和授权，再用包含对应功能的构建打开。保留源码不代表开放能力。

## 代码位置

1. [服务端](../../apps/server/src/plugins/mod.rs)按编译结果和启动配置装配插件，只有协作实际启用时才向运行服务提供流程策略。核心 crate 不再从外部路径编译插件，也不声明协作或交付特性。[分层测试](../../apps/server/tests/layers.rs)检查这两条约束。
2. [受理](../../crates/dogo-harness/src/runtime/submit.rs)检查恢复请求的节点。[普通对话](../../crates/dogo-harness/src/runtime/turn/mod.rs)跳过任务图查询，经单助手循环执行工具。宿主保留授权交集、并发、模型事件、计量、取消和文件写回。
3. [协作](../../plugins/collaboration/runtime)实现规划、委派和阶段控制。[交付](../../plugins/delivery/runtime)实现验收、复核和返工。两者通过[回合策略接口](../../crates/dogo-harness/src/runtime/turn/policy.rs)接入。它们在服务进程中运行，适用于受信任的内置代码。
4. 后续整理已将[产品开关](../../apps/server/src/plugins/features.rs)移到服务端，[桌面源码](../../apps/desktop/Sources)按职责分组。工作流与权限数据、子回合状态、历史投影和客户端数据模型仍然共用。记忆工具按 Harness 的 `memory` 特性编译。当前边界不提供第三方插件隔离或热加载。

## 构建与恢复

在 macOS 的项目根目录执行。每次使用新的输出目录，避免覆盖已验收的应用。测试使用临时数据库、本机模拟模型与独立项目。

```sh
mkdir -p target
out=$(mktemp -d "$PWD/target/core-check.XXXXXXXX")
DOGO_RELEASE=1 zsh scripts/build-profile.zsh minimal "$out/minimal"
DOGO_RELEASE=1 zsh scripts/build-profile.zsh full "$out/full"
DOGO_BROWSER_TESTS=1 zsh scripts/verify-profiles.zsh "$out/minimal" "$out/full"
```

直接构建服务时，Cargo 默认编译完整功能用于回归。仅需核心时运行 `cargo run --locked -p dogoharness --no-default-features`。桌面和 Web 的构建选项与服务启动配置分开处理。最小服务会拒绝配置中显式请求的缺失插件。个人数据目录的 `.env` 优先于进程环境。

已有产物位于 `target/core-dist/`，如重新构建，将下方路径换成新目录。第一条命令在独立数据目录中试用完整桌面，第二条只启动完整 Web 前端，另需按 [Web 说明](../../README.md) 启动已启用所需功能的 HTTP 服务。切换日常版本前先结束正在运行的任务并退出应用。恢复某一项功能时，可以在 Full 上只开启对应的 `DOGO_FEATURE_<标识>`，其余保持关闭。详见[插件清单](../../plugins/README.md)。

```sh
DOGO_DATA_DIR="$PWD/target/demo-full" DOGO_FEATURES=full target/core-dist/full/DogO.app/Contents/MacOS/DogO
DOGO_BUILD=full python3 apps/web/serve.py
```

## 后续复验 · 核心与桌面目录收敛

- 十项产品开关随配置测试一起移到[服务端](../../apps/server/src/plugins/features.rs)。Rust 组装方给 `RunService::new` 传入 [RunOptions](../../crates/dogo-harness/src/runtime/mod.rs)，不再从 Harness 的 `Config` 读取产品清单。原有环境变量、HTTP 与桌面管道协议保持不变。
- [协作插件](../../plugins/collaboration/runtime/policy.rs)独立维护每个助手回合的规划纠错与汇总重试。审查状态和必读文件共用一个可选集合，空集合仍需裁决。授权、审批、候选文件隔离和写回检查仍由核心执行。
- 桌面最小版收录 35 个宿主 Swift 文件，Full 额外收录 17 个插件文件。两种构建均核对编译清单、Markdown 资源和签名。Web 源码与插件资源哈希未变，见 [Web 目录整理待办](../规划/Web客户端目录整理.md)。
- 工作区 140 项、最小 Harness 53 项、最小服务 7 项、仅协作服务 11 项、插件探针和资源测试通过。原有功能表测试已转到服务端。九个服务插件分别编译通过，格式和 Clippy 通过。
- 临时构建通过 C1 至 C6、浏览器、重启和 Full 的 512 种启动配置。macOS 最小窗口验证了项目隔离、Skill、审批、排队与恢复，Full 窗口验证了插件入口、协作和变更审阅。仅使用临时数据与模拟服务，本次未重新安装日常应用，也未重跑下方旧版的 56 × 56 构建矩阵。

本次日志和两份源码清单存于 `target/verification/responsibility-50c62947f14ed93b/`。下方是此前首次安装最小版的记录。

## 日常最小版首次验收

| 范围 | 实测结果 |
| --- | --- |
| 源码与依赖 | 工作区 138 项通过，含 10 项服务集成与 3 项分层测试。无默认特性的 Harness 54 项、服务单测 5 项、插件探针、资源 6 项和双工具示例通过。格式与 Clippy 通过，覆盖最小、仅协作、默认和全特性配置 |
| 发布包 | Minimal 源码指纹前缀 `c9a42cbff7b32c4e`，Full 为 `220e50c707f33e15`。两者本机签名与哈希通过。构建后 Full 的输入仅更新了插件说明文档，程序源码一致。最小包无插件 Swift 源和 Web 组件，默认 Web 服务也不提供组件文件 |
| [核心场景](../../apps/server/tests/minimal_acceptance.py) | 最小包、Full 关闭插件均通过 C1 至 C6，覆盖历史、模型切换、审批与撤权、项目隔离、文件冲突、排队、暂停、引导、取消、断线重连、Skill、MCP 及旧计划停用 |
| [插件矩阵](../../apps/server/tests/plugin_matrix.py) | 56 种源码组合各验证 56 种启动配置，共 3,136 项通过，包含缺失插件拒绝启动。Full 另测 512 种服务端开关组合全部通过 |
| [组合与恢复](../../apps/server/tests/optional_flow.py) | 协作和交付的四种开关组合通过。只读咨询不能获得文件写入或命令工具。服务重启保留已完成节点和交付检查，Full → Minimal → Full 保留历史 |
| 客户端 | Chromium 验证最小包拒绝可选组件，Full 可重新启用。macOS 隔离窗口实测最小版项目切换、同名文件隔离、Skill、审批允许与拒绝、排队、暂停和恢复。Full 复验监视、终端、协作、记忆与变更审阅。桌面安装、更换与降级保护通过 |
| 本机应用 | 项目目录及 `/Applications` 的 DogO 0.2.0 均与最小发布包一致。两份旧应用已备份并解压核验。安装后默认能力与插件清单均为空，显式请求 Full 在打开数据库前失败。临时会话在新旧版本间切换后标题一致 |

本机旧包归档在 `target/dogo-backups/before-minimal.YFRUUXUo/`，`installed.zip` 对应系统应用，`project.zip` 对应项目目录。验证日志在 `target/verification/core-c9a42cbff7b32c4e/`。这两个目录均为本机构建产物，清理 `target/` 会将其移除。

本轮仅使用隔离数据和本机模拟服务。未接入个人账户、真实模型或个人数据库，未做 Developer ID 公证或穷举全部构建组合。

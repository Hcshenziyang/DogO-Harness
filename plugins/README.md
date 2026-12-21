# DogO 插件开发

macOS 日常构建默认附带 Vision OCR。Web 和显式 minimal 构建不带产品插件。直接用 Cargo 构建服务默认编译支持的插件，启动后按配置挂载。

## 从一个普通插件开始

以[用量统计](usage/server.rs)为例，选择唯一的小写下划线标识。只创建有实际实现的文件。

1. **声明功能。** 在[功能表](../apps/server/src/plugins/features.rs)添加标识。在[服务端 Cargo 清单](../apps/server/Cargo.toml)声明同名 feature，并加入默认构建。额外依赖按需启用。
2. **挂载服务。** 在 `plugins/<id>/server.rs` 定义 `PluginSpec` 和 `install`，在[装配入口](../apps/server/src/plugins/mod.rs)用同名 `cfg` 注册模块及 `SPEC`。只把整项功能必需的插件列入 `depends_on`。后台任务参考[计划任务](scheduler/server.rs)，使用宿主取消信号并登记任务句柄。
3. **接入桌面。** 将 SwiftUI 组件放入 `desktop/`，在[构建脚本](../apps/desktop/build.sh)、[功能枚举](../apps/desktop/Sources/Plugins/ClientFeatures.swift)和[组件登记表](../apps/desktop/Sources/Plugins/PluginRegistry.swift)登记。引用组件时用 `#if DOGO_PLUGIN_<大写标识>` 保护，展示前检查 `ClientFeatures.isVisible`。
4. **接入 Web。** 在 `web/<id>.js` 导出组件，按需添加同名 CSS。在[功能表](../apps/web/public/features.js)、[加载清单](../apps/web/public/plugins.js)和[打包清单](../resources/build_assets.py)登记。通过 `pluginModule(id)` 取组件，缺失时保留基础操作，保存表单时保留不可见字段。
5. **补测试。** 更新[服务矩阵](../apps/server/tests/plugin_matrix.py)、[桌面可见性](../apps/desktop/tests/ClientFeaturesTests.swift)及[浏览器测试](../apps/web/tests/minimal_client.cjs)。分别验证启用、关闭、移除源码，覆盖旧请求、后台任务退出和重新启用后的数据恢复。

管理路由只在桌面管道或管理授权 HTTP 中挂载。两端检查 `/api/capabilities` 的功能、已挂载插件和本地组件。注册插件不授予助手权限。任务仍走运行服务，宿主负责审批、作用域、撤权复核、取消和安全写回。

### 流程扩展

[固定助手委派](../crates/dogo-harness/src/runtime/turn/step/delegation.rs)由 Harness 提供。工具声明、目标名单、单次只读咨询和子会话记录不依赖插件。关闭协作不会撤销已有的委派授权，禁止委派请关闭主助手的「委派子任务」。流程策略可用 `delegate_group` 接管需要隔离编排的整批调用，返回 `None` 时由宿主处理。

[服务端装配](../apps/server/src/plugins/mod.rs)只向已启用协作的运行服务注入 [Collaboration](collaboration/runtime/mod.rs)。普通管理插件无需实现[回合策略](../crates/dogo-harness/src/runtime/turn/policy.rs)。分工、工具组合与重试规则放在协作插件，交付检查由[交付插件](delivery/runtime/mod.rs)绑定到相应子回合。模型并发、事件和计量经宿主执行。禁止从 Harness 引用插件源码。

## 能力边界

| 插件 | 单独启用及组合限制 |
| --- | --- |
| [vision](vision) | macOS 本机 OCR，通过 RunOptions.image_tool 注入只读处理器。模型只可按当前上下文的图片编号调用，宿主负责会话隔离、策略和审计。禁用后不影响原生视觉模型和历史附件 |
| [html_preview](html_preview) | 仅桌面预览，按本地编译结果和功能开关展示，无服务端路由 |
| [usage](usage)、[monitor](monitor) | 提供统计及全局监视，核心保留原始用量和当前任务状态 |
| [scheduler](scheduler) | 普通任务可独立提交，流程任务另需协作 |
| [terminal](terminal) | 交互终端可移除，核心保留前台 Shell 和后台进程管理 |
| [memory](memory) | 提供记忆、笔记及模型工具，宿主控制读写范围、版本和上下文预算 |
| [change_review](change_review) | 只提交文件版本和保留段，关闭后仍可读变更记录，待确认文件不会自动发布 |
| [experience](experience) | 按历史起草技能或固化已完成的角色，需用户确认，不继承工具授权 |
| [collaboration](collaboration) | 提供临时角色、规划和任务图，可独立执行只读流程。隔离并行委派、可写协作和独立审查还需交付插件 |
| [delivery](delivery) | 可单独检查回复文本。独立审查人、协作验证和返工另需协作 |

## 构建、验证与关闭

完整构建与跨版本复验使用[双构建脚本](../scripts/build-profile.zsh)和[验收脚本](../scripts/verify-profiles.zsh)，命令见[验收记录](../docs/验收/第五至七阶段-最小与完整构建.md)。下列单端命令在仓库根目录执行。Web 输出路径须为空或不存在。桌面构建会更新 `target/desktop-build/` 中的签名内容，验证时使用临时源码副本。

```sh
cargo build --locked -p dogoharness --no-default-features --target-dir target/minimal
cargo build --locked -p dogoharness --target-dir target/full
DOGO_BUILD=minimal python3 -B resources/build_assets.py web target/web-minimal
DOGO_BUILD=full python3 -B resources/build_assets.py web target/web-full
DOGO_BUILD=full zsh apps/desktop/build.sh

cargo test --locked -p dogoharness --test layers
cargo test --locked -p dogoharness --features test-probe --test web_flow plugin_registry
python3 -B apps/server/tests/plugin_matrix.py --binary target/full/debug/dogoharness
python3 -B apps/server/tests/optional_flow.py target/full/debug/dogoharness
python3 -B resources/tests/resources_test.py
DOGO_TEST_WEB_ROOT=target/web-minimal node apps/web/tests/minimal_client.cjs
DOGO_TEST_WEB_ROOT=target/web-full node apps/web/tests/minimal_client.cjs
```

测试组件 `probe` 仅在显式编译 `test-probe` 时可供集成测试使用。两种发布包均排除它。

桌面 `DOGO_BUILD` 默认是 `standard`，只带 Vision。Web 默认为 `minimal`，显式 `minimal` 排除全部产品插件。`full` 要求组件齐全，`auto` 用于按现有源码装配的开发测试。单独编译服务端插件可用 `--no-default-features --features usage`。

运行时用 `DOGO_FEATURES=minimal` 或 `full` 选择基础配置。单项覆盖如 `DOGO_FEATURE_USAGE=1`，设为 `0` 并重启即可停用。显式请求未编译的服务端插件会阻止启动。停用不清空用户数据。移除源码前先停用相关功能并核对待处理任务。

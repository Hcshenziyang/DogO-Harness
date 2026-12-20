# Web 客户端目录整理待办

**状态为暂缓。** 本轮只调整 Harness、服务端和 macOS 目录。Web 继续沿用现有入口、目录、构建和加载方式。

## 下次整理范围

[当前静态站点](../../apps/web/public)有 17 个 JavaScript 文件。以下是建议归属，实际迁移前先核对导入关系。保留入口和外部配置文件的位置，避免影响本机服务与静态托管。

| 建议位置 | 现有文件 | 职责 |
| --- | --- | --- |
| 站点根目录 | `index.html`、`config.json`、`style.css`、`app.js` | 启动、资源路径和界面装配 |
| `core/` | `api.js`、`ui.js` | 请求、事件连接和通用界面工具 |
| `chat/` | `messages.js`、`run-trace.js`、`handoff.js`、`delegations.js`、`changes.js` | 消息、执行记录、历史交接与变更展示 |
| `workspace/` | `projects.js`、`sidebar.js`、`workbench.js` | 项目、侧栏和工作台 |
| `settings/` | `agents.js`、`mcp.js`、`tool-settings.js`、`skill-templates.js` | 助手、工具和技能配置 |
| `features/` | `features.js`、`plugins.js` | 能力判断和组件加载 |

## 实施顺序

1. 先整理依赖较少的通用模块，再整理聊天、工作台和设置。每组都检查静态导入、页面入口和事件绑定。
2. 最后处理组件加载。同步检查[资源构建](../../resources/build_assets.py)对清单文件的定位、动态导入的相对路径和插件样式路径。构建输出中的 `plugins/` 继续存放可选组件，源码仍在 [plugins](../../plugins) 下对应的 `web/`。
3. 检查[本机服务](../../apps/web/serve.py)、[资源测试](../../resources/tests/resources_test.py)、[浏览器测试](../../apps/web/tests/minimal_client.cjs)及[双构建验证](../../scripts/verify-profiles.zsh)引用的路径。保持 API、数据格式、权限和默认最小配置不变。

## 验收条件

- [ ] 默认启动和静态发布都可打开，模块、样式和配置无加载错误。
- [ ] 最小构建没有可选组件，连接完整服务时也不加载它们。普通会话、项目切换、审批、运行控制和历史恢复正常。
- [ ] 完整构建只展示已启用、已挂载且本地存在的组件。组件缺失时基础操作和已有草稿仍可用。
- [ ] 资源测试和两种构建的浏览器回归均通过，再更新[架构导航](../architecture.md)。

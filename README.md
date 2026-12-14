# DogOHarness

SwiftUI 客户端和 Web 前端共用 Rust 的模型适配、工具、任务调度与 SQLite 存储。桌面多个窗口通过私有管道连接同一后台进程。网页通过本机 HTTP 和 SSE 获取会话进度。六阶段验收记录见 [DELIVERY.md](DELIVERY.md)。

## macOS 原生客户端

macOS 14 及以上。源码开发需要 Command Line Tools、Rust 和 Cargo。构建优先使用项目内的 `target/toolchain/rust/bin`。`./DogO.command` 构建并打开开发版。首次安装可直接运行以下命令。

```sh
./desktop/build.sh
./desktop/install.sh --import
open /Applications/DogO.app
```

新版将 `.env`、SQLite、模型连接和各窗口草稿存放在 `~/Library/Application Support/DogO-Harness`。可通过绝对路径 `DOGO_DATA_DIR` 改变目录。`--import` 仅在目标目录不存在时复制本项目的旧数据，保留原件。迁移前先结束旧任务。省略参数可全新安装。后续重复安装不覆盖数据，也不会操作 `~/Library/Application Support/DogO`。无模型时可先进入全局模型面板添加连接。

`LLM_API_URL` 的路径以 `/chat/completions` 结尾时使用 Chat Completions，其余路径使用 Responses。两种网关均可搭配本机 oMLX。先启动 oMLX，将 `http://127.0.0.1:8000/v1/models` 返回的模型 ID 写入 `DOGO_OMLX_MODEL`，端口由 `DOGO_OMLX_PORT` 指定，默认 8000。配置后本地助手成为启动默认助手。模型名以 `omlx/` 开头时，Rust 去掉前缀，只访问本机回环地址，不携带远程密钥。客户端显示本地流式回复，支持停止生成。

只使用本地模型时，`.env` 只需设置 `DOGO_OMLX_MODEL`。使用非默认端口时再设置 `DOGO_OMLX_PORT`。删除或注释示例中的三个 `LLM_` 配置项即可，无需提供网关密钥。如果旧助手选用的模型已移除，发送消息时会提示到助手设置中重新选择。

Command + N 新建会话，Command + F 搜索当前列表的标题和对话正文，回车发送，Shift 加回车换行。点击回形针把不超过 40 KiB 的 UTF-8 文本插入草稿，发送前可以修改。点击旧提问下方的铅笔，将它放入空草稿，重新发送会追加一轮。切换接收助手时，默认只交接可见问答。要保持会话仅在本机推理，请全程使用本地助手，并注意委派目标和外部工具的配置。

⌘⇧N 打开独立窗口，⌘J 打开任务中心。消息支持 Markdown 标题、列表、引用、表格、代码块、链接和原文切换。历史按 30 轮向前加载。可分别开启早期记录摘录与按编号重读、项目笔记共享。笔记只注入当前项目中拥有实际读取权限的助手。

### 全局模型配置

在「助手与工具 → 全局模型」查看已配置的模型。创建或编辑助手时，只在「模型」下拉框选择。远程 API 地址、密钥和订阅授权均由本机 DogO 统一管理。桌面和 Web 通过 `GET /api/models` 读取同一份列表，接口返回模型引用、显示名和可用思考档位。

- **DeepSeek 与其他 API 网关**沿用 `.env` 的 `LLM_API_URL`、`LLM_API_KEY`、`LLM_MODEL`。同一网关的其他模型填入 `LLM_MODELS`，用逗号分隔。添加其他供应商用 `LLM_PROVIDERS` 和对应的 `LLM_<名称>_API_URL`、`_API_KEY`、`_MODELS`。同名上游模型会按连接分别显示。完整示例见 [.env.example](.env.example)。
- **本机 oMLX** 使用 `DOGO_OMLX_MODEL`，同一服务的其他模型可列入 `DOGO_OMLX_MODELS`。
- **ChatGPT 订阅**在「全局模型」中点击「使用 ChatGPT 登录」，在系统浏览器授予 DogO 订阅推理权限。授权成功后打开助手设置即可选择账号返回的模型。也可在本机执行 `DogO.app/Contents/MacOS/dogoharness --login-chatgpt`；Web 用户在运行后端的机器执行同一命令。DogO 通过官方 Responses 接口发送上下文，自行执行已授权的 Skill、MCP 和命令审批。[官方接入文档](https://developers.openai.com/siwc/token-sharing-open-source)
- **断开订阅**可在「全局模型」中操作，或运行 `dogoharness --logout-chatgpt`。DogO 将订阅凭据保存在 `~/.config/dogoharness/chatgpt/` 的仅用户可读写文件，自动续期。桌面与 Web 以同一系统用户运行时共享此授权。
- **Grok** 支持 API Key。设备授权入口需要 xAI 为 DogO 注册的客户端 ID。使用 [xAI 公开授权端点](https://auth.x.ai/.well-known/openid-configuration) 完成设备登录、模型发现和刷新。请核对 [API 计费](https://docs.grok.com/console/billing) 与 [订阅模型权益](https://docs.grok.com/build/agents-window/models-and-pricing)。登录成功本身不能证明推理费由订阅承担。
- **自定义连接** 在全局模型面板配置地址、密钥、模型列表、限流后的备用模型、每百万 Token 的输入输出价和月度额度。凭据使用数据库旁的 `.connections` 私有目录存储，文件权限 0600。运行中禁止替换连接。模型请求遇到限流或可重试网关错误会先重试，再按设置切换同供应商的模型。上游没有返回用量时会标明估算。费用按配置单价计算。Token 额度按完成请求统计，并发或最后一次请求可能超出上限。

### 配置日常编码助手

在「助手与工具」新建或编辑助手。身份、模型、技能、权限、协作一次保存，任一设置发生版本冲突时保留整个编辑草稿。MCP 连接仍在独立面板管理。角色模板只为新建助手填入职责和建议权限，保存前可调整。

| 入口 | 用法 |
| --- | --- |
| 模型 | 选择全局模型、思考档位或快速回复。快速模式使用适配器提供的最低档和简短回复指令，实际延迟由服务决定。没有匹配档位时仅精简回复。DeepSeek 的 Chat Completions 会按所选档位传递思考参数，并在同环境的工具循环续传推理字段。[DeepSeek 思考模式](https://api-docs.deepseek.com/guides/thinking_mode/) |
| 输入框的模式菜单 | 临时切换本次主助手的模型、快速模式或思考档位。发送后恢复默认值。流程参与者维持各自设置。 |
| 上下文 | 默认仅在执行助手、模型引用、服务地址和工作目录关联相同的情况下续传工具历史。可改为仅对话正文或仅本轮。正文仍可能包含助手主动引用的代码。历史轮数指本轮之前的用户回合数。输入预算按规范化后的指令、消息和工具定义的字节数估算，不等于供应商 Token 数。 |
| 任务预算 | 优先移除最早的完整历史回合，必要时省略长工具结果中段。用户输入超限时明确报错。只影响模型请求，本地记录保留。主助手的模型调用上限覆盖整个流程，子助手另受自身上限约束，各自都不能超过服务总限制。 |
| 技能 | 可自动发现、只列所选、固定载入或关闭。按名称绑定到助手，在当前目录解析。输入框菜单列出本轮可用的技能，点击插入 `$名称`。关闭技能发现后，普通读文件权限依然独立生效。 |
| 进行中 | 侧栏列出正在运行和排队的任务，点击可切换到相应会话处理审批。完成后展开「任务执行记录」查看实际执行人、模型、思考配置、输入大小、协作交接和文件改动区域。 |

### 试跑一个协作流程

1. 建两位开发助手、一位只读审查助手和一位主助手。填写各自职责，按需分别选模型。主助手需要委派权限。要写回项目，主助手和实际改文件的开发助手都需要读写权限。
2. 在主助手的「协作」页限定成员。选择「主助手自动拆分」，或在「手动编排」里依次添加开发 A、开发 B 和审查。取消两位开发助手的只读选项，只给 B 勾选「与上项并行」。此时 A 和 B 同时开始，审查等待两份改动合并。
3. 选好项目、工作目录和主助手，在输入框打开「协作流程」后发送。可选共享最近最多 3 轮可见问答，合计不超过 8 KiB。跨模型流程会把目标、共享正文、前序结论发给参与模型，请先核对成员和服务。
4. 在「任务执行记录」查看依赖、负责人、阻塞原因、历史尝试和变更。任务运行中可追加、编辑待执行步骤、回答提问或停止单项。验证命令可在主助手的协作配置中填写，需提前授权。

桌面「协作 → 流程模板」按名称保存、复制和导入成员及步骤，重新解析本机授权成员。网页助手设置支持编辑、复制流程数组。模板不会授予任何权限。普通发送不会启动预设工作流。

#### 并行与合并规则

- 每轮最多 8 项。`depends_on` 使用从 1 开始的前序编号，空数组表示独立。省略时按顺序或 `parallel` 并行组运行。无关步骤不等待整个组。可按步骤选择同一项目关联的不同仓库。
- 工作副本包含本地未提交文本。可选在临时仓库内为各项创建独立 Git worktree、分支和提交，不改变原仓库的索引和分支。过滤链接、二进制、超过 2 MiB 的文件及常见凭据和构建目录，最多 20,000 项、64 MiB。可创建目录、删除、移动、重命名及修改文本。
- 互不重叠的改动自动合并。冲突可交给指定助手，只接受冲突文件的修复并要求再验证。需要审查变更的只读步骤和最终主助手须独立调用 `review_changes`。拒绝、要求修改、普通文本或验证失败都会阻止写回。可用 `block_merge` 报告阻塞。
- 可选在验证和审查通过后仅生成预览。任务记录内可以逐文件或逐段应用和撤销。外部改动会阻止覆盖。多仓库发布逐项复核权限和基线，中途失败尝试撤回本批修改，保留外部冲突现场。多文件替换不具备断电原子性。
- 版本记录覆盖内置文本工具和协作发布。终端、Shell 或外部 MCP 的副作用需独立核对。预览与撤销不会还原外部工具副作用、文件属性和所有父目录。

接口沿用 `POST /api/conversations/{id}/turns` 的 `workflow: true`。助手设置中 `preferences.auto_split: true` 启用自动规划，关闭时使用 `preferences.workflow`。手动配置示例中第二项与第一项同组，第三项等待合并。请替换为已授权的助手 ID。

```json
{
  "auto_split": false,
  "teammates": [2, 3, 4],
  "workflow": [
    {"agent_id": 2, "task": "修改解析函数", "read_only": false},
    {"agent_id": 3, "task": "补充边界测试", "read_only": false, "parallel": true},
    {"agent_id": 4, "task": "检查实现和测试，有阻塞问题时调用 block_merge", "read_only": true}
  ]
}
```

### 桌面命令审批

在「助手与工具」的「工具权限」中开启「申请执行本地命令」，再选择一个带工作目录的项目。默认逐条询问。勾选「自动放行当前目录查询」后，完整匹配的 `pwd`、`ls`、`ls -a`、`ls -l`、`ls -la`、`ls -al` 会直接执行系统自带程序。项目权限页还可配置隔离环境内的完整命令白名单。执行记录中的 `approval` 显示 `automatic` 或 `manual`。助手发起需要审批的 `run_command` 后，对话中会列出完整命令、工作目录和接收结果的助手。点击「允许这一次」仅批准当前请求。点击「拒绝」或等待五分钟，命令不会执行。切换到别的会话后，可以在原会话继续审批。可临时允许当前任务、会话或项目目录重复执行相同命令，在项目权限页手动撤销。修改策略会使临时授权失效。

普通手动审批的宿主命令可访问当前用户权限内的其他文件。项目可强制启用隔离执行。macOS 使用 sandbox-exec，Linux 使用 bwrap，缺少隔离能力时拒绝执行。隔离命令禁用网络并限制文件访问。白名单和流程子任务只用隔离执行。子任务需要父子双方同意命令或 MCP，MCP 仍在独立进程中运行。主助手可申请后台服务，用户可从项目终端查看持续输出、发送输入和停止进程。命令权限撤销、服务关闭时会回收相关进程。

「项目权限 → 前台命令执行环境」可选 `docker:python:3.13-alpine`、`vm:实例名`（Multipass）或 `ssh:主机别名`。目标需提供 Linux sh、base64、timeout。Docker 仅使用现有镜像并关闭容器网络。SSH 需要预先配置非交互登录和可信主机密钥。验证主机与实例属于可信测试环境后再批准，远端可访问自身资源和网络。每次执行均需确认，只发送清单中指定的普通文本。返回输出，不同步远端写入。传输中断后需人工核对远端结果。

### 长任务与恢复

任务中心支持全局筛选和定位、停止、暂停、恢复并追加步骤。服务重启后不会重放已发出但结果未知的操作。可复用基线和设置一致的已完成步骤。重复失败会要求模型调整计划，无进展时停止。连续相同工具失败三次会中止。

计划绑定会话、助手、目录与可选协作流程。可选一次、周期（最短一分钟）或现有文本文件内容变化。仅服务在线时调度，重启合并补跑一次，未完成的同一会话不会堆积新计划。计划入队、模型请求、命令和审批沿用普通任务规则。移除计划不会自动停止已入队任务。

`DOGO_RUN_SLOTS` 默认为 4，每个项目可调并发和优先级。队列等待每 30 秒提高一级，单会话按提交顺序执行。模型另受 `DOGO_MAX_MODEL_CONCURRENCY` 和助手的并发、Token、时间及步骤限制。

### 构建与发布

`./desktop/package.sh` 将已构建应用打包，输出到 `target/packages`。本地包有 `-local` 后缀。应用菜单可检查更新，可选每日首次启动时自动检查。仅正式安装至 Applications 的 Developer ID 版本可自动安装匹配架构、团队签名、应用标识、系统评估和版本号的发行包，下次启动生效。

[GitHub Actions](.github/workflows/ci.yml) 在推送和 PR 时验证，推送与应用版本一致的 `vX.Y.Z` 标签后才执行正式发布。`release` 环境需要 `DOGO_CERTIFICATE_BASE64`、`DOGO_CERTIFICATE_PASSWORD`、`DOGO_SIGN_IDENTITY`、`DOGO_APPLE_ID`、`DOGO_TEAM_ID` 和 `DOGO_APP_PASSWORD`。本机可用 `DOGO_RELEASE=1`、`DOGO_SIGN_IDENTITY` 和已有的 `DOGO_NOTARY_PROFILE` 构建签名包。没有证书时不会发布本地包。

### 桌面测试

在 macOS 项目根目录运行 `zsh tests/check-desktop.zsh`，会依次执行 Rust 和集成测试、重建应用、校验签名并运行 Swift 测试。需要已安装的 Rust、Swift 和 Python 3。设置 `DOGO_BROWSER_TESTS=1` 可加入浏览器验证。真实本机模型和钥匙串验证默认关闭。具体结果与剩余工作见[桌面与协作改进记录](DESKTOP_PROGRESS.md)。

构建应用后，可用以下命令测试桌面管道、模型路由、工具回传、草稿恢复和会话持久化。测试使用临时数据库。

```sh
cargo test --locked --test web_flow desktop_model_routing
swiftc -module-cache-path target/desktop-swift-cache desktop/Models.swift desktop/MCPProfile.swift desktop/Service.swift desktop/Workspace.swift tests/Desktop.swift -o target/desktop-tests
target/desktop-tests
```

需要验证真实本地流式推理时，在 oMLX 启动后运行 `TEST_OMLX_MODEL=Qwen4-35B-A3B-oQ4e-mtp target/desktop-tests`。请按本机模型 ID 替换变量值，非默认端口可同时设置 `TEST_OMLX_PORT`。该用例使用独立临时目录，关闭远程网关，验证多次增量更新、停止回复、重新发送和工具回传。测试会在临时工作目录批准一次完整匹配的 `pwd`，再验证按描述及按名称加载工作区 Skill。设置 `TEST_MCP_KEYCHAIN=1` 可同时测试钥匙串保存、重连及清除测试条目。

## 运行 Rust 服务与 Web 端

准备支持 Rust 2024 edition 的 Rust 和 Cargo。首次配置时，在项目根目录运行 `cp .env.example .env`，已有 `.env` 时直接编辑。下面用 DeepSeek 举例。

```dotenv
LLM_API_URL=https://api.deepseek.com/responses
LLM_API_KEY=your_api_key
LLM_MODEL=deepseek-flash
```

`LLM_API_URL` 填完整的 Responses 或 Chat Completions 接口地址，例如自建网关的 `https://gateway.example/v1/responses`。`LLM_MODEL` 和 `LLM_API_KEY` 分别填这个网关的模型名和密钥。在第一个终端加载配置并启动后端。

```sh
set -a
source .env
set +a
cargo run
```

在第二个终端，从项目根目录启动静态前端。它只依赖 Python 3 标准库。

```sh
python3 web/serve.py
```

浏览器打开 <http://127.0.0.1:5173> 即可对话。两个服务都监听本机。改动页面后直接刷新即可，也可以将 [web/public/](web/public/) 整个目录交给其他静态服务器托管。

后端默认地址是 `http://127.0.0.1:8787/api`。修改 API 端口时，在后端设置 `DOGO_API_PORT`，并把前端的 `apiBaseUrl` 改为新的 API 基址，再重启两个服务。模型密钥只在后端配置。[前端配置文件](web/public/config.json)

修改网页端口时，例如用 `python3 web/serve.py --port 8080`，在后端将 `DOGO_WEB_ORIGINS` 设为 `http://127.0.0.1:8080`。多个允许来源以逗号分隔。使用同源反向代理时，`apiBaseUrl` 可以填 `/api`。代理转发请求时使用后端的本机 Host，后端的允许来源填浏览器实际访问的来源。

默认 Web 不开放命令审批和管理路由。按需为后端设置随机 `DOGO_WEB_ADMIN_TOKEN`（至少 32 位，无空格），所有 HTTP 路由随即需要 Bearer 认证。仅在可信本地站点输入管理令牌，避免配置不可信来源。管理模式在任务中心提供审批、依赖、修改选择、计划、模型、项目权限、终端和 Skill。macOS 钥匙串、系统菜单、应用更新与原生多窗口由桌面管理。

## HTTP API

用 `curl http://127.0.0.1:8787/api/agents` 可以直接读取助手列表及 `default_agent_id`。前端通过 [api.js](web/public/api.js) 调用同一组 JSON 接口。会话路由如下，助手设置和 MCP 路由见下文。

| HTTP 路由 | 请求和响应 |
| --- | --- |
| `GET /api/conversations?agent_id={id}` | 获取该助手当前负责的会话列表，返回 `{"conversations":[...]}`。 |
| `GET /api/conversations?participant_agent_id={id}` | 获取该助手曾经完成过回合的会话。可叠加项目条件。 |
| `GET /api/projects`、`POST /api/projects` | 列出项目，或用 `{"name":"DogOHarness","workspace_root":"/path/to/dogoharness"}` 创建项目。工作目录可省略。 |
| `GET /api/conversations?agent_id={id}&search={text}` | 在指定范围搜索会话标题和可见问答，排除内部工具记录。 |
| `GET /api/conversations?project_id={id}` | 查看这个项目下所有助手的会话。同时传入 `agent_id` 可缩小到一个助手。 |
| `POST /api/conversations` | 发送 `{"agent_id":1,"project_id":2}`。返回 `id`、`default_agent_id`、`project_id` 和 `title`。省略项目时创建无项目会话。 |
| `POST /api/conversations/{id}/turns` | 发送 `{"message":"你好"}` 入队。可选 `agent_id` 指定助手，`workspace_id` 指定目录，`workflow: true` 启动流程，`inference` 携带本轮 `model`、`effort` 和 `quick`。可选 `request_id`，同一会话重复提交相同内容返回原回执，内容改变返回 409。受理后返回 202 和 `run_id`、`duplicate`。 |
| `GET /api/conversations/{id}/progress` | 返回 `turns` 和 `last_failure`，供页面轮询。 |
| `GET /api/conversations/{id}/messages` | 接受 `limit`、`before`，返回会话、消息、进度和可选的 `earlier` 游标。 |
| `GET /api/conversations/{id}/events` | SSE 推送变化的进度和完成版本，断线重连时重新发送快照。 |
| `GET /api/tasks` | 管理模式任务中心。POST 新建计划，PUT 更新项目资源。 |
| `POST /api/conversations/{id}/runs/{run}/pause` | 在步骤边界暂停。对应的 `resume` 可携带 `extra_steps`。 |
| `GET /api/conversations/{id}/runs/{run}/graph` | 任务图与执行尝试。POST 支持追加、编辑、反馈和停止。 |
| `GET /api/conversations/{id}/runs/{run}/changes` | 按文件查看完整差异。POST 提交版本及保留的变更段。 |
| `POST /api/conversations/{id}/messages` | 发送同样的消息体，等待这个回合完成后返回会话快照。 |
| `DELETE /api/conversations/{id}/turns/{turn}` | 停止指定回合或撤回排队消息，返回 204。 |
| `PATCH /api/conversations/{id}` | 发送 `{"title":"新标题"}` 改名，或 `{"default_agent_id":2}` 交接给另一位助手。返回更新后的会话。 |
| `DELETE /api/conversations/{id}` | 删除会话，返回 204。仍有待处理回合时返回 409。 |

## 助手和会话历史

侧栏可以新建、切换和编辑助手。每个助手有自己的模型 ID、指令和可编辑的私有记忆（最多 4000 个字符）。同一助手的多个会话共用这些设置，各自保留聊天历史。所有助手共享模型并发额度，每个模型引用使用全局配置中的对应连接。首次启动或升级时，程序用 `LLM_MODEL` 初始化「默认助手」，更早版本未指定助手的会话归入该助手。

会话有一个默认助手。发送时可以临时点名其他助手，只改变这一轮的执行者。要交接后续工作，在已打开会话的菜单中选择接手助手。当前项目和聊天历史继续共用。例如，A 起草后，临时点名 B 审查，下一轮仍默认交给 A。通过会话菜单交接给 B 之后，普通发送由 B 处理。

入队时记录执行者 ID。交接对之后受理的普通消息生效，此前已排队的回合继续交给当时选中的助手。后台开始执行时才读取该助手的设置。该回合的工具循环沿用相同的模型、指令和私有记忆，已经排队的下一条消息在开始时读取最新配置。指令和记忆通过 Responses 的 `instructions` 或 Chat Completions 的系统消息传入，每条持久化消息记录本轮执行者 ID，页面据此显示实际回复者的名字。其他助手接手时，仅交接可见问答，原始工具记录与内部推理字段不会传过去。没有来源标记的历史也只沿用正文。用户消息上的 `agent_id` 表示该轮的接收助手。升级时，旧消息的署名来自会话原先的助手。

`GET /api/agents` 列出助手，`POST /api/agents` 创建助手。`GET /api/agents/{id}` 返回完整设置，保存时用 `PUT` 提交设置及读取时的 `revision`。其他标签页保存了该助手，或助手自己更新了记忆，编辑窗口会提示版本变化并保留当前输入。提交旧版本返回 409。创建会话时省略助手 ID 会使用默认助手。查询会话列表时省略所有筛选条件会列出默认助手的历史。

点击「新建对话」打开空白页，发送第一条消息时才创建会话。左侧「历史会话」可以切换回来继续聊，标题默认取自第一次成功对话的提问。标题旁的「⋯」可以交接、重命名或删除会话。

不同会话可以同时进行。在同一标签页可以连续发送多条消息，后端按会话顺序执行。可以撤回排队消息，也可以停止正在回复的回合。停止后会继续下一条，已经发出的外部工具操作可能仍会生效。关闭标签页后，已受理的消息仍会执行。重新打开会话可以看到进度，服务重启会保留 SQLite 历史，把中断的任务和原队列标记为「已中断」，不会自动重放。每个数据库同时由一个 DogO 服务调度。

最近一次失败的原因和原文可在接下来的 5 分钟内从多个页面查看。该会话下次成功入队会清除这条提示，进程最多保留 64 个会话的失败记录。

可用 `DOGO_MAX_MODEL_CONCURRENCY` 设置同时请求模型的上限，默认 2。等待工具时会释放模型名额。`DOGO_MAX_UNFINISHED_TURNS` 控制所有会话合计可以受理的回合数，包含运行和排队中的回合，默认 16。达到上限时，新提交返回 HTTP 503，网页保留输入供稍后重试。

SQLite 文件默认保存在启动目录的 `dogoharness.sqlite3`，可以通过环境变量 `DOGO_DB_PATH` 指定文件路径。`conversations` 表每行是一段会话，`messages` 表按顺序保存用户消息、助手回复、工具调用和工具结果。一轮成功后统一写入。[src/conversation/](src/conversation/) 定义内存中的会话和消息操作。[src/store/](src/store/) 管理 SQLite 连接，按会话、助手、工具分开读写。

## 项目与内置工具

一个会话有共享历史、一个可交接的默认助手，以及可选的固定项目。按助手浏览可区分「当前负责」和「曾经参与」，按项目浏览则列出项目中的会话。首次发送时确定项目，换项目会开启另一段对话。助手的模型、记忆和 MCP 授权随助手跨项目使用。

创建项目时可填写本机已有目录的绝对路径，也可留空，只用项目组织会话。有目录的项目可以使用助手已开启的文件工具。同一助手在两个项目里读取 `README.md` 时，分别读取两个根目录下的文件。无项目和无目录项目的会话都可以正常聊天，工具清单中会省去文件工具。

升级时，原有会话保留为无项目会话。旧版助手的文件授权限定在单个目录；升级会关闭原有读写开关。要继续处理这些文件，请用原目录创建项目，在助手设置中重新开启需要的权限，再为它们新建会话。

在侧栏选定助手，打开内置工具设置。每个助手初始只开启 `echo`。其他工具按需分别授权。

| 工具 | 开启后的能力 |
| --- | --- |
| `run_command` | 在桌面项目会话中申请命令执行权限。可选择自动放行当前目录查询，默认关闭。详见[桌面命令审批](#桌面命令审批)。 |
| `delegate_task` | 将任务交给选定的另一位本地助手。子助手在父子共同授权的范围内工作，返回最终答复。默认关闭。 |
| `memory_update` | 更新本助手的完整私有笔记，最多 4000 字符。后续回合读取新笔记。如果执行期间其他会话或用户先改了笔记，本次写入返回冲突。 |
| `search_files` | 读取权限下的字面量检索。`files_only: true` 可按路径筛选，空查询列文件。跳过隐藏项及常见依赖目录，最多 50 项，覆盖不完整时检查 `truncated`。 |
| `read_file` | 读取最多 2 MiB 的 UTF-8 文件，单次返回最多 64 KiB。可指定 `start_line`、`end_line`，从 1 开始且含结束行。 |
| `load_skill` | 在有读取授权的工作区按名称载入 `SKILL.md`。 |
| `write_file` | 按需创建目录并写入 UTF-8 文件，单次最多 64 KiB。替换已有文件前，同一执行者必须在当前任务完整读取它。 |
| `move_file`、`delete_file` | 先完整读取，再以版本校验移动或删除。 |
| `edit_file` | 需读写权限。读取后唯一匹配 `old_text` 并替换为 `new_text`，片段各最多 64 KiB。支持大文件局部修改。 |

在工作区创建 `.agents/skills/<名称>/SKILL.md` 或 `.skills/<名称>/SKILL.md`。同名时优先使用前者。开启读取权限后，模型会看到技能名称和描述，可按任务需要调用 `load_skill`。在消息中写 `$名称` 可直接引用技能。单个文件上限为 64 KiB，每次显式引用的正文合计上限为 16 KiB，超过后仍可按名称读取。 在技能管理器安装或更新带有 `version` 和 `requires` 的技能时，会核对依赖版本、循环引用和原版本。可从成功任务提取草稿，编辑后再安装。

文件工具只使用本次任务选择的工作目录。模型使用相对路径，例如 `docs/note.txt`。文件工具逐级打开授权目录内的路径，拒绝绝对路径、上级目录、符号链接及多重硬链接文件。越界请求会作为工具错误回传给模型。这个目录约束内置文件工具，外部 MCP 使用其进程权限或远端凭据。

文件修改提交前再次核对读取时的内容摘要。检测到外部修改会拒绝写入，并要求重新读取。桌面执行记录保留变更区域摘要，每侧最多 100 行和 8 KiB。外部编辑器不受 DogO 进程内锁约束，最终核对和重命名之间仍有极短的竞争窗口。命令与外部工具引起的改动不在此预览内。

工具调用产生的记忆或文件写入在工具成功时生效。停止回合或后续模型请求失败时，这些已完成的操作仍会保留。取消与文件的最终替换互斥，取消先到时会丢弃临时写入。桌面的「任务执行记录」保留目标文件、命令、目录和已取得的命令输出。中断时仍待审批的命令显示「未执行」，已发出且没有结果的工具显示「结果未知」。

## MCP 服务

在当前助手的侧栏点击「添加服务」。每个助手独立管理绑定、活动连接和工具授权。两个助手可以用相同的服务名连接不同的进程或远端账号。

- **stdio** 使用命令、参数及可选工作目录和环境变量。可以用 `python3` 启动 `examples/mcp_demo.py`。
- **Streamable HTTP** 使用服务地址、可选 Bearer Token 或自定义请求头。运行 `python3 examples/mcp_http_demo.py` 可在本机测试 `http://127.0.0.1:8765/mcp`。

切换助手或刷新页面时，已有服务的工具授权区默认折叠。首次连接或发现新增工具时，对应服务会自动展开。勾选需要的工具，或点「全选」。例如把演示服务命名为 `local`，勾选 `demo_code` 后可在对话中要求助手调用 `mcp__local__demo_code`。同一连接配置重新发现的同名工具沿用已保存的授权。更换连接参数后须重新授权，新增工具默认关闭。远端暂时撤下的已授权工具显示「暂未提供」，仍可取消授权。 可按服务限制并发调用数，健康检查重新读取工具列表。自动重连仅在进程内配置仍可用且非主动断开时尝试。

| 卡片操作 | 效果 |
| --- | --- |
| 断开 | 关闭活动连接、释放连接配置，保留绑定及授权。 |
| 配置并连接 | 在待连接状态补填命令或凭据，连接成功后恢复已勾选的工具。 |
| 重连 / 编辑 | 使用进程内现有配置重新握手，或提交一份新配置。新连接成功后才替换原连接。 |
| 移除 | 关闭连接并删除当前助手的这条绑定和授权。 |

SQLite 保存服务名、传输类型、工具清单和授权。命令参数、环境变量、URL、Token、请求头只用于连接，进程重启后卡片显示「待连接」。桌面端可勾选「在钥匙串中记住连接配置」，重启后点击「重连」即可恢复。未保存时可点击「配置」重新输入。服务菜单可以忘记已记住的配置。标签页之间按助手同步连接和勾选状态。

Agent Loop 在每次请求模型前生成一次工具快照。执行时再次核对权限及当前连接，撤权后拒绝尚未发出的调用。连接参数的摘要用于核对授权，不能识别同一路径上原地替换的可执行文件。命令通过审批后还会再次核对目录关联和命令权限。等待回包时断开，模型会收到「执行结果未知」。内置 `echo`、`read_file` 和声明了 `readOnlyHint: true` 的 MCP 工具可并行，服务设置 `supports_parallel_tool_calls` 可显式允许整个服务并行。每批结果按调用顺序回传，单次 MCP 调用的超时为 30 秒。

工具接口以 `/api/agents/{id}` 为前缀。

| 路由 | 操作 |
| --- | --- |
| `GET /tools`、`PUT /tools` | 读取或保存助手的内置工具开关。保存时携带读取到的 `revision`。 |
| `GET /mcp/servers`、`POST /mcp/servers` | 查看绑定，或提交服务名与连接参数进行首次连接。 |
| `PUT /mcp/servers/{binding}`、`DELETE /mcp/servers/{binding}` | 按绑定 ID 重新配置并连接，或移除绑定。 |
| `POST /mcp/servers/{binding}/disconnect`、`POST /mcp/servers/{binding}/reconnect` | 断开，或复用进程内已有的配置重连。 |
| `PATCH /mcp/servers/{binding}/tools` | 用 `{"revision":1,"tools":{"mcp__local__demo_code":true}}` 修改指定项。空更新或重复勾选保留当前版本，提交旧版本返回 409。 |

stdio 子进程继承基础环境和显式填写的变量，使用配置的工作目录解析相对路径。Streamable HTTP 支持 JSON 与 SSE 响应。

## 工具委派和独立子会话

普通单次委派沿用父子工具权限交集。默认仅一级。需进一步咨询时，主助手和发起咨询的子助手都要开放第二层。下一层为只读，拒绝循环。主助手等待期间会释放模型并发名额。

B 成功后，A 收到子会话 ID、执行助手 ID 和最终答复，再决定如何回答用户。父会话里只有 A 的回复署名；展开委派记录可查看 B 的独立对话。父回合被停止时，仍在执行的子任务会一起取消；已经完成的子记录会保留，删除父会话会一并清理。可读写的委派和同一响应中的并行委派都使用独立副本。出现文件变更时须先通过主助手审查才能写回。普通委派在同一轮只建立一张任务图。

## 沿一个回合读源码

从 [api/mod.rs](src/api/mod.rs) 的 `AppState::run_queue` 开始。它从队列取出一条用户消息，串起三个步骤：

1. [store/conversations.rs](src/store/conversations.rs) 的 `load` 按会话 ID 读出共享历史和项目，返回 `(Conversation, SaveCheckpoint)`。后台任务另外按队首的执行者 ID 加载助手。
2. [agent_loop/mod.rs](src/agent_loop/mod.rs) 组装 `TurnContext`。一次 `run_turn` 追加一条用户输入，固定本轮执行者，循环调用 [step.rs](src/agent_loop/step.rs) 的 `run_step`。每个 Step 获取工具快照并调用模型一次：工具结果加入历史后进入下一步，最终正文结束本轮。委派会为子助手另建上下文和历史，运行它自己的 Turn。
3. [api/turns.rs](src/api/turns.rs) 的 `finish` 在队列锁内检查取消状态。成功时把会话和保存起点交回 `save_turn`，在同一事务中保存新增记录及实际执行者，再通知等待方。

## 测试

`cargo test` 使用临时 SQLite 和本机模拟服务测试完整对话流程。[并行协作测试](tests/parallel_flow.py) 用同步等待验证两个请求确实重叠，并检查副本、合并、撤权、取消与冲突恢复。要同时运行双标签页回归，在 Node.js 可加载 `playwright` 且已安装 Chromium 的环境运行 `DOGO_BROWSER_TESTS=1 cargo test`。也可用 `PLAYWRIGHT_CHROMIUM_EXECUTABLE` 指定本机 Chromium 或 Edge 的可执行文件。

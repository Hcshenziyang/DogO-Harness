# DogOHarness

SwiftUI 客户端和 Web 前端共用 Rust 后端的模型适配、工具调用、会话队列和 SQLite 存储。桌面应用通过标准输入输出管道通信，Web 前端通过本机 HTTP 访问共享路由。内置命令审批只走桌面管道。

## macOS 原生客户端

在 macOS 14 或更高版本安装 Command Line Tools，在项目根目录配置 `.env`，然后运行 `./DogO.command`。构建脚本优先使用项目内的 `target/toolchain/rust/bin`，也可以使用系统 PATH 里的 Rust。两者都没有时，`DogO.command` 会调用 Homebrew 安装 Rust，随后构建并打开 `DogO.app`。仅构建时运行 `./desktop/build.sh`。应用从包内启动 `dogoharness --stdio`，无需另开 HTTP 服务。退出时管道关闭，Rust 取消未完成回合并断开 MCP 连接。

应用读取同级目录的 `.env`。修改配置后完全退出并重新打开应用。默认数据库为同级目录的 `dogoharness.sqlite3`，可以通过 `DOGO_DB_PATH` 指定路径。原 Swift 服务的 `~/Library/Application Support/DogO/chats.json` 保持原样，不自动导入。独立 Web 服务有自己的队列，同时运行时请使用不同数据库。

`LLM_API_URL` 的路径以 `/chat/completions` 结尾时使用 Chat Completions，其余路径使用 Responses。两种网关均可搭配本机 oMLX。先启动 oMLX，将 `http://127.0.0.1:8000/v1/models` 返回的模型 ID 写入 `DOGO_OMLX_MODEL`，端口由 `DOGO_OMLX_PORT` 指定，默认 8000。配置后本地助手成为启动默认助手。模型名以 `omlx/` 开头时，Rust 去掉前缀，只访问本机回环地址，不携带远程密钥。客户端显示本地流式回复，支持停止生成。

只使用本地模型时，`.env` 只需设置 `DOGO_OMLX_MODEL`。使用非默认端口时再设置 `DOGO_OMLX_PORT`。删除或注释示例中的三个 `LLM_` 配置项即可，无需提供网关密钥。如果旧助手选用的模型已移除，发送消息时会提示到助手设置中重新选择。

Command + N 新建会话，Command + F 搜索当前列表的标题和对话正文，回车发送，Shift 加回车换行。点击回形针把不超过 40 KiB 的 UTF-8 文本插入草稿，发送前可以修改。点击旧提问下方的铅笔，将它放入空草稿，重新发送会追加一轮。切换接收助手时，默认只交接可见问答。要保持会话仅在本机推理，请全程使用本地助手，并注意委派目标和外部工具的配置。

### 全局模型配置

在「助手与工具 → 全局模型」查看已配置的模型。创建或编辑助手时，只在「模型」下拉框选择。远程 API 地址、密钥和订阅授权均由本机 DogO 统一管理。桌面和 Web 通过 `GET /api/models` 读取同一份列表，接口返回模型引用、显示名和可用思考档位。

- **DeepSeek 与其他 API 网关**沿用 `.env` 的 `LLM_API_URL`、`LLM_API_KEY`、`LLM_MODEL`。同一网关的其他模型填入 `LLM_MODELS`，用逗号分隔。添加其他供应商用 `LLM_PROVIDERS` 和对应的 `LLM_<名称>_API_URL`、`_API_KEY`、`_MODELS`。同名上游模型会按连接分别显示。完整示例见 [.env.example](.env.example)。
- **本机 oMLX** 使用 `DOGO_OMLX_MODEL`，同一服务的其他模型可列入 `DOGO_OMLX_MODELS`。
- **ChatGPT 订阅**在「全局模型」中点击「使用 ChatGPT 登录」，在系统浏览器授予 DogO 订阅推理权限。授权成功后打开助手设置即可选择账号返回的模型。也可在本机执行 `DogO.app/Contents/MacOS/dogoharness --login-chatgpt`；Web 用户在运行后端的机器执行同一命令。DogO 通过官方 Responses 接口发送上下文，自行执行已授权的 Skill、MCP 和命令审批。[官方接入文档](https://developers.openai.com/siwc/token-sharing-open-source)
- **断开订阅**可在「全局模型」中操作，或运行 `dogoharness --logout-chatgpt`。DogO 将订阅凭据保存在 `~/.config/dogoharness/chatgpt/` 的仅用户可读写文件，自动续期。桌面与 Web 以同一系统用户运行时共享此授权。
- **Grok** 可通过 xAI API Key 配置为远程网关。xAI 将公开推理 API 独立计费。DogO 的模型选择器目前只提供 API Key 方式的 Grok。[xAI 模型与计费](https://docs.grok.com/build/agents-window/models-and-pricing)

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
4. 在「任务执行记录」查看分组、交接、文件改动与写回结果。写回后主助手负责验证和回复。需要跑测试时，给主助手开启本地命令申请权限。

Web 端可以在助手设置里勾选「主助手自动拆分任务」，开启工具委派后，在输入框勾选「协作流程」。成员范围、手动编排及冲突版本查看由桌面端提供。普通发送不会启动已配置的流程。

#### 并行与合并规则

- 每轮最多 8 项任务。自动规划消耗一次模型请求，主助手会预留一次汇总请求。各任务共享总步数和模型并发上限，`DOGO_MAX_MODEL_CONCURRENCY` 默认为 2，设为 1 时排队。组内任务看不到彼此的过程，后续组能看到前面各组的合并内容和按计划排列的结论。
- 有读取权限和已选工作目录时，每项任务都在临时目录里操作，基线包括未提交的本地源码。支持 Git 与普通目录，不创建分支、提交或改动暂存区。只处理已有目录下的 UTF-8 文本新增和修改，跳过链接、二进制、大于 2 MiB 的文件及常见依赖、构建和敏感路径（如 `.git`、`.env`）。快照上限为 20,000 项和 64 MiB。没有工作目录时只交接文字。
- 同一文件内容相同的修改去重，互不重叠的改动自动合并。复杂改动可由本机 Git 做三方文本合并，无法判断时保留冲突。子任务不能更新记忆、申请命令、调用 MCP 或再次委派。遇到阻塞性问题可调用 `block_merge` 并附原因。普通审查结论允许继续。
- 全部组成功后统一写回。子任务失败、明确阻止合并、冲突、写回前取消、权限失效或目标文件被外部修改时，停止写回。在桌面「任务执行记录 → 查看未合并的候选版本」可按任务复制已完成的候选文件。临时目录随流程释放，未合并的候选文本保存在本地会话数据库，删除会话会一并清理。
- 写回时逐文件复核并原子替换。中途失败会尝试撤回本批已写文件，若文件又被外部修改则保留现场并列出路径。多文件写回无法保证断电原子性。主助手后续验证失败或此时取消，已写回的文件保留。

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

在「助手与工具」的「工具权限」中开启「申请执行本地命令」，再选择一个带工作目录的项目。默认逐条询问。勾选「自动放行当前目录查询」后，完整匹配的 `pwd`、`ls`、`ls -a`、`ls -l`、`ls -la`、`ls -al` 会直接执行系统自带程序。其余命令仍需手动批准。执行记录中的 `approval` 显示 `automatic` 或 `manual`。助手发起需要审批的 `run_command` 后，对话中会列出完整命令、工作目录和接收结果的助手。点击「允许这一次」仅批准当前请求。点击「拒绝」或等待五分钟，命令不会执行。切换到别的会话后，可以在原会话继续审批。Web 端和委派子任务无法调用这项内置工具。

对于手动批准的命令，Rust 使用当前用户的权限在项目目录启动非交互式 `/bin/sh -c`。命令可以访问项目外的文件，文件工具的读写开关只约束内置文件工具。命令仅继承 `HOME`、`PATH`、`TMPDIR`、`LANG` 和 `CARGO_HOME`，仍可读取当前用户有权限访问的配置文件。标准输出和标准错误各保留前 32 KiB。回合保存后可展开命令记录查看原始输出、错误和退出码。执行超过 60 秒或停止回合时，后端终止本次命令的进程组，已完成的写入仍会保留。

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
| `POST /api/conversations/{id}/turns` | 发送 `{"message":"你好"}` 入队。可选 `agent_id` 指定助手，`workspace_id` 指定目录，`workflow: true` 启动流程，`inference` 携带本轮 `model`、`effort` 和 `quick`。受理后返回 202 空响应。 |
| `GET /api/conversations/{id}/progress` | 返回 `turns` 和 `last_failure`，供页面轮询。 |
| `GET /api/conversations/{id}/messages` | 获取 `conversation`、`messages` 和 `progress`。 |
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
| `write_file` | 在已有目录中创建 UTF-8 文件，单次最多 64 KiB。替换已有文件前，同一执行者必须在当前任务完整读取它。 |
| `edit_file` | 需读写权限。读取后唯一匹配 `old_text` 并替换为 `new_text`，片段各最多 64 KiB。支持大文件局部修改。 |

在工作区创建 `.agents/skills/<名称>/SKILL.md` 或 `.skills/<名称>/SKILL.md`。同名时优先使用前者。开启读取权限后，模型会看到技能名称和描述，可按任务需要调用 `load_skill`。在消息中写 `$名称` 可直接引用技能。单个文件上限为 64 KiB，每次显式引用的正文合计上限为 16 KiB，超过后仍可按名称读取。

文件工具只使用本次任务选择的工作目录。模型使用相对路径，例如 `docs/note.txt`。文件工具逐级打开授权目录内的路径，拒绝绝对路径、上级目录、符号链接及多重硬链接文件。越界请求会作为工具错误回传给模型。这个目录约束内置文件工具，外部 MCP 使用其进程权限或远端凭据。

文件修改提交前再次核对读取时的内容摘要。检测到外部修改会拒绝写入，并要求重新读取。桌面执行记录保留变更区域摘要，每侧最多 100 行和 8 KiB。外部编辑器不受 DogO 进程内锁约束，最终核对和重命名之间仍有极短的竞争窗口。命令与外部工具引起的改动不在此预览内。

工具调用产生的记忆或文件写入在工具成功时生效。停止回合或后续模型请求失败时，这些已完成的操作仍会保留。取消与文件的最终替换互斥，取消先到时会丢弃临时写入。桌面的「任务执行记录」保留目标文件、命令、目录和已取得的命令输出。中断时仍待审批的命令显示「未执行」，已发出且没有结果的工具显示「结果未知」。

## MCP 服务

在当前助手的侧栏点击「添加服务」。每个助手独立管理绑定、活动连接和工具授权。两个助手可以用相同的服务名连接不同的进程或远端账号。

- **stdio** 使用命令、参数及可选工作目录和环境变量。可以用 `python3` 启动 `examples/mcp_demo.py`。
- **Streamable HTTP** 使用服务地址、可选 Bearer Token 或自定义请求头。运行 `python3 examples/mcp_http_demo.py` 可在本机测试 `http://127.0.0.1:8765/mcp`。

切换助手或刷新页面时，已有服务的工具授权区默认折叠。首次连接或发现新增工具时，对应服务会自动展开。勾选需要的工具，或点「全选」。例如把演示服务命名为 `local`，勾选 `demo_code` 后可在对话中要求助手调用 `mcp__local__demo_code`。同一连接配置重新发现的同名工具沿用已保存的授权。更换连接参数后须重新授权，新增工具默认关闭。远端暂时撤下的已授权工具显示「暂未提供」，仍可取消授权。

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

开启助手 A 的 `delegate_task` 后，A 可以把一项明确的任务交给另一位本地助手。B 在本轮选定的工作区用自己的模型和私有记忆工作，内置工具取父任务授权上限与 B 自身授权的交集，执行前复核双方授权。委派不传递命令审批权和独立 MCP 凭据。它的用户输入是 A 写给它的任务说明；父会话的整段聊天不会自动复制过去。第一版支持一级委派，子助手的工具清单中不会再提供委派工具。A 等待时释放模型并发名额。

B 成功后，A 收到子会话 ID、执行助手 ID 和最终答复，再决定如何回答用户。父会话里只有 A 的回复署名；展开委派记录可查看 B 的独立对话。父回合被停止时，仍在执行的子任务会一起取消；已经完成的子记录会保留，删除父会话会一并清理。单次普通委派在当前目录中工作，写入即时生效。同一模型响应中连续多次调用 `delegate_task` 时，DogO 按并行组使用独立副本，成功合并后按调用顺序回传各自结果。

## 沿一个回合读源码

从 [api/mod.rs](src/api/mod.rs) 的 `AppState::run_queue` 开始。它从队列取出一条用户消息，串起三个步骤：

1. [store/conversations.rs](src/store/conversations.rs) 的 `load` 按会话 ID 读出共享历史和项目，返回 `(Conversation, SaveCheckpoint)`。后台任务另外按队首的执行者 ID 加载助手。
2. [agent_loop/mod.rs](src/agent_loop/mod.rs) 组装 `TurnContext`。一次 `run_turn` 追加一条用户输入，固定本轮执行者，循环调用 [step.rs](src/agent_loop/step.rs) 的 `run_step`。每个 Step 获取工具快照并调用模型一次：工具结果加入历史后进入下一步，最终正文结束本轮。委派会为子助手另建上下文和历史，运行它自己的 Turn。
3. [api/turns.rs](src/api/turns.rs) 的 `finish` 在队列锁内检查取消状态。成功时把会话和保存起点交回 `save_turn`，在同一事务中保存新增记录及实际执行者，再通知等待方。

## 测试

`cargo test` 使用临时 SQLite 和本机模拟服务测试完整对话流程。[并行协作测试](tests/parallel_flow.py) 用同步等待验证两个请求确实重叠，并检查副本、合并、撤权、取消与冲突恢复。要同时运行双标签页回归，在 Node.js 可加载 `playwright` 且已安装 Chromium 的环境运行 `DOGO_BROWSER_TESTS=1 cargo test`。也可用 `PLAYWRIGHT_CHROMIUM_EXECUTABLE` 指定本机 Chromium 或 Edge 的可执行文件。

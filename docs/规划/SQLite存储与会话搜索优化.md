# SQLite 存储与会话搜索

## 升级与恢复

[数据库入口](../../crates/dogo-storage/src/sqlite/mod.rs)沿用独占调度锁和单连接。打开后先读 `PRAGMA user_version`，再由[迁移模块](../../crates/dogo-storage/src/sqlite/migrations.rs)按版本顺序升级。超出支持范围的数据库会拒绝打开。结构、回填和版本号在同一事务中提交，外键检查失败时一起回滚。

| 版本 | 处理 |
| --- | --- |
| 0 | 未引入版本号的库或新库。沿用原始初始化，补齐助手归属、检查点、权限等基础结构 |
| 1 | 基础结构已就绪 |
| 2 | 回填公开正文投影，建立搜索同步触发器、侧栏、提问与停止片段索引 |
| 3 | 原图表新增可空预览列，不批量解码旧图 |
| 4 | 增加运行内调度状态和决策事件 |
| 5 | 单一执行身份，移除旧任务图、委派和协作室记录，单独保存恢复权限上限。升级前在数据库旁自动保留私有副本 |
| 6 | 记录主任务、用户指定的继续关系、验收条件与每轮回执 |
| 7 | 清除旧上下文设置、固定载入和调度阈值，保留白名单，归档旧策略文件并保留用户正文 |
| 8 | 新增分支总结与比较的月度用量，按 UTC 月份、来源和模型累加，不持久化分支正文，不计入主任务预算 |
| 9 | 新增 `agent_traces` 与 `supervisor_suggestions`，按运行保存执行轨迹和复盘建议标签。旧消息不重新分类，保留原有消息位置、分支和断点 |
| 10 | 新增调度知识、检索索引、版本与来源记录，以及独立的人工提议表。旧版建议标签和个人策略文件保留 |
| 11 | 取消固定知识分类，保留已有编号、版本和来源，新增任务范围、到期时刻、写入来源、前台暂存与发布记录，重建检索索引 |
| 12 | 增加同一运行内的讨论问答、执行调整关联、复查预约和调度 Agent 私有任务记录 |
| 13 | 增加独立执行者的分工、状态、结果与中断记录 |
| 14 | 增加人工评估状态。已有建议默认待评估 |
| 15 | `agent_tool_settings.web_search` 保存联网搜索开关，空值沿用本机配置。有明确选择时保留该值，缺少有效配置时始终不可用。网关凭据不写入数据库 |
| 16 | 增加设备绑定状态、待发摘要引用、跨设备共享缓存和独立关键词索引。应用导出备份排除这些记录及设备凭据 |
| 17 | 扩展独立分工的状态约束，保留已有记录、旧状态和自增编号 |
| 18 | `run_checkpoints.context_end` 记录原上下文的消息位置上界，`run_checkpoints.resume_position` 记录跨轮恢复时的消息数。`task_rounds.continued_from` 记录调度 Agent 所选的来源运行，唯一索引防止重复接续 |
| 19 | `supervisor_knowledge_history.updated_at` 记录每版经验的写入时间。旧记录该列为空，经验库显示来源任务的时间，不把升级时间当成更新时间 |

现行版本为 19。从 v18 升级时，服务先在数据库旁的 `pre-v19-<UUID>/` 创建并校验[私有数据库副本](../../crates/dogo-storage/src/sqlite/backup.rs)。跨版本升级只在第一步前保存一次，例如从 v9 升级保存到 `pre-v10-<UUID>/`。副本仅含 SQLite 数据。应用内备份范围见[本地数据管理](项目与会话管理.md#使用方式与边界)。

v19 的[写入时间触发器](../../crates/dogo-storage/src/sqlite/supervisor/knowledge/library.sql)只在记录新版本时填写时间，旧条目的来源、范围和有效期保持不变。[本机经验库](../../crates/dogo-storage/src/sqlite/supervisor/knowledge/library.rs)对旧条目和人工导入的经验同样检查授权、来源和内容。人工修订使用 `manual_edit`，沿用原来源、使用范围与有效期。修改或删除已共享的条目时，旧版会进入同步撤回流程，手工修改的正文不自动外发。应用内导出的备份和恢复暂存库仍会清除私有经验及历史，详见下文的备份边界。

每次启动仍会回收中断的运行，补齐失败历史。再次打开当前版本不会重建搜索投影。今后的增量迁移需同步更新版本号、升级路径和测试。新增结构不可仅放进首次建库函数。

[恢复](../../crates/dogo-storage/src/sqlite/backup.rs)先复制到独立目录并核对摘要，在临时副本上升级符合基线结构的旧备份，校验完整性、外键和目标结构后才保留当前数据快照并切换。原备份不会被改写。普通备份只在生成 SQLite 在线副本时持有连接，复制文件、计算摘要和检查副本均在释放连接后进行。

## 任务对话与执行记录

[讨论存储](../../crates/dogo-storage/src/sqlite/discussions.rs)按运行保存 `run_discussions`。讨论无需占用原消息位置。历史和进度按运行绑定问答，执行要求通过序号关联 `run_steering`。在允许读取历史时，调度端最多补入同一环境、会话和身份下前序已交付运行的最近 6 条公开问答，和当前已答讨论一起按 36 KiB 预算保留最近内容。不会自动回传到执行者。

[`discussion_agents`](../../crates/dogo-storage/src/sqlite/discussions/workers.rs) 以运行和讨论为联合外键，记录各独立分工的授权范围、状态和结果。执行记录按 `discussion_agent:<id>` 隔离。公开进度展示编号、分工、理由、工作区类型、进展及状态。终态可提供经检查的公开摘要和受阻说明，私有结论、工具证据和清单不会自动公开。应用内备份移除这张表内的记录。

`supervisor_boards` 只在同一主任务、同项目、同工作区、同授权范围及允许同环境历史时跨轮复用。空对象阻断较早版本的回填。应用内备份保留讨论，清理私有任务记录。

- 调度开启时，成功交付的 `messages` 只追加用户问题、补充和调度 Agent 的答复。执行 Agent 的工具交换和中间正文按 `run_id` 与执行分工记录在 [`agent_traces`](../../crates/dogo-storage/src/sqlite/supervisor/trace.rs)，不参与搜索、分支复制和普通追问。原运行恢复读取 `run_checkpoints`。
- 管理端 `timeline=true` 按原消息位置投影[暂停记录](../../crates/dogo-storage/src/sqlite/tasks/continuation.rs)，同一位置可显示多条，不写入 `messages`。[跨轮恢复](../../crates/dogo-storage/src/sqlite/recovery.rs)只读取原上下文，交付时在会话末尾追加，保留后来提交的消息。续办创建独立断点。
- `run_steps` 保留步骤和工具审计。桌面时间线通过会话、运行和步骤 ID 查询获准的[命令回执](../../crates/dogo-storage/src/sqlite/transcript.rs)。控制请求、执行推理及后台复盘分别计量。对话页的前台调用统计不计入复盘与实验。
- `supervisor_states` 保存本轮调度快照，`supervisor_events` 保存分工与决策记录。提供过的知识编号、版本和调度者主动采纳的编号、理由分别记录。原有 [`supervisor_suggestions`](../../crates/dogo-storage/src/sqlite/supervisor/lessons.rs) 保留来源运行、策略版本与经校验的预设建议标签。

## 调度知识与授权

[调度知识表和视图](../../crates/dogo-storage/src/sqlite/supervisor/knowledge/install.sql)独立于公开消息的搜索投影。知识写入由[本地存储](../../crates/dogo-storage/src/sqlite/supervisor/knowledge.rs)核对来源、操作和版本，在同一事务内完成整批变更。

| 数据 | 用途 |
| --- | --- |
| `supervisor_knowledge` | 有效版本、自定类别、主题、正文、标签、关联、任务范围、到期时刻和最近一次更新的来源运行。 |
| `supervisor_knowledge_pending` | 前台按运行及用户指令版本暂存的变更、预分配编号、到期时刻和依赖版本。只供当前运行预览。 |
| `supervisor_knowledge_publication` | 标记本轮暂存结果为 `pending`、`published` 或 `discarded`。 |
| `supervisor_knowledge_terms` | [倒排索引](../../crates/dogo-storage/src/sqlite/supervisor/knowledge/recall.rs)。英文按词匹配，中文按相邻双字匹配，主题和标签的权重高于正文。索引随知识写入更新。 |
| `supervisor_knowledge_history`、`supervisor_knowledge_sources` | 分别保存变更历史和所有来源。`origin` 区分前台 `foreground` 与后台 `reflection`。更新、合并继承已有来源。遗忘或被合并的条目清除旧版正文、主题、标签和关联，保留操作与版本记录。 |
| `supervisor_proposals` | 新增工具、改造内置工具和修改 Harness 核心的人工提议。与知识编号分开，不进入自动检索。 |
| `supervisor_proposal_reviews` | 按提议编号保存人工评估状态。查询和改动时核对来源运行的可见性，删除提议时级联清除。 |

`supervisor_knowledge_runs` 与 `supervisor_visible_knowledge` 对照当前授权和全部来源。须开启调度与复盘、允许「对话和工具记录」，并匹配项目、工作目录、执行身份、模型连接范围与策略版本。来源被用户明确纠正、移出原范围、含未知执行结果或策略实验时，相关知识不供召回。删除、脱离或重新打开已结束的来源运行时，存储层会清除相应的失效知识与提议。旧有验收结果不会替代当前任务的证据。

[前台写入](../../crates/dogo-storage/src/sqlite/supervisor/knowledge/pending.rs)在暂存时检查权限、类别、正文和版本。当前运行可在保存点中预览变更，其他任务仍读取已提交的知识。写入公开答复时在同一事务重查用户指令、作用范围、期限和依赖版本。若校验失败会丢弃暂存，已完成的任务仍可交付。取消、失败、中断、脱离会话或用户改口时清理旧暂存。常规后台复盘直接在授权检查通过后提交。

`task_id` 为空时，同一授权范围内的其他主任务可检索。非空时还须匹配主任务编号，不能通过更新、关联或合并扩大适用范围。`expires_at` 为 Unix 秒，空值表示没有预设到期时间。前台按暂存时间计算到期时刻，后台按写入时间计算。更新和合并可重设保留时长，省略时沿用目标条目的原到期时刻。到期后不再召回；存储层按需清理到期正文、旧版本内容和检索词，保留到期回执。没有到期时间的条目仍会受遗忘、撤权和来源校验约束。

检索优先匹配主题、标签和正文，命中不足时可补充少量近期条目。复盘优先查看本轮实际采用的同版知识。每次最多返回 6 条，合计约 10 KiB。仅统计主动采纳的编号和版本，同一运行多次引用只计一次。详情见[调度复盘](../architecture.md#复盘与经验)。

**备份边界**　应用内导出和恢复均会清除私有执行轨迹、调度快照、候选关联、预设建议、知识正文与索引、暂存与发布状态、来源与版本历史、人工提议和评估状态，以及调度事件里的已提供和采纳编号、版本、采纳理由。公开答复、工具步骤、其余决策审计、验收回执和已收紧的权限仍会保留。升级前自动保存的私有原库副本不执行上述清理。见[备份实现](../../crates/dogo-storage/src/sqlite/backup.rs)和[授权与存储回归](../../crates/dogo-storage/src/sqlite/supervisor/knowledge/tests.rs)。

## 可见正文搜索

[正文投影](../../crates/dogo-storage/src/sqlite/search.rs)只接受用户与助手的消息。字符串正文直接提取，数组仅取 `output_text` 和 `refusal` 中的对应文字。不同片段各占一行，避免跨片段产生匹配。工具调用、输出、图片、系统消息和私有推理不进入正文投影。搜索范围仍包含标题。

- `message_search` 按会话、消息和片段组成主键。插入、正文修改、删除、分支复制、停止片段替换和事务回滚与原消息保持一致。历史回填和触发器共用同一视图。
- 写入时执行 SQLite 的 `lower`，检索使用 `instr`，保留原有中文单字、任意子串、ASCII 大小写和字面量 `%`、`_`。匹配不到时仍可能遍历公开正文，普通索引无法直接定位任意子串。
- 一万条消息的实际执行计划使用 `conversations_sidebar` 按归档和排序字段选会话，相关子查询按 `message_search` 主键中的会话编号定位，未产生额外排序。
- 首次升级会增加回填时间与磁盘占用，后续写入需要维护投影。连接锁内保留一致性所需的读写，历史 JSON 解析和新增消息序列化尽量在锁外执行。总结只读取分叉后的记录。

## 分页与按需读取

| 接口 | 默认行为 | 继续读取 |
| --- | --- | --- |
| `conversations` | 80 条，最多 200 条，按置顶、更新时间、ID 降序 | 将响应中的 `next` 做 URL 编码后作为 `after`。切换搜索词、项目或归档范围时重置 |
| `conversations/{id}/messages` | 最近 30 轮，最多 100 轮，按用户主问题分界 | `before=earlier`。引导消息不单独占一轮 |
| `conversations/{id}/runs` | 最近 20 个回合，每回合最近 40 步 | 回合用 `run_limit` 和 `before_run=earlier_run`，最多 100 个。指定 `run_id` 后按 `limit`、`before`、`since` 读步骤，最多 200 步 |
| `conversations/{id}/runs/{run}/steps/{step}/result` | 管理端展开超过 4 KiB 的结果时加载，列表只给 `result_bytes` | 使用 `offset=next`，每段最多 64 KiB，按完整 UTF-8 字符截断 |
| `conversations/{id}/images/{digest}` | 按会话和摘要定位，每次最多读取 768 KiB | `offset` 为已解码的原始字节数，累计达到 `total` 时结束。缩略图传 `preview=true` |

新上传的图片大于 128 KiB 时复用校验阶段已解码的像素，最长边缩至 200 像素，保持旋转方向，仅保存小于原图的预览。旧图或缺少预览时按片读取原图。模型和分支仍使用原始摘要及原图。运行详情始终验证会话、回合和步骤归属。

侧栏独立维护搜索和已展开的页。最近使用的会话及项目来源按 `chat_id` 查询，对话树按 `branch_group` 分页补齐。切入运行中的支线时直接按当前归档范围获取分支关系，侧栏搜索和追加分页无需重查整棵树。Markdown 最终稿按原始字节复用解析结果，NSCache 设定 48 项、2 MiB 估算成本预算，流式文本仍增量解析。

## 是否启用 WAL 和全文检索

本轮保留单连接和子串搜索。[对照测试](../验收/桌面通信与存储性能.md)覆盖四个助手同时写入和万条消息无命中。仅启用 WAL 无法分开同一把应用锁。若实际库增长后控制请求或搜索接近目标上限，先用相同场景核对等待与持锁分布，再测试单写连接配合有界读连接。评估 FTS5 时应保留短词和子串回退，并验证删除、修改与隐私边界。

设置 `DOGO_DIAGNOSTICS=1` 时，`DOGO_DB` 每次释放连接后记录调用文件与行号、等锁和持锁微秒数、SQL 条数、SQLite PROFILE 累计与最慢语句时长。SQLite PROFILE 的计时精度约为毫秒，短语句可能显示为 0。不要将其与持锁时间相加。

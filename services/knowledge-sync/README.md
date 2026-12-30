# DogO 经验同步中继

独立 Rust 服务，使用本机 SQLite。仅暴露设备配对和增量交换，不访问桌面数据库或模型。服务器只保存每台设备主动发布的经验摘要、人工提议、版本及撤回标记。所有管理操作通过 SSH 登录后的本机命令完成。

## 编译与启动

在本目录运行。这里有自己的 Cargo 工作区和锁文件。

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

用独立低权限账户运行，提前创建仅该账户可访问的私有目录。将 `DOGO_SYNC_DB` 设为该目录内 SQLite 文件的绝对路径。管理命令也需使用同一个账户和数据库。服务启动时收紧新文件权限，已有文件的权限由管理员负责。

```sh
export DOGO_SYNC_DB=/var/lib/dogo-sync/knowledge.sqlite3
dogo-sync serve
```

服务固定监听 `127.0.0.1:17864`。在现有 HTTPS 反向代理上只转发以下两个 POST 路径，保留 Authorization 和 Content-Type。启用请求频率和大小限制，不要记录认证头、请求体、响应体或查询参数。公网端点可以统一增加前缀，转发时去掉前缀。

| 内部路径 | 认证 | 请求上限 |
| --- | --- | --- |
| `/v1/pair` | 一次性配对码 | 1 KiB |
| `/v1/sync` | 设备 Bearer 令牌 | 512 KiB |

## 添加与撤销设备

```sh
dogo-sync pair-code personal mac-a
dogo-sync devices personal
dogo-sync revoke "$DEVICE_ID"
```

1. `pair-code` 的首个参数是共享库名，第二个是便于识别的设备标签。每台电脑单独执行一次。同一用户需要共享的电脑使用同一个库名。库名用 1–64 个英文字母、数字、点、下划线或连字符。
2. 通过私密渠道将配对码交给目标设备。客户端以 JSON `{"code":"…"}` 向配对端点提交。配对码限 10 分钟内使用一次，并发兑换也只有一个成功。成功返回 `device_id`、`vault_id` 和只展示一次的 `token`。配对码和令牌均使用 32 个随机字节，服务端只保存 SHA-256 摘要。避免把明文放入命令参数、对话、Shell 历史或代码库。
3. `devices` 输出 JSON 数组，仅含设备 ID、标签和撤销状态。令牌丢失或设备退役时，按设备 ID 执行 `revoke`。撤销后该令牌不能继续同步。之前已发布的经验仍在共享库内，已下载的副本也不会被远程擦除。
4. `purge VAULT` 永久删除指定库的设备、未用配对码和全部同步记录。仅用于清理可丢弃的测试库，执行前确认库名。

## 增量交换

请求为 `{"cursor":0,"changes":[]}`。游标起始为 0，空的变更数组表示只获取更新。请求不能指定设备或共享库，服务器在每次 SQLite 事务中核验设备并解析归属。

- 每批最多 32 个不同的 `key`，每条均含 UUID 字符串 `key`、正整数 `version` 和显式 `body`。撤回使用更高版本及 `body: null`。
- 经验正文只包含 `kind`、`topic`、`content`、`tags`、`expires_at`、`scope` 和 `project`。前三项分别限制 64、96 和 800 个字符，标签最多 8 个且每个最多 36 个字符。有效期用 Unix 秒，永久保留用 null。全局经验使用 `scope=global` 和 `project=null`。项目经验使用 `scope=project` 和事先约定的项目别名，格式同库名。
- 共享人工提议须在 `body` 中额外声明 `"record_type":"proposal"`，且 `kind` 只能是 `new_tool`、`builtin_tool` 或 `harness_core`。普通经验省略 `record_type`，禁止使用这三个保留标识。提议沿用相同的内容校验，仅在客户端共享列表供人只读评估，不进入 Agent 经验，不携带执行动作。
- 响应含 `events`、`cursor` 和 `more`。每页最多 64 条，包含来源设备自己的更新，事件带递增的 `seq`、`device_id` 和以上变更字段。设备原子应用整页后持久化返回的游标。若 `more=true` 则继续拉取。更新会替换旧版本，序号允许跳跃。
- 设备只能改写自己发布的记录。同一条记录重复上传相同版本及内容是幂等的，旧版本不覆盖新版本，同版本内容冲突会回滚整批。另一设备使用相同 key 时会作为独立记录保留。客户端按到期时刻停止采用，服务端在该库下一次成功交换时清空过期正文，保留空标记避免旧版本恢复。
- 服务端对未声明字段、常见凭据特征、脚本片段、非法来源及参数执行校验。文本检测不能识别所有业务机密或聊天摘录。客户端仍需在发布前限制内容和范围。各设备获得所属库的全部共享摘要，项目别名仅用于本地筛选，不提供跨用户隔离。不同信任范围使用不同库。
- 常见状态码为 400（请求格式或内容无效）、401（缺少授权、配对码失效或设备已撤销）、409（同版本冲突或游标超前）、413（请求过大）、503（暂时不可用）。成功响应使用 `Cache-Control: no-store`。

TLS 保护传输。SQLite 内的经验摘要是明文，服务端管理员可以读取。数据库和备份均需限制访问。

## 现有 Nginx + systemd 的安装示例

使用独立系统账户 `dogosync`，禁止交互登录。编译结果安装到 `/opt/dogo-sync/dogo-sync`，把 [单元文件](dogo-sync.service) 放在 `/etc/systemd/system`，执行 `systemctl daemon-reload` 和 `systemctl enable --now dogo-sync`。单元创建权限为 0700 的数据目录。将 [管理员脚本](dogo-sync-admin) 安装为 root 所有、0750 的 `/usr/local/sbin/dogo-sync-admin`，它会切换服务身份，自动指定正确的数据库。日常管理使用 `sudo dogo-sync-admin` 代替上文的 `dogo-sync`。

把 [限流设置](nginx-limits.conf) 包含在 http 块中，把 [两个精确路径](nginx-routes.conf) 包含在原有的 HTTPS server 块中。检查 `nginx -t` 后平滑重载。不要把服务端口映射到公网。App 的服务地址是 `https://你的主机/dogo/sync`，不追加协议版本和操作名。未授权的同步请求应返回 401。

## 真实模型验收

仓库根目录运行 `cargo build --locked -p dogoharness`。为一次性空测试库生成两份独立配对码，写入仓库外权限 0600 的临时 JSON 文件，字段为 `endpoint` 和 `codes`（两个字符串的数组）。仅使用测试库，脚本不操作日常会话。模型和同步服务会收到真实请求并可能产生费用。

```sh
python3 -B apps/server/tests/live_knowledge_sync.py --live \
  --model "$MODEL_ID" --effort "$MODEL_EFFORT" \
  --state-dir "$(mktemp -d)" --pair-file "$TEST_PAIR_FILE"
```

默认用同一份数据文件检验规则迁移。可加 `--routing` 改用两份文件，观察首次分工和实际读文件的范围。对照机 C 使用与 B 相同的任务和材料，未接入同步。报告为 `sync-report.json`。测试后只对专门创建的测试库执行 `sudo dogo-sync-admin purge "$TEST_VAULT"`，该操作会永久删除该库的配对码、设备和共享记录。

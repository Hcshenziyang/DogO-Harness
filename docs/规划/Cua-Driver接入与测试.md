# Cua Driver：首轮测试与 DogO 接入方案

当前标准版已接入 [Cua Driver 0.86.0](../../plugins/computer-use/README.md)，精简版沿用原生辅助功能。下文保留独立 Cua Driver 的历史验证。当时的测试系统上，AppKit 和 Chromium 已验证后台读、点、填；Electron 已验证后台读取和控件点击。AppKit 另通过真人并行打字测试。Chromium 真人并行输入、Electron 填值和 macOS 14 未验收。不引入运行时插件加载器，不合并 Cua 的 Rust workspace，不改 `dogo-agent` 循环。

## 首轮预检结果（2026-12-24）

- 环境：Apple Silicon、macOS 27.2.1。使用官方 [`cua-driver-rs-v0.85.0`](https://github.com/trycua/cua/releases/tag/cua-driver-rs-v0.85.0) 预发布版作为测试样本，不把它默认为发行版依赖。
- 下载 macOS arm64 发行归档，只解包到项目 `target/`。归档通过发行页的 SHA-256 校验；`CuaDriver.app` 和 CLI 通过本地严格代码签名验证，App 的签名 Team ID 为 `YCK386LBJ7`。未安装进 `/Applications`，也未改变当前 DogO 设置或系统授权。
- `cua-driver --version` 返回 `0.85.0`。以 `mcp --direct --text-only` 启动临时进程，MCP `initialize` 成功（`2025-06-18`），`tools/list` 返回 52 个工具，包含 `get_window_state`、`click`、`set_value` 和 `run_script`。关闭 stdin 后进程正常退出。**未调用任何操作工具。** `--text-only` 只是禁用图像，不是安全隔离，也不是工具白名单。
- 这只证明样本能启动并说 MCP。**不证明**后台输入、不抢焦点、权限归属、DogO 已接通、macOS 14 兼容或版本可发行。

## 真机准备进度

- 预检后将同一份官方签名 App 安装到 `/Applications/CuaDriver.app`，未覆盖现有安装。安装后再次通过严格签名校验。权限状态检查确认授权主体是 `com.trycua.driver`，目前辅助功能和屏幕录制均未授权，守护进程未运行。未变更系统授权、未改 DogO 配置，也未运行 GUI 操作。
- 原生 AppKit 测试夹具已能构建并通过本地签名校验。运行 `zsh apps/desktop/tests/build-cua-fixture.zsh` 会打印 `target/` 下的产物目录，不会启动窗口。先打开 `DogO Cua target.app`，再打开 `DogO Cua foreground.app`；准备好后在前台夹具点击 **Arm Foreground Watch**。目标侧显示点击数、固定测试值是否写入及成为关键窗口的次数；前台侧显示输入长度、失焦次数和剪贴板是否变化，不读取剪贴板内容。指针是否出现额外位移仍由用户观察。
- **授权后实测（macOS 27.2.1）：** Cua Driver 辅助功能已授权，屏幕录制仍关闭。两个原生夹具已启动。用独立 App 模式的 `cua-driver mcp --text-only` 完成初始化，但只读 `check_permissions` 和绑定目标夹具 PID 的 `list_windows` 都被上游启动权限关卡拒绝（`permissions_pending`）。`--text-only` 不会取消这道关卡。已在此停止，未开启屏幕录制、未读取目标窗口状态、未点击或填值。该结果只针对当前版本的默认独立 App + MCP 路径，不能外推到其他受支持的部署方式。

## 原生 AppKit 遮挡窗口冒烟结果（macOS 27.2.1）

用户手动开启屏幕录制后，Cua Driver `0.85.0` 的独立 App 模式在启动时曾短暂返回 `permissions_pending`；等待只读 `check_permissions` 确认两项权限后，窗口工具可用。整个用例继续使用 `--text-only` 和 `include_screenshot: false`，未请求、保存或上传截图。测试结束关闭本轮启动的守护进程。

| 用例 | 结果 |
| --- | --- |
| 读取被另一个夹具窗口覆盖的目标 | PID 与窗口标题匹配，两个夹具窗口位置、尺寸相同；目标 AX 树返回指定按钮和文本框。 |
| 后台点击按钮 | `click` 走 AXPress，驱动报告发送成功但效果未验证；重新读取目标夹具，计数从 0 到 1，未重试。 |
| 后台填值 | `set_value` 实际走 `synthetic_events`，并非纯 AX 写入；读回确认 11 字符测试值匹配，业务提交仍未验证。 |
| 干扰检查 | 独立 AppKit 监测未收到前台切换事件，前台夹具保持激活，目标成为关键窗口次数仍为 0，剪贴板变更计数不变。未安排真人并行打字或滚动，不能据此认定合成输入不会误投。 |

DogO 适配层必须验证实际交付路径，不能因工具名叫 `set_value` 就把它认作纯辅助功能写入；若无法在执行前限制会干扰用户的路径，该写入能力不默认开放。独立 App 模式可有界等待权限关卡就绪，不能自动重试已发出的写操作。

## AppKit 真人并行打字结果（macOS 27.2.1）

同一版 Cua Driver，用两个完全重叠的自建窗口。用户在前台夹具重新点击 **Arm Foreground Watch**，持续键入 `asdf`；后端只读取该夹具写出的计数和校验结果，不读取前台 AX 文本。目标侧做三轮点击与不同测试值的填入，全部读回确认。三次填值请求期间，前台输入分别增加 **3、3、4** 个字符，序列校验始终通过，前台失焦和目标成为关键窗口的计数均为 0，剪贴板变更计数不变。点击仍走 AXPress，填值仍走后台合成事件。无截图，无 DogO 配置变更；驱动进程已停止。

首次尝试的第一轮写入确认成功，第二轮因 Markdown 解析无法识别已填值字段而中止，未计入通过结果。脚本改用当前快照中结构化 `role`、`label` 和 `element_token`；重启目标夹具后重测，未重试结果未知的写操作。

复现：用 `zsh apps/desktop/tests/build-cua-fixture.zsh` 生成全新的夹具目录，按目标、前台顺序启动两个 App，保持窗口重叠。运行 `python3 -B apps/desktop/tests/cua_parallel.py <夹具目录>`，看到等待提示后重新启动前台监测并连续键入 `asdf` 约 10 秒。脚本无新输入不启动驱动，失焦、校验失败或剪贴板变化则不继续写入。本结果不覆盖滚动、鼠标位移、IME、其他应用或 macOS 14。

## Chromium / Electron 预检

已准备离线本地 HTML 夹具 `apps/desktop/tests/cua-web-fixture.html`。Chrome for Testing `159.0.8154.6` 的缓存样本与官方下载包，以及 SHA-256 与上游清单一致的 Electron `44.7.2` 归档，均未通过本机严格 App 签名校验（`code has no resources but signature indicates they must be present`）。本机的 Microsoft Edge 也没有通过严格校验，报的是资源分支或 Finder 元数据类错误。未重签、未修改系统安全设置，也未启动这些样本。未打开现有浏览器或 VS Code 会话。

## Chromium 遮挡窗口冒烟（macOS 27.2.1）

从 Google 官方 DMG 提取稳定版 Chrome `158.0.8127.108` 到项目 `target/`，校验 Apple 信任链、`com.google.Chrome` 标识和 Google Team ID `EQHXZ8M8AV`，通过 `codesign --verify --deep --strict`。只启动项目中的副本，使用临时空白配置和本地 HTML；未安装 Chrome、未用浏览器调试端口或已有用户配置。驱动使用 `--text-only`，仅查询自建窗口 PID，目标快照禁止截图。

- 前台 AppKit 夹具完全覆盖 Chrome 窗口，仍能读取离线页面的按钮和文本框。
- 后台点击和填值均走 `accessibility`。驱动的结果是 `unverifiable`，但独立读取页面计数确认只点击一次、页面输入处理已看到正确测试值。没有切换路径或重试写入。
- 前台监测未发现应用切换，剪贴板变更计数不变。没有安排真人持续打字，因此 Chromium 的并行输入尚未验证。
- `cua_chromium.py` 会等待独立 Chrome 的指定窗口出现并检查覆盖关系；首次短等待未找到窗口，当时未写入。复现需已验签 Chrome 副本、`build-cua-fixture.zsh` 构建的夹具目录，以及编译 `cua-observe.swift` 得到的监测器。运行 `python3 -B apps/desktop/tests/cua_chromium.py <Chrome.app> <夹具目录> <监测器>`，不使用日常浏览器会话。

## Electron 基础验证（macOS 27.2.1）

验签后，用项目目录下的 VS Code `1.148.0` 副本、独立用户配置和空扩展目录，只打开一份临时文本。Cua Driver 能从后台读取编辑器内容和控件；通过辅助功能接口点击侧栏的 **Search**，读回确认搜索面板打开。监测期间前台应用未切换，剪贴板计数未变。此前尝试后台 `⌘P` 未观察到面板变化，不计为成功。未验证 Electron 填值，未操作日常 VS Code 会话，也未要求用户配合打字。

## 首轮真机 GUI 测试：不接模型、不碰真实数据

1. **先测直接操作。** 用官方签名的独立 `CuaDriver.app` 作为授权主体，由用户手动确认辅助功能权限；第一轮走文本与控件路径，不申请屏幕录制。用独立测试账号或临时文档、空白 Chromium 测试配置及离线 Electron 测试窗口，不使用真实会话、账号或凭据。测试前记下具体版本与授权主体。对同一版本只调用明确选定窗口上的读取、控件点击和填写，不启用前台模式，不自动打开或激活目标窗口。
2. **一起观察动作和它对真实桌面的影响。** 由用户在另一个应用持续打字、滚动和移动鼠标；目标窗口分别处于正常后台和被遮挡状态。执行「读状态 → 点控件 → 填非敏感字段 → 读回结果」，预期三个应用的前台焦点、用户输入和剪贴板均不被驱动改变。多窗口、同一 App 争用、目标关闭重开、最小化、切换桌面、撤权、停止单独测试。若输入是否已经送达不明确，只读回确认，不重试写操作。
3. **明确记录不支持的动作。** 每个用例记录目标、前台窗口、预期和实际结果、是否改动焦点或误投输入。目标被替换、失去权限或后台不可用时，预期停止并返回原因。无法确保不回退前台的路径不开放。当前机器通过后，发布前至少在 DogO 的最低支持版本 macOS 14 和当前版本各验证一次；不能用 macOS 27 的结果推断 14 的表现。

## 精简版的原生窗口操作

精简版使用 macOS 辅助功能 API，不随应用打包 Cua Driver。首次使用需在系统设置中单独给 DogO 辅助功能权限，无需屏幕录制。

- **开启方式**　在「设置 → 通用与技能 → 工具权限」打开 Computer Use。默认关闭。关闭开关或收紧主任务权限可拦截后续未发出的操作。已执行的操作不会撤回。
- **权限**　只读模式不提供桌面工具。手动审批和工作区信任允许观察窗口，点击、填写和发送按键等操作需要确认。完全放行仍受工具开关和强制审批规则限制。详见[工具路由](../../crates/dogo-harness/src/tools/router.rs)。
- **工具范围**　精简版支持查找应用与窗口、打开应用或网页、读取辅助功能树、点击、填写、滚动和发送按键。应用本身仍可能切换焦点。仅主执行上下文可用，临时执行和独立复核均不继承。
- **数据范围**　运行时窗口文字可能发送给当前模型并写入本地记录。后续回合过滤旧窗口调用和原始回执，助手正文中转述的内容仍属于会话历史。安全文本框及其子树跳过。网页和窗口内容应作为不可信数据。
- **执行边界**　每个运行独立持有窗口与快照。点击、填写前复核进程、窗口及控件身份。结果未知时不重放。按键投递后需读取窗口确认效果。依赖应用实际提供的辅助功能节点，不支持截图或纯画布坐标操作。
- **本地回归**　用 `DOGO_WINDOW_AX=1 zsh apps/desktop/tests/check-desktop.zsh` 运行隔离 AppKit 测试。临时数据库与本机模拟模型验证自动查找、读取、填写、点击、读回和打开应用。缺少辅助功能权限时验证拒绝行为，跳过实际操作。

# 写作扩展

两份模板自 1.3.0 起，审查人完整读取交付文件，直接用 `review_changes` 提交结论和依据。引文由审查人根据技能要求给出，程序不自动核验出处。已安装的 `SKILL.md` 不会随客户端更新而覆盖，使用旧版时需重装模板或手动同步角色指令和验收条件。

**小说单章**　选好项目目录，为核心助手开启读写、委派和临时助手。在「技能管理 → 安装项目技能 → 起始模板」选「小说单章 · 3000–3500 字」，安装后在项目会话发送 `$novel-chapter 写一章……`。使用空目录试跑，交付文件为 `正文.md`。策划、逻辑检查后，开篇、中段、收尾依次接力，同一份稿件累计至少 1000、2000、3150 个正文汉字，给编辑删改留出余量。润色排版后复核 3000–3500 字，内容和风格并行终审。内容审稿人须按用户原话逐项给出正文依据，核心助手复核。程序可检查字数、文件版本和工具记录，情节和文风仍需人工抽查。

[模板源文件](novel-chapter/SKILL.md) 中的 `check` 指定交付路径、首行一级标题和正文汉字范围。标题、空白和标点不计入。技能用 `text_length` 的 `filter` 选择汉字，并设置 `skip_first_line`。`handoff_min` 可提高当前步骤的交接下限，合并后仍按 `min` 和 `max` 复核。写入后返回实际字数和差额，交接时最多允许 `max_revisions` 次返工（0–2）。合并后重新检查文件。对设有 `check` 的交付文件，各下游审稿人和负责最终写回的核心助手都须用 `read_file` 完整读取各自副本中的当前版本。只读标题、读取旧版或仅看交接摘要都不能通过。未达标或审稿未通过时保留原目录。

**修改已有章节**　从同一菜单安装[小说改稿](novel-revise/SKILL.md)，在项目中保留带一级标题的 `正文.md`，发送 `$novel-revise 合并重复的告别段落，保留最后的点头动作。其他情节不变。` 编辑在副本上局部修改，内容和文风两位审稿人分别阅读修改稿。模板仍要求 3000 至 3500 个正文汉字，其他篇幅请在安装前调整 `check` 和角色要求。

重要稿件建议先勾选「审查通过后仅预览，由我选择文件和变更段写回」。模型可能为了凑足字数改动未点名的段落。每轮集中处理一处，给出原文起止句，展开会话里的改动逐段核对后再写回。

## 测试

从项目根目录构建服务后，在临时工作区用模拟模型验证两个技能的交接、审查与写回。

```sh
cargo build
python3 extensions/writing/tests/flow.py target/debug/dogoharness
```

可选用本机 oMLX 运行写作与修订。按实际模型替换 `TEST_OMLX_MODEL`，非默认端口可设置 `TEST_OMLX_PORT`。改稿需要设置 `TEST_REVISION_INPUT`（UTF-8 样稿路径）和 `TEST_REVISION_FEEDBACK`（具体改动要求），测试只改临时副本。可选 `TEST_CHAPTER_OUTPUT` 或 `TEST_REVISION_OUTPUT` 把通过检查的结果另存到一个新文件。长文测试脚本最多等待 30 分钟，模型输出质量须单独核实。

```sh
TEST_OMLX_MODEL=Qwen4-35B-A3B-oQ4e-mtp TEST_CHAPTER_OUTPUT=target/chapter.md python3 extensions/writing/tests/live.py target/debug/dogoharness chapter
TEST_OMLX_MODEL=Qwen4-35B-A3B-oQ4e-mtp TEST_REVISION_INPUT=target/chapter.md TEST_REVISION_OUTPUT=target/revised.md \
  TEST_REVISION_FEEDBACK='压缩结尾的环境描写，保留最后一个动作。' python3 extensions/writing/tests/live.py target/debug/dogoharness revise
```

改稿用例会复制输入文件并检查开头保留、文本相似度、字数、双审记录和最终消息数。请按实际样章填写改稿意见，并人工核对效果。样章和改稿的导出路径均须为新文件。

## 历史记录

以下为 2026-12-15 合并前的旧版测试，使用 Qwen3-4B-Instruct-2507 4-bit。当时的审查协议与当前版本不同。

在局部改稿测试中，用 3025 个汉字的示例章节验证指定位置的单字替换。明确说明前后称呼及预期出现次数后，两名审查助手均在首次引用错位后修正，主助手批准写回。与原文件逐字节比较，仅改动指定字。较早测试也出现过空答和对称呼的误判，未通过验收时原稿保持不变。引文核验只能证明出处，不能保证模型判断正确。

从空目录调用 1.1.0 版 `novel-chapter` 时，同一 4B 模型未能完成整章。开篇首次交接仅 515 个汉字，低于技能声明的 1000 字下限。返工后触及当时版本的 11 步上限，程序停止，未写回，后续 5 步未执行。可控模型跑通全部步骤只验证调度与验收行为，不能预测本机小模型的长文交付能力。

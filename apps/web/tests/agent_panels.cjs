// web_flow.py 提供临时数据库、模型与 MCP 服务；浏览器使用实际网页和 HTTP 路由。
const assert = require("node:assert/strict");
const { chromium } = require("playwright");
const { useFullFeaturesForContext } = require("./full_features.cjs");

const [webOrigin, otherId] = process.argv.slice(2);
const card = (page, name) => page.locator('.server-card[data-name="' + name + '"]');
const button = (panel, name) => panel.getByRole("button", { name, exact: true });
const isOpen = details => details.evaluate(node => node.open);

async function openEditor(page) {
  await page.locator("#edit-agent").click();
  await page.locator("#save-agent:enabled").waitFor();
}

async function saveEditor(page) {
  await page.locator("#save-agent").click();
  await page.locator("#agent-dialog").waitFor({ state: "hidden" });
}

async function checkDelayedEditorLoad(page, mirror) {
  let read, release;
  const captured = new Promise(resolve => { read = resolve; });
  const gate = new Promise(resolve => { release = resolve; });
  await page.route("**/api/agents/1", async route => {
    const old = await route.fetch();
    read();
    await gate;
    await route.fulfill({ response: old });
  }, { times: 1 });
  await page.locator("#edit-agent").click();
  await captured;
  try {
    await openEditor(mirror);
    await mirror.locator("#agent-name").fill("载入期间已更新");
    await saveEditor(mirror);
    await page.waitForFunction(() => document.querySelector("#agent-select").selectedOptions[0]?.text === "载入期间已更新");
  } finally {
    release();
  }
  await page.locator("#agent-error").waitFor();
  assert(await page.locator("#save-agent").isDisabled());
  await page.locator("#close-agent").click();
}

async function checkTools(page, mirror) {
  const remote = card(page, "remote");
  await remote.locator("summary").waitFor();
  assert.equal(await isOpen(remote.locator("details")), false);
  await remote.locator("summary").click();
  assert(await button(remote, "全选").isDisabled());
  assert(await button(remote, "全不选").isEnabled());
  await button(remote, "全不选").click();
  await remote.getByText("此服务尚未公布工具").waitFor();

  await page.locator("#toggle-form").click();
  await page.locator("#server-name").fill("demo");
  await page.locator("#server-command").fill("python3");
  await page.locator("#server-args").fill("crates/dogo-mcp/examples/mcp_demo.py");
  await page.locator("#connect-server").click();
  const demo = card(page, "demo");
  for (const tab of [page, mirror]) {
    await card(tab, "demo").getByRole("checkbox", { name: "demo_code" }).waitFor();
    assert(await isOpen(card(tab, "demo").locator("details")));
  }

  await demo.locator("summary").click();
  await page.locator("#agent-select").selectOption(otherId);
  await page.getByText("此助手还没有绑定 MCP 服务").waitFor();
  await page.locator("#agent-select").selectOption("1");
  await demo.locator("summary").waitFor();
  assert.equal(await isOpen(demo.locator("details")), false);
  await page.reload();
  await demo.locator("summary").waitFor();
  assert.equal(await isOpen(demo.locator("details")), false);

  await button(remote, "重连").click();
  await remote.getByRole("checkbox", { name: "new_tool" }).waitFor();
  assert.equal(await isOpen(demo.locator("details")), false);
}

async function checkEditors(page, mirror) {
  await openEditor(page);
  await page.locator("#agent-memory").fill("自己的未保存草稿");
  await mirror.locator("#agent-select").selectOption(otherId);
  await openEditor(mirror);
  await mirror.locator("#agent-name").fill("其他助手已更新");
  await saveEditor(mirror);
  await page.waitForFunction(() => [...document.querySelector("#agent-select").options]
    .some(option => option.text === "其他助手已更新"));
  assert(await page.locator("#save-agent").isEnabled());

  await mirror.locator("#agent-select").selectOption("1");
  await openEditor(mirror);
  await mirror.locator("#agent-instructions").fill("另一个标签页的指令");
  await saveEditor(mirror);
  await page.locator("#agent-error").waitFor();
  assert(await page.locator("#save-agent").isDisabled());
  assert.equal(await page.locator("#agent-memory").inputValue(), "自己的未保存草稿");
  await page.locator("#close-agent").click();

  await checkDelayedEditorLoad(page, mirror);
  await page.bringToFront();
  await openEditor(page);
  assert.equal(await page.locator("#agent-instructions").inputValue(), "另一个标签页的指令");
  await page.locator("#agent-memory").fill("记忆工具运行期间的草稿");
  await mirror.locator("#message-input").fill("更新记忆");
  await mirror.locator("#send-message").click();
  await mirror.locator(".message.assistant .bubble").getByText("完成", { exact: true }).waitFor();
  await page.bringToFront();
  await page.locator("#agent-error").waitFor({ timeout: 12000 });
  assert(await page.locator("#save-agent").isDisabled());
  assert.equal(await page.locator("#agent-memory").inputValue(), "记忆工具运行期间的草稿");
}

async function checkProjectNavigation(context) {
  const page = await context.newPage();
  await page.goto(webOrigin + "/?agent=1&conversation=new");
  await page.locator("#new-project").click();
  await page.locator("#project-name").fill("浏览器测试项目");
  await page.locator("#save-project").click();
  await page.waitForFunction(() => document.querySelector("#project-select").value !== "");
  const projectId = await page.locator("#project-select").inputValue();
  await page.locator("#message-input").fill("项目中的第一段对话");
  await page.locator("#send-message").click();
  await page.locator(".message.assistant .bubble").getByText("完成", { exact: true }).waitFor();
  const first = new URL(page.url()).searchParams.get("conversation");
  assert.match(first, /^\d+$/);

  await page.locator("#agent-select").selectOption(otherId);
  assert.equal(await page.locator("#project-select").inputValue(), projectId);
  await page.locator("#message-input").fill("另一个助手的项目对话");
  await page.locator("#send-message").click();
  await page.locator(".message.assistant .bubble").getByText("完成", { exact: true }).waitFor();
  const both = page.locator("#conversation-list .conversation-link");
  await page.waitForFunction(() => document.querySelectorAll("#conversation-list .conversation-link").length === 2);
  await both.filter({ hasText: "项目中的第一段对话" }).click();
  await page.waitForFunction(() => document.querySelector("#agent-select").value === "1");
  assert.equal(await page.locator("#project-select").inputValue(), projectId);

  await page.goto(webOrigin + "/?conversation=" + first);
  await page.locator(".message.assistant .bubble").getByText("完成", { exact: true }).waitFor();
  assert.equal(await page.locator("#project-select").inputValue(), projectId);
  assert.equal(await page.locator("#agent-select").inputValue(), "1");
  await page.locator("#history-scope").selectOption("agent");
  await page.waitForFunction(() => !document.querySelector("#conversation-list").textContent.includes("另一个助手的项目对话"));
  await page.close();
}

async function checkHandoff(context) {
  const page = await context.newPage();
  await page.goto(webOrigin + "/?agent=1&conversation=new");
  async function send(text, executor) {
    const replies = page.locator(".message.assistant:not(.pending)");
    const previous = await replies.count();
    await page.locator("#message-input").fill(text);
    await page.locator("#send-message").click();
    const added = replies.nth(previous);
    await added.locator(".bubble").getByText("完成", { exact: true }).waitFor();
    assert.equal(await added.getAttribute("data-agent-id"), executor);
    assert.ok((await added.locator(".message-author").innerText()).trim());
  }
  await send("需要交接的会话", "1");
  const conversationId = new URL(page.url()).searchParams.get("conversation");
  await page.locator("#turn-agent").selectOption(otherId);
  await send("临时请另一位审查", otherId);
  assert.equal(await page.locator("#turn-agent").inputValue(), "");
  await send("普通消息回到原助手", "1");
  const mirror = await context.newPage();
  await mirror.goto(webOrigin + "/?conversation=" + conversationId);
  await mirror.locator(".message.assistant .message-author").nth(2).waitFor();
  await page.locator("#conversation-menu summary").click();
  await page.locator("#handoff-chat").click();
  await page.locator("#handoff-agent").selectOption(otherId);
  await page.locator("#save-handoff").click();
  await mirror.waitForFunction(id => document.querySelector("#conversation-context").textContent.includes(
    [...document.querySelector("#agent-select").options].find(o => o.value === id).text
  ), otherId);
  await send("交接后的普通消息", otherId);
  await page.reload();
  const stored = page.locator(".message.assistant:not(.pending)");
  await stored.nth(3).waitFor();
  assert.deepEqual(await stored.evaluateAll(rows => rows.map(row => row.dataset.agentId)), ["1", otherId, "1", otherId]);
  await page.locator("#agent-select").selectOption("1");
  await page.locator("#history-scope").selectOption("participant");
  await page.locator('#conversation-list [data-id="' + conversationId + '"]').waitFor();
  await mirror.close();
  await page.close();
}

async function checkDelegation(context) {
  const page = await context.newPage();
  await page.goto(webOrigin + "/?agent=1&conversation=new");
  const checkbox = page.locator('#tool-form input[name="delegate_task"]');
  await page.locator("#edit-tools").click();
  await page.locator("#save-tools:enabled").waitFor();
  assert(await page.locator("#command-settings").isHidden());
  assert.equal(await checkbox.isChecked(), false);
  await checkbox.check();
  await page.locator("#save-tools").click();
  await page.locator("#tool-dialog").waitFor({ state: "hidden" });
  await page.locator("#message-input").fill("请B独立检查");
  await page.locator("#send-message").click();
  await page.locator(".message.assistant .bubble").getByText("完成", { exact: true }).waitFor();
  await page.reload();
  await page.locator("#delegated-children > summary").click();
  const trace = page.locator(".delegation-record");
  await trace.locator("summary").click();
  await trace.locator(".delegation-message").filter({ hasText: "B独立完成了检查" }).waitFor();
  assert.equal(await page.locator("#agent-select").inputValue(), "1");
  await openEditor(page);
  await page.click(".agent-options summary");
  await page.check("#agent-auto-split");
  await saveEditor(page);
  await page.check("#turn-workflow");
  await page.locator("#turn-agent").selectOption(otherId);
  assert(await page.isHidden("#turn-workflow"));
  await page.locator("#turn-agent").selectOption("");
  assert(!await page.isChecked("#turn-workflow"));
  await page.check("#turn-workflow");
  await page.fill("#message-input", "网页协作测试");
  await page.click("#send-message");
  await page.locator(".message.assistant .bubble").getByText("两项协作已汇总", { exact:true }).waitFor();
  assert(!await page.isChecked("#turn-workflow"));
  await page.close();
}

async function run() {
  const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });
  try {
    const context = await browser.newContext();
    await useFullFeaturesForContext(context);
    const errors = [];
    context.on("page", page => page.on("pageerror", error => errors.push(error.message)));
    const page = await context.newPage();
    const mirror = await context.newPage();
    for (const tab of [page, mirror]) {
      await tab.goto(webOrigin + "/?agent=1&conversation=new");
      await card(tab, "remote").locator("summary").waitFor();
    }
    await page.click("#sidebar-toggle");
    assert(await page.isHidden("#sidebar"));
    await page.click("#sidebar-toggle");
    await page.click(".suggestions button:first-child");
    assert.match(await page.inputValue("#message-input"), /分析/);
    assert(await page.isHidden(".suggestions"));
    await page.fill("#message-input", "");
    await page.fill("#search", "不存在的会话标题-7c81");
    await page.getByText("没有匹配的会话").waitFor();
    await page.fill("#search", "");
    await checkProjectNavigation(context);
    await checkHandoff(context);
    await checkDelegation(context);
    await checkTools(page, mirror);
    await checkEditors(page, mirror);
    await page.click("#close-agent");
    await page.click("#new-agent");
    await page.locator("#agent-model:enabled").selectOption("review");
    await page.fill("#agent-name", "选择模型测试");
    await page.click(".agent-options summary");
    await page.fill("#agent-role", "实现与复核");
    assert.equal(await page.locator("#agent-quick").count(), 0);
    await page.fill("#agent-history", "6");
    await page.locator("#agent-mode").selectOption("pinned");
    await page.fill("#agent-skills", "check,review");
    await saveEditor(page);
    await openEditor(page);
    assert.equal(await page.locator("#agent-model").inputValue(), "review");
    await page.locator("#agent-model").selectOption("model-B");
    await saveEditor(page);
    await openEditor(page);
    assert.equal(await page.locator("#agent-model").inputValue(), "model-B");
    assert.equal(await page.inputValue("#agent-role"), "实现与复核");
    assert.equal(await page.inputValue("#agent-history"), "6");
    assert.equal(await page.inputValue("#agent-mode"), "pinned");
    assert.equal(await page.inputValue("#agent-skills"), "check, review");
    assert.equal(await page.locator("#agent-quick").count(), 0);
    const sample = "# 标题\n\n> 引用\n\n- [x] 任务\n\n| a | b |\n|---|---|\n|1|2|\n\n~~~rust\nlet x = 1;\n~~~\n\n<script>alert()</script> [危险](javascript:alert()) [链接](https://example.org)";
    await page.click("#close-agent");
    await page.evaluate(async content => {
      const {renderMessages} = await import("./messages.js");
      renderMessages([], [{agent_id:1, status:"running", id:5, partial:content, message:"test"}], () => "助手", () => {}, true);
    }, sample);
    const bubble = page.locator(".assistant .bubble").last();
    assert.equal(await bubble.locator(".partial h1").innerText(), "标题");
    await page.evaluate(async content => {
      const {renderMessages} = await import("./messages.js");
      renderMessages([{role:"assistant",content}], [], () => "助手", () => {}, true);
    }, sample);
    assert.equal(await bubble.locator("a").count(), 1);
    assert.equal(await bubble.locator("script").count(), 0);
    assert.equal(await bubble.locator("blockquote").innerText(), "引用");
    assert(await bubble.locator("input").isChecked());
    assert.equal(await bubble.locator("td").count(), 2);
    await button(bubble, "自动换行").click();
    assert.equal(await bubble.locator("pre.wrapped").count(), 1);
    await button(page.locator("#messages"), "原文").click();
    assert.equal(await bubble.textContent(), sample);
    await button(page.locator("#messages"), "排版").click();
    assert.equal(await bubble.locator("h1").innerText(), "标题");
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}

run().catch(error => { console.error(error); process.exitCode = 1; });

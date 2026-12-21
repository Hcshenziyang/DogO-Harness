// 第一阶段最小客户端回归：使用本地静态页面与模拟 API，不依赖服务端测试夹具。
const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");

let chromium;
try { ({ chromium } = require("playwright")); }
catch (error) {
  console.error("Playwright 模块不可用：" + error.message);
  process.exit(2);
}

const ROOT = path.resolve(__dirname, "../../..");
const packaged = process.env.DOGO_TEST_WEB_ROOT;
const scratch = packaged ? null : fs.mkdtempSync(path.join(require("node:os").tmpdir(), "dogo-web-test-"));
const PUBLIC = packaged || path.join(scratch, "public");
if (scratch) {
  process.on("exit", () => fs.rmSync(scratch, { recursive: true, force: true }));
  require("node:child_process").execFileSync("python3", ["-B", "resources/build_assets.py", "web", PUBLIC], {
    cwd: ROOT, env: { ...process.env, DOGO_BUILD: "full" },
  });
}

const mime = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".svg": "image/svg+xml",
};

const state = {
  usageCalls: 0,
  monitorCalls: 0,
  taskCalls: 0,
  turns: [],
  providerPuts: [],
  agentPuts: [],
  toolPuts: [],
  executionPuts: [],
  terminalActions: [],
  selections: [],
  agent: {
    id: 1, name: "默认助手", model: "test", revision: 1,
    instructions: "原指令", memory: "隐藏记忆内容",
    has_workflow: true,
    preferences: {
      role: "原职责", quick: true, effort: "", history_turns: 6, context_kib: 32,
      skill_mode: "auto", skills: ["demo"], workflow: [{ agent_id: 2, task: "旧流程", read_only: true }],
      auto_split: true, teammates: [2], allow_temporary: true, temporary_models: ["test"],
      project_notes: true, personal_notes: true, summarize: true, verification: "echo ok",
      preview_only: true, share_dialogue: true, max_depth: 1, git_worktrees: true, history_mode: "same",
    },
  },
  tools: {
    revision: 2, memory_update: true, read_file: true, write_file: true,
    delegate_task: true, run_command: true, auto_directory_queries: false,
  },
  execution: {
    rules: {
      revision: 1, sandbox: false, child_commands: true, child_mcp: true,
      allow_commands: [], execution: "", transfer: [],
    },
    grants: [],
  },
  providers: [{
    name: "local", url: "https://example.invalid/v1", models: ["test"], fallback: "",
    input_price: 1.5, output_price: 2.5, revision: 3,
  }],
  terminals: [{
    id: "s1", command: "sleep 100", root: "/tmp/proj", status: "running",
    isolated: false, truncated: false, run_id: null, exit_code: null, output: "",
  }],
  conversations: [
    { id: 1, title: "最小会话", default_agent_id: 1, project_id: 1 },
    { id: 2, title: "旧协作草稿", default_agent_id: 1, project_id: null },
  ],
};

const sendJson = (res, status, value) => {
  const body = JSON.stringify(value);
  res.writeHead(status, {
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": "no-store",
    "Access-Control-Allow-Origin": "*",
    "Access-Control-Allow-Headers": "Content-Type, Authorization",
    "Access-Control-Allow-Methods": "GET, POST, PUT, PATCH, DELETE, OPTIONS",
  });
  res.end(body);
};

const readBody = req => new Promise(resolve => {
  const chunks = [];
  req.on("data", chunk => chunks.push(chunk));
  req.on("end", () => {
    if (!chunks.length) return resolve(undefined);
    try { resolve(JSON.parse(Buffer.concat(chunks).toString("utf8"))); }
    catch { resolve(undefined); }
  });
});

function serveFile(res, file) {
  fs.readFile(file, (error, data) => {
    if (error) {
      res.writeHead(404, { "Content-Type": "text/plain; charset=utf-8" });
      res.end("not found");
      return;
    }
    res.writeHead(200, {
      "Content-Type": mime[path.extname(file)] ?? "application/octet-stream",
      "Cache-Control": "no-store",
    });
    res.end(data);
  });
}

function conversationPayload(id) {
  if (id === 2) {
    return {
      conversation: state.conversations[1],
      messages: [],
      earlier: null,
      children: [],
      progress: {
        turns: [],
        last_failure: { id: 9, message: "旧协作草稿", error: "旧协作失败", agent_id: 1, workflow: true },
      },
    };
  }
  if (id === 3) {
    return {
      conversation: { id: 3, title: "子任务", default_agent_id: 1, project_id: 1 },
      messages: [{ role: "assistant", content: "子任务结果", agent_id: 1 }],
      earlier: null,
      children: [],
      progress: { turns: [], last_failure: null },
    };
  }
  return {
    conversation: state.conversations[0],
    messages: [
      {
        role: "user", content: "历史协作", agent_id: 1,
        collaboration: { id: 1, status: "succeeded", total: 2, done: 2, temporary: 1, changes: false },
      },
      { role: "assistant", content: "协作结果正文", agent_id: 1 },
    ],
    earlier: null,
    children: [{ id: 3, title: "子任务", default_agent_id: 1, worker_id: 1, worker_name: "子助手" }],
    progress: { turns: [], last_failure: null },
  };
}

async function handleApi(req, res, pathname, url) {
  const method = req.method;
  const body = await readBody(req);
  if (method === "OPTIONS") return sendJson(res, 204, {});
  if (pathname === "/capabilities") return sendJson(res, 200, { management: true, features: [] });
  if (pathname === "/agents" && method === "GET") {
    return sendJson(res, 200, {
      agents: [{ id: 1, name: state.agent.name, model: state.agent.model, has_workflow: true },
               { id: 2, name: "顾问", model: "test" }, { id: 3, name: "CLI", model: "cli/grok" }],
      default_agent_id: 1,
    });
  }
  if (pathname === "/agents" && method === "POST") {
    const created = { ...state.agent, id: 2, name: body?.name ?? "新助手", model: body?.model ?? "test", revision: 1 };
    return sendJson(res, 200, created);
  }
  if (pathname === "/agents/1" && method === "GET") return sendJson(res, 200, state.agent);
  if (pathname === "/agents/1" && method === "PUT") {
    state.agentPuts.push(body);
    state.agent = {
      ...state.agent,
      name: body?.name ?? state.agent.name,
      model: body?.model ?? state.agent.model,
      instructions: body?.instructions ?? state.agent.instructions,
      memory: body?.memory ?? state.agent.memory,
      preferences: body?.preferences ?? state.agent.preferences,
      revision: state.agent.revision + 1,
    };
    return sendJson(res, 200, state.agent);
  }
  if (pathname === "/agents/1/tools" && method === "GET") return sendJson(res, 200, state.tools);
  if (pathname === "/agents/1/tools" && method === "PUT") {
    state.toolPuts.push(body);
    state.tools = { ...state.tools, ...body, revision: (state.tools.revision ?? 0) + 1 };
    return sendJson(res, 200, state.tools);
  }
  if (pathname === "/agents/1/execution" && method === "GET") return sendJson(res, 200, state.execution);
  if (pathname === "/agents/1/execution" && method === "PUT") {
    state.executionPuts.push(body);
    state.execution = { ...state.execution, rules: { ...state.execution.rules, ...body, revision: state.execution.rules.revision + 1 }, grants: [] };
    return sendJson(res, 200, {});
  }
  if (pathname === "/agents/1/mcp/servers" && method === "GET") return sendJson(res, 200, { servers: [] });
  if (pathname === "/models") {
    return sendJson(res, 200, { models: [{ id: "test", label: "测试模型", efforts: [] }] });
  }
  if (pathname === "/providers" && method === "GET") return sendJson(res, 200, { providers: state.providers });
  if (pathname === "/providers" && method === "PUT") {
    state.providerPuts.push(body);
    const index = state.providers.findIndex(item => item.name === body?.name);
    const next = { ...(index >= 0 ? state.providers[index] : {}), ...body, revision: (state.providers[index]?.revision ?? 0) + 1 };
    if (index >= 0) state.providers[index] = next;
    else state.providers.push(next);
    return sendJson(res, 200, {});
  }
  if (pathname === "/providers" && method === "DELETE") {
    state.providers = state.providers.filter(item => item.name !== body?.name);
    return sendJson(res, 200, {});
  }
  if (pathname === "/usage") {
    state.usageCalls += 1;
    return sendJson(res, 200, { usage: [] });
  }
  if (pathname === "/monitor") {
    state.monitorCalls += 1;
    return sendJson(res, 200, { running: 0, queued: 0, attention: 0, failed: 0, schedules: 0, slots: 1, month: { tokens: 0, calls: 0, estimated: false }, rows: [], more: false });
  }
  if (pathname === "/tasks") {
    state.taskCalls += 1;
    return sendJson(res, 200, { jobs: [], priorities: {} });
  }
  if (pathname === "/projects" && method === "GET") {
    return sendJson(res, 200, { projects: [{ id: 1, name: "测试项目", workspace_root: "/tmp/proj" }] });
  }
  if (pathname === "/projects/1/workspaces" && method === "GET") {
    return sendJson(res, 200, { workspaces: [{ id: 11, root: "/tmp/proj" }] });
  }
  if (pathname === "/projects/1/workspaces/11/skills" && method === "GET") {
    return sendJson(res, 200, { skills: [] });
  }
  if (pathname === "/skills" && method === "GET") return sendJson(res, 200, { skills: [] });
  if (pathname === "/processes" || pathname === "/projects/1/processes") {
    return sendJson(res, 200, { sessions: state.terminals });
  }
  if (pathname.endsWith("/processes/s1") && method === "POST") {
    state.terminalActions.push(body);
    if (body?.action === "stop") state.terminals[0] = { ...state.terminals[0], status: "stopped" };
    if (body?.action === "forget") state.terminals = [];
    return sendJson(res, 200, {});
  }
  if (pathname === "/conversations" && method === "GET") {
    return sendJson(res, 200, { conversations: state.conversations });
  }
  if (pathname === "/conversations" && method === "POST") {
    const created = { id: 4, title: "新会话", default_agent_id: 1, project_id: body?.project_id ?? null };
    state.conversations.push(created);
    return sendJson(res, 200, created);
  }
  let match = pathname.match(/^\/conversations\/(\d+)\/messages$/);
  if (match && method === "GET") return sendJson(res, 200, conversationPayload(Number(match[1])));
  match = pathname.match(/^\/conversations\/(\d+)\/progress$/);
  if (match && method === "GET") {
    const payload = conversationPayload(Number(match[1]));
    return sendJson(res, 200, payload.progress);
  }
  match = pathname.match(/^\/conversations\/(\d+)\/events$/);
  if (match) {
    res.writeHead(404, { "Content-Type": "application/json" });
    return res.end(JSON.stringify({ error: "not found" }));
  }
  match = pathname.match(/^\/conversations\/(\d+)\/turns$/);
  if (match && method === "POST") {
    state.turns.push({ conversation: Number(match[1]), body });
    return sendJson(res, 200, {});
  }
  match = pathname.match(/^\/conversations\/(\d+)\/runs$/);
  if (match && method === "GET") {
    return sendJson(res, 200, {
      runs: [{ id: 1, agent_id: 1, message: "历史协作", status: "succeeded", steps: [
        { kind: "model", name: "model", status: "completed", agent_id: 1 },
        { kind: "tool", name: "workflow_stage", status: "completed", agent_id: 1, call_id: "stage-1" },
      ], has_changes: false, has_proposals: false, error: null }],
    });
  }
  match = pathname.match(/^\/conversations\/(\d+)\/runs\/1\/changes$/);
  if (match) {
    const file = {id: 17, path: "demo.txt", revision: 4, origin: "published", original: false, applied: true};
    if (method === "POST") {
      state.selections.push(body);
      return sendJson(res, 200, {updated: 1});
    }
    if (url.searchParams.get("id") === "17") return sendJson(res, 200, {
      ...file, keep: [0, 1], hunks: [
        {id: 0, old_line: 1, before: "old", after: "first"},
        {id: 1, old_line: 5, before: "old", after: "second"},
      ],
    });
    return sendJson(res, 200, {changes: [file]});
  }
  match = pathname.match(/^\/conversations\/(\d+)\/runs\/1\/graph$/);
  if (match) {
    return sendJson(res, 200, {
      agent_id: 1, status: "succeeded",
      nodes: [{
        id: 1, revision: 1, attempt: 1, status: "completed",
        stage: { agent_id: 1, task: "历史分工", read_only: true, temporary: { role: "历史临时助手", skills: [] } },
        dependencies: [], waiting_for: [], feedback: "", history: [],
      }],
    });
  }
  match = pathname.match(/^\/conversations\/(\d+)$/);
  if (match && method === "PATCH") return sendJson(res, 200, { ...state.conversations.find(item => item.id === Number(match[1])), ...body });
  if (match && method === "DELETE") return sendJson(res, 200, {});
  if (pathname === "/grok") return sendJson(res, 200, {});
  return sendJson(res, 404, { error: "mock route missing: " + method + " " + pathname + url.search });
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, "http://127.0.0.1");
  if (url.pathname.startsWith("/api/")) {
    try { await handleApi(req, res, url.pathname.slice(4), url); }
    catch (error) { sendJson(res, 500, { error: error.message }); }
    return;
  }
  if (url.pathname === "/config.json") {
    return sendJson(res, 200, { apiBaseUrl: "http://" + req.headers.host + "/api" });
  }
  const relative = url.pathname === "/" ? "/index.html" : url.pathname;
  return serveFile(res, path.join(PUBLIC, relative));
});

function waitFor(check, timeout = 5000, label = "condition") {
  const start = Date.now();
  return new Promise((resolve, reject) => {
    const tick = () => {
      try { if (check()) return resolve(); }
      catch (error) { return reject(error); }
      if (Date.now() - start > timeout) return reject(new Error("等待超时：" + label));
      setTimeout(tick, 25);
    };
    tick();
  });
}

async function run() {
  await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
  const origin = "http://127.0.0.1:" + server.address().port;
  const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const errors = [];
    const apiRequests = [];
    const pluginRequests = [];
    page.on("pageerror", error => errors.push(error.message));
    page.on("request", request => {
      const url = new URL(request.url());
      if (url.pathname.startsWith("/plugins/")) pluginRequests.push(url.pathname);
      if (url.pathname.startsWith("/api/")) apiRequests.push(url.pathname);
    });

    await page.goto(origin + "/?conversation=1");
    await page.locator("#message-input:enabled").waitFor();
    const features = await page.evaluate(async () => {
      const module = await import("./features.js");
      return {
        ids: module.visibleFeatureIds(),
        defaultVisible: [...module.DEFAULT_VISIBLE_FEATURES],
        priority: module.projectPriorityVisible,
      };
    });
    assert.deepEqual(features.ids, []);
    assert.deepEqual(features.defaultVisible, []);
    assert.equal(features.priority, false);
    assert(await page.locator("#turn-workflow-label").isHidden());
    assert.match(await page.locator(".work-summary").first().textContent(), /协作完成.*2\/2/);
    await page.locator(".work-summary").first().click();
    await page.locator("#workbench").waitFor();
    assert.equal(await page.locator("#bench-title").innerText(), "执行详情");
    await page.locator("#bench-content").getByText("历史分工", { exact: false }).first().waitFor();
    for (const writeAction of ["追加只读任务", "返工并继续", "保存为固定助手", "保存为流程技能", "提取 Skill 草稿"]) {
      assert.equal(await page.locator("#bench-content").getByRole("button", { name: writeAction, exact: true }).count(), 0);
    }
    await page.locator("#workbench").getByRole("button", { name: "关闭", exact: true }).click();
    await page.locator("#workbench").waitFor({ state: "hidden" });
    await page.locator("#delegated-children > summary").click();
    await page.locator(".delegation-record > summary").click();
    await page.getByText("子任务结果", { exact: true }).waitFor();

    await page.locator("#bench-open").click();
    await page.locator("#workbench").waitFor();
    const tabs = await page.locator("#bench-tabs button").allTextContents();
    assert.deepEqual(tabs, ["会话记录", "技能", "后台进程", "模型"]);
    for (const hidden of ["运行监视", "计划", "项目笔记", "终端", "模型与用量"]) {
      assert.equal(await page.locator("#bench-tabs").getByRole("button", { name: hidden, exact: true }).count(), 0);
    }

    await page.locator("#bench-tabs").getByRole("button", { name: "后台进程", exact: true }).click();
    await page.getByText("sleep 100", { exact: false }).waitFor();
    await page.locator("#bench-content").getByRole("button", { name: "停止", exact: true }).click();
    await waitFor(() => state.terminalActions.some(item => item?.action === "stop"), 5000, "后台进程停止请求");

    await page.locator("#bench-tabs").getByRole("button", { name: "模型", exact: true }).click();
    await page.locator("#bench-content").getByText("local", { exact: false }).first().waitFor();
    await page.locator("#bench-content").getByRole("button", { name: "编辑", exact: true }).click();
    assert.equal(await page.locator("#bench-content input[type=number]").count(), 0);
    await page.getByLabel("模型，逗号分隔").fill("test,test2");
    await page.locator("#bench-content").getByRole("button", { name: "保存", exact: true }).click();
    await waitFor(() => state.providerPuts.length === 1, 5000, "供应商保存请求");
    assert.equal(state.providerPuts[0].input_price, 1.5);
    assert.equal(state.providerPuts[0].output_price, 2.5);
    assert.deepEqual(state.providerPuts[0].models, ["test", "test2"]);
    await page.locator("#workbench").getByRole("button", { name: "关闭", exact: true }).click();
    await page.locator("#workbench").waitFor({ state: "hidden" });

    await page.locator("#edit-agent").click();
    await page.locator("#save-agent:enabled").waitFor();
    assert(await page.locator("#agent-memory").isHidden());
    await page.locator(".agent-options summary").click();
    assert.equal(await page.locator("#agent-role").inputValue(), "原职责");
    assert(await page.locator("#team-selective").isChecked());
    assert(await page.locator("#team-members").isVisible());
    assert.deepEqual(await page.locator("#team-members option:checked").allTextContents(), ["#2 · 顾问"]);
    assert(await page.locator(".agent-advanced").isHidden());
    assert(await page.locator("#agent-temporary").isHidden());
    await page.locator("#agent-name").fill("最小助手");
    await page.locator("#save-agent").click();
    await waitFor(() => state.agentPuts.length === 1, 5000, "助手保存请求");
    const agentPut = state.agentPuts[0];
    assert.equal(agentPut.name, "最小助手");
    assert.equal(agentPut.memory, "隐藏记忆内容");
    assert.deepEqual(agentPut.preferences.workflow, [{ agent_id: 2, task: "旧流程", read_only: true }]);
    assert.equal(agentPut.preferences.role, "原职责");
    assert.equal(agentPut.preferences.project_notes, true);
    assert.equal(agentPut.preferences.preview_only, true);
    assert.equal(agentPut.preferences.auto_split, true);
    assert.equal(agentPut.preferences.allow_temporary, true);
    assert.deepEqual(agentPut.preferences.teammates, [2]);

    await page.locator("#edit-tools").click();
    await page.locator("#tool-dialog").waitFor();
    assert(await page.locator('#tool-form input[name="memory_update"]').isHidden());
    assert(await page.locator('#tool-form input[name="delegate_task"]').isVisible());
    await page.locator("#edit-execution").click();
    await page.locator("#execution-dialog").waitFor();
    assert(await page.locator('#execution-form input[name="child_commands"]').isHidden());
    assert(await page.locator('#execution-form input[name="child_mcp"]').isHidden());
    await page.locator("#save-execution").click();
    await page.locator("#execution-dialog").waitFor({ state: "hidden" });
    await waitFor(() => state.executionPuts.length === 1, 5000, "执行设置保存请求");
    assert.equal(state.executionPuts[0].child_commands, true);
    assert.equal(state.executionPuts[0].child_mcp, true);
    assert.equal(state.executionPuts[0].sandbox, false);
    await page.locator("#save-tools").click();
    await page.locator("#tool-dialog").waitFor({ state: "hidden" });
    await waitFor(() => state.toolPuts.length === 1, 5000, "工具设置保存请求");
    assert.equal(state.toolPuts[0].memory_update, true);
    assert.equal(state.toolPuts[0].delegate_task, true);
    assert.equal(state.toolPuts[0].read_file, true);

    for (const hidden of ["/api/terminals", "/api/projects/1/terminals", "/api/usage", "/api/monitor", "/api/tasks", "/api/projects/1/notes"]) {
      assert.equal(apiRequests.includes(hidden), false, "最小界面不应请求 " + hidden);
    }
    assert.equal(state.usageCalls, 0);
    assert.equal(state.monitorCalls, 0);
    assert.equal(state.taskCalls, 0);

    await page.goto(origin + "/?conversation=2");
    await page.waitForFunction(() => document.querySelector("#message-input")?.value === "旧协作草稿");
    const turnsBefore = state.turns.length;
    page.once("dialog", dialog => dialog.dismiss());
    await page.locator("#send-message").click();
    await page.waitForTimeout(200);
    assert.equal(state.turns.length, turnsBefore);
    assert.equal(await page.locator("#message-input").inputValue(), "旧协作草稿");
    page.once("dialog", dialog => dialog.accept());
    await page.locator("#send-message").click();
    await waitFor(() => state.turns.length === turnsBefore + 1, 5000, "确认后普通发送请求");
    const sent = state.turns[state.turns.length - 1].body;
    assert.equal(sent.message, "旧协作草稿");
    assert.equal(Object.hasOwn(sent, "workflow"), false);
    assert.equal(Object.hasOwn(sent, "agent_id"), false);

    assert.deepEqual(errors, []);
    console.log("PASS minimal client hides optional entries, keeps core workbench, drafts and hidden settings");

    if (!fs.existsSync(path.join(PUBLIC, "plugins"))) {
      const modules = await page.evaluate(async () => {
        const {assemblePlugins} = await import("/plugins.js");
        const requested = ["html_preview", "usage", "monitor", "memory", "terminal", "scheduler", "change_review",
          "collaboration", "experience", "delivery"];
        return [...(await assemblePlugins(requested, new Set(requested))).visible];
      });
      assert.deepEqual(modules, []);
      assert.deepEqual(pluginRequests, []);
      console.log("PASS minimal package refuses all optional components");
      return;
    }

    // 走真实装配路径，分别检查服务端未挂载和本地模块缺失。
    for (const mode of ["mounted", "unmounted", "missing"]) {
      const features = ["usage", "scheduler", "monitor", "terminal", "memory", "change_review", "experience", "collaboration", "delivery"];
      const plugins = mode === "unmounted" ? ["usage"] : features;
      const before = state.monitorCalls;
      const client = await browser.newPage();
      client.setDefaultTimeout(8000);
      const faults = [];
      client.on("pageerror", error => faults.push(error.message));
      await client.route("**/api/capabilities", route => route.fulfill({
        json: {management: true, features, plugins},
      }));
      if (mode === "missing") await client.route("**/plugins/{scheduler,monitor,terminal,memory,change_review,experience,collaboration,delivery}.js", route => route.fulfill({status: 404}));
      await client.goto(origin + "/?conversation=1");
      await client.locator("#message-input:enabled").waitFor();
      await client.locator(".work-summary").first().click();
      const panel = client.locator("#bench-content");
      const action = name => panel.getByRole("button", {name, exact: true});
      await panel.getByText("历史分工", {exact: true}).waitFor();
      assert.equal(await action("保存为固定助手").count(), mode === "mounted" ? 1 : 0);
      const writes = state.selections.length;
      if (mode === "mounted") {
        await action("查看变更段").click();
        await panel.getByLabel("采用 · 第 1 行").uncheck();
        const warnings = [];
        client.on("dialog", dialog => {
          warnings.push(dialog.message());
          return dialog.accept();
        });
        await action("应用选择").click();
        await action("查看变更段").click();
        await action("撤销此文件").click();
        await action("查看变更段").waitFor();
        assert.deepEqual(state.selections.slice(writes), [[1], []].map(keep => ({files: [{id: 17, revision: 4, keep}]})));
        assert(warnings.length === 2 && warnings.every(message => message.includes("副作用无法撤销")));
      } else {
        await action("查看变更").click();
        await panel.getByText("first", {exact: true}).waitFor();
        assert.equal(await action("查看变更段").count(), 0);
        assert.equal(await action("应用选择").count(), 0);
        assert.equal(await action("撤销此文件").count(), 0);
        assert.equal(state.selections.length, writes);
      }
      await client.keyboard.press("Escape");
      await client.locator("#workbench").waitFor({state:"hidden"});
      await client.locator("#bench-open").click();
      const tabs = client.locator("#bench-tabs");
      await tabs.getByRole("button", {name:"模型与用量", exact:true}).waitFor();
      assert.equal(await tabs.getByRole("button", {name:"计划", exact:true}).count(), mode === "mounted" ? 1 : 0);
      assert.equal(await tabs.getByRole("button", {name:"终端", exact:true}).count(), mode === "mounted" ? 1 : 0);
      assert.equal(await tabs.getByRole("button", {name:"后台进程", exact:true}).count(), mode === "mounted" ? 0 : 1);
      assert.equal(await tabs.getByRole("button", {name:"项目笔记", exact:true, includeHidden:true}).count(), mode === "mounted" ? 1 : 0);
      const monitor = tabs.getByRole("button", {name:"运行监视", exact:true});
      assert.equal(await monitor.count(), mode === "mounted" ? 1 : 0);
      assert.equal(state.monitorCalls, before);
      if (mode === "mounted") {
        await monitor.click();
        await client.locator(".monitor-metrics strong").first().waitFor();
        await client.waitForFunction(() => getComputedStyle(document.querySelector(".monitor-metrics")).display === "flex");
        await client.waitForResponse(response => new URL(response.url()).pathname === "/api/monitor");
        assert.equal(state.monitorCalls, before + 2);
        await client.keyboard.press("Escape");
        await client.locator("#workbench").waitFor({state:"hidden"});
        await client.waitForTimeout(5300);
        assert.equal(state.monitorCalls, before + 2);
      }
      if (mode !== "mounted") await client.keyboard.press("Escape");
      await client.locator("#edit-agent").click();
      await client.locator("#save-agent:enabled").waitFor();
      for (const selector of ["#agent-workflow", "#agent-verification"]) {
        assert.equal(await client.locator(selector).count(), mode === "mounted" ? 1 : 0);
      }
      assert.equal(await client.locator("#agent-memory").count(), mode === "mounted" ? 1 : 0);
      if (mode === "mounted") {
        assert(await client.locator("#agent-project-notes").isChecked());
        assert.equal(await client.locator("#agent-memory").inputValue(), state.agent.memory);
      }
      assert.deepEqual(faults, []);
      await client.close();
    }
    console.log("PASS change review and read-only fallback, monitor polling, close, unmounted service and missing local plugins");

    for (const id of ["collaboration", "delivery"]) {
      const client = await browser.newPage();
      client.setDefaultTimeout(8000);
      await client.route("**/api/capabilities", route => route.fulfill({
        json: {management: true, features: [id], plugins: [id]},
      }));
      const checks = [];
      await client.route("**/api/delivery/check", route => {
        checks.push(route.request().postDataJSON());
        return route.fulfill({json: {passed: false, report: "缺少标题"}});
      });
      await client.goto(origin + "/?conversation=1");
      await client.locator("#message-input:enabled").waitFor();
      const check = client.getByRole("button", {name:"检查回复", exact:true});
      assert.equal(checks.length, 0);
      if (id === "delivery") {
        await check.click();
        await client.getByLabel("检查规则").selectOption("markdown_heading");
        await client.getByRole("button", {name:"运行检查"}).click();
        await client.getByText("未通过 · 缺少标题").waitFor();
        assert.deepEqual(checks, [{text:"协作结果正文", check:{path:"reply.md", validators:[{kind:"markdown_heading"}]}}]);
        await client.keyboard.press("Escape");
      } else assert.equal(await check.count(), 0);
      await client.locator("#edit-agent").click();
      await client.locator("#save-agent:enabled").waitFor();
      assert.equal(await client.locator("#agent-workflow").count(), id === "collaboration" ? 1 : 0);
      assert.equal(await client.locator("#agent-verification").count(), 0);
      await client.close();
    }
    console.log("PASS collaboration and delivery independently mounted");

    // 统计功能开启但 /usage 失败时，供应商列表与编辑仍可用。
    const context = await browser.newContext();
    await context.addInitScript(() => {
      window.__DOGO_CLIENT_FEATURES__ = [
        "html_preview", "usage", "monitor", "scheduler", "terminal",
        "memory", "change_review", "experience", "collaboration", "delivery",
      ];
      window.__DOGO_PROJECT_PRIORITY__ = true;
    });
    const full = await context.newPage();
    const fullErrors = [];
    let usageRequests = 0;
    full.on("pageerror", error => fullErrors.push(error.message));
    await full.route("**/api/usage", route => {
      usageRequests += 1;
      return route.fulfill({ status: 500, json: { error: "usage unavailable" } });
    });
    await full.goto(origin + "/?conversation=1");
    await full.locator("#bench-open").click();
    await full.locator("#bench-tabs").getByRole("button", { name: "模型与用量", exact: true }).waitFor();
    await full.locator("#bench-tabs").getByRole("button", { name: "模型与用量", exact: true }).click();
    await full.locator("#bench-content").getByText("local", { exact: false }).first().waitFor();
    await full.getByText("用量读取失败", { exact: false }).waitFor();
    assert(usageRequests >= 1);
    await full.locator("#bench-content").getByRole("button", { name: "添加供应商", exact: true }).click();
    await full.locator('#bench-content input[aria-label="名称"]').waitFor();
    assert.equal(await full.locator("#bench-error").textContent(), "");
    await full.goto(origin + "/?conversation=2");
    await full.waitForFunction(() => document.querySelector("#message-input")?.value === "旧协作草稿");
    await full.locator("#turn-workflow-label").waitFor();
    assert.equal(await full.locator("#turn-workflow").isChecked(), true);
    const fullTurnsBefore = state.turns.length;
    await full.locator("#send-message").click();
    await waitFor(() => state.turns.length === fullTurnsBefore + 1, 5000, "完整界面恢复协作发送");
    const restored = state.turns[state.turns.length - 1].body;
    assert.equal(restored.message, "旧协作草稿");
    assert.equal(restored.workflow, true);
    assert.deepEqual(fullErrors, []);
    await context.close();
    console.log("PASS usage failure keeps provider list and editing available");
  } finally {
    await browser.close();
    await new Promise(resolve => server.close(resolve));
  }
}

run().catch(error => {
  console.error(error);
  process.exitCode = 1;
});

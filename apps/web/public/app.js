import { workbench } from "./workbench.js";
import { api, watchEvents } from "./api.js";
import { changes } from "./changes.js";
import { byId, element } from "./ui.js";
import { setupSidebar } from "./sidebar.js";
import { setupAgentEditor, showAgents } from "./agents.js";
import { setupProjectEditor, showProjects } from "./projects.js";
import { setupHandoff } from "./handoff.js";
import { setupDelegations } from "./delegations.js";
import { renderMessages } from "./messages.js";
import { setToolAgent } from "./mcp.js";
import { setupToolSettings } from "./tool-settings.js";
import { applyServerFeatures, hasFeature } from "./features.js";
import { assemblePlugins } from "./plugins.js";

// ******************************** 会话导航与草稿 ********************************

const closeSidebar = setupSidebar();
const input = byId("message-input");
const form = byId("chat-form");
const steer = byId("steer-message");
const send = byId("send-message");
const list = byId("conversation-list");
const menu = byId("conversation-menu");
const recipient = byId("turn-agent");
const workflow = byId("turn-workflow");
const sessions = new Map();
const showDelegations = setupDelegations(agentName);

let agents = [];
let activeAgentId = null;
let projects = [];
let activeProjectId = null;
let historyScope = "agent";
let agentRequest = 0;
let conversations = [];
let view;
let listKey;
let listRequest = 0;

function session(id) {
  if (!sessions.has(id)) sessions.set(id, { draft: "", recipientId: null, workflowAgent: null, legacyWorkflow: false, notice: "", admitting: false, seenFailure: null });
  return sessions.get(id);
}

function remember(info, first = false) {
  const at = conversations.findIndex(item => item.id === info.id);
  if (historyScope === "agent" && info.default_agent_id !== activeAgentId) return;
  if (historyScope === "project" && info.project_id !== activeProjectId) return;
  // 曾经参与以服务端已保存的回合为准，不能从会话的默认助手推断。
  if (historyScope === "participant" && at < 0) return;
  if (first || at < 0) conversations = [info, ...conversations.filter(item => item.id !== info.id)];
  else conversations[at] = info;
}

function agentName(id) {
  return agents.find(agent => agent.id === id)?.name ?? ("助手 #" + id);
}

function projectName(id) {
  if (!id) return "无项目";
  return projects.find(project => project.id === id)?.name ?? ("项目 #" + id);
}

const search = byId("search");
search.addEventListener("input", showList);
document.querySelectorAll("[data-prompt]").forEach(button => {
  button.addEventListener("click", () => {
    if (input.disabled || input.value) return;
    input.value = button.dataset.prompt;
    input.dispatchEvent(new Event("input"));
    input.focus();
  });
});

function showList() {
  const query = search.value.trim().toLowerCase();
  const running = Boolean(view?.progress?.turns.length);
  const owners = conversations.map(info => historyScope === "project" ? agentName(info.default_agent_id) : projectName(info.project_id));
  const key = JSON.stringify([conversations, owners, view?.id, running, query]);
  if (key === listKey) return;
  listKey = key;
  const items = conversations.map((info, index) => {
    const selected = view?.id === info.id;
    const button = element("button", "sidebar-action conversation-link", info.title + (selected && running ? " · 回复中" : ""));
    button.type = "button";
    button.title = info.title;
    button.dataset.id = info.id;
    button.append(element("small", "conversation-owner", owners[index]));
    if (selected) button.setAttribute("aria-current", "true");
    return button;
  });
  const matches = items.filter(button => button.title.toLowerCase().includes(query));
  byId("history-empty").hidden = matches.length > 0;
  byId("history-empty").textContent = query ? "没有匹配的会话" : "暂无会话";
  list.replaceChildren(...matches);
  list.hidden = matches.length === 0;
}

function showContext(current) {
  byId("conversation-context").textContent = current.defaultAgentId ? projectName(current.projectId) + " · 负责助手 " + agentName(current.defaultAgentId) : "";
}

function updateHeader(current) {
  byId("conversation-title").textContent = current.info?.title ?? "新对话";
  showContext(current);
  menu.hidden = !current.id;
  const url = new URL(location.href);
  url.searchParams.set("conversation", current.id ?? "new");
  if (activeAgentId) url.searchParams.set("agent", activeAgentId);
  if (current.projectId) url.searchParams.set("project", current.projectId);
  else url.searchParams.delete("project");
  if (current.projectId || historyScope === "participant") url.searchParams.set("scope", historyScope);
  else url.searchParams.delete("scope");
  history.replaceState(null, "", url);
}

function showTurnActions() {
  const turn = view.progress?.turns[0];
  send.disabled = !view.ready || view.state.admitting || !input.value.trim();
  send.setAttribute("aria-label", turn ? "排队发送" : "发送");
  send.title = turn ? "回车排队，当前任务结束后再处理" : "回车发送，Shift + 回车换行";
  byId("queue-hint").hidden = !turn;
  steer.hidden = turn?.status !== "running" || !turn.can_steer;
  steer.disabled = steer.hidden || send.disabled;
  if (!steer.hidden) {
    steer.title = "补充给本轮的" + agentName(turn.agent_id) + "，下一次推理时生效。已开始的操作不会回滚。";
  }
  input.placeholder = steer.hidden ? "输入问题或描述任务…" : "补充要求后点「引导本轮」，回车排队发送…";
}

function showComposer() {
  const state = view.state;
  const collaboration = hasFeature("collaboration");
  input.disabled = !view.defaultAgentId;
  recipient.disabled = !view.ready;
  recipient.options[0].text = view.defaultAgentId ? "默认 · " + agentName(view.defaultAgentId) : "默认助手";
  recipient.value = state.recipientId == null ? "" : String(state.recipientId);
  const agentId = state.recipientId ?? view.defaultAgentId;
  if (collaboration) {
    if (state.workflowAgent !== agentId) state.workflowAgent = null;
    workflow.checked = state.workflowAgent != null;
    workflow.disabled = !view.ready;
    byId("turn-workflow-label").hidden = !workflow.checked && !agents.some(a => a.id === agentId && a.has_workflow);
  } else {
    if (state.workflowAgent != null) {
      state.workflowAgent = null;
      state.legacyWorkflow = true;
      state.recipientId = null;
      recipient.value = "";
    }
    workflow.checked = false;
    workflow.disabled = true;
    byId("turn-workflow-label").hidden = true;
  }
  if (input.value !== state.draft) input.value = state.draft;
  input.style.height = "auto";
  input.style.height = Math.min(input.scrollHeight, 180) + "px";
  showTurnActions();
  const errorText = byId("chat-error-text");
  if (errorText.textContent !== state.notice) errorText.textContent = state.notice;
  byId("chat-error").hidden = !state.notice;
}

recipient.addEventListener("change", () => {
  view.state.recipientId = Number(recipient.value) || null;
  showComposer();
});

workflow.addEventListener("change", () => {
  if (!hasFeature("collaboration")) {
    workflow.checked = false;
    view.state.workflowAgent = null;
    return;
  }
  view.state.workflowAgent = workflow.checked ? view.state.recipientId ?? view.defaultAgentId : null;
});

input.addEventListener("input", () => {
  view.state.draft = input.value;
  showComposer();
});
byId("dismiss-error").addEventListener("click", () => {
  view.state.notice = "";
  if (view.state.noticeFailure != null) {
    try { sessionStorage.setItem("dogo.dismissed." + view.id, String(view.state.noticeFailure)); }
    catch { /* 无持久存储时，seenFailure 仍能记住本页已看过的失败。 */ }
  }
  view.state.noticeFailure = null;
  showComposer();
});

function dismissed(id, failureId) {
  try { return sessionStorage.getItem("dogo.dismissed." + id) === String(failureId); }
  catch { return false; }
}

/** 切换时丢弃旧页面的轮询，保留该会话的草稿与错误。空白页直到首次发送才创建数据库记录。 */
function openView(info, writeUrl = true) {
  clearTimeout(view?.timer);
  view?.stream?.abort();
  if (info?.default_agent_id) selectConversation(info);
  const id = info?.id ?? null;
  const defaultAgentId = info?.default_agent_id ?? activeAgentId;
  const projectId = activeProjectId;
  const draftKey = "new:" + defaultAgentId + ":" + (projectId ?? "");
  const current = { id, info, defaultAgentId, projectId, draftKey, state: session(id ?? draftKey),
    ready: !id && Boolean(defaultAgentId), request: 0, progress: null, messages: [], children: [] };
  view = current;
  menu.open = false;
  if (writeUrl) updateHeader(current);
  showDelegations(current.id, current.children);
  byId("earlier").hidden = true;
  renderMessages([], [], agentName, stopTurn, true);
  byId("empty-chat").hidden = Boolean(id);
  showList();
  showComposer();
  if (id) refresh(current);
  return current;
}

byId("earlier").addEventListener("click", async event => {
  const current = view, cursor = current.earlier;
  if (!cursor) return;
  const control = event.currentTarget;
  control.disabled = true;
  try {
    const page = await api(chatPath(current.id) + "/messages?limit=30&before=" + cursor);
    if (view !== current || cursor !== current.earlier) return;
    const node = byId("chat-scroll"), distance = node.scrollHeight - node.scrollTop;
    current.messages = [...page.messages, ...current.messages];
    current.earlier = page.earlier;
    control.hidden = !page.earlier;
    renderMessages(current.messages, current.progress.turns, agentName, stopTurn, false, current.recovery);
    node.scrollTop = node.scrollHeight - distance;
  } catch (error) { control.textContent = "加载失败，点击重试"; }
  finally { control.disabled = false; }
});

function newChat() {
  if (!activeAgentId) return;
  if (view.id || !view.explicit) openView(null);
  view.explicit = true;
  updateHeader(view);
  reloadList();
  closeSidebar();
  input.focus();
}

byId("brand-home").addEventListener("click", newChat);
byId("new-chat").addEventListener("click", newChat);
list.addEventListener("click", event => {
  const id = Number(event.target.closest("button[data-id]")?.dataset.id);
  const info = conversations.find(item => item.id === id);
  if (!info) return;
  if (id !== view.id) openView(info);
  closeSidebar();
});

function notice(state, message, failureId = null) {
  state.notice = message;
  state.noticeFailure = failureId;
  if (state === view.state) showComposer();
}

/** 原文及其接收助手一起恢复。保留用户已输入的新草稿或已选择的接收者。 */
function recover(state, text, error, agentId, failureId = null, workflowAgent = null) {
  if (state.draft || (state.recipientId != null && state.recipientId !== agentId)) {
    const target = agentId == null ? "默认助手" : agentName(agentId);
    notice(state, error + "（原消息发给 " + target + "：" + text + "）", failureId);
    return;
  }
  state.draft = text;
  if (workflowAgent != null && !hasFeature("collaboration")) {
    // 协作入口隐藏时只保留正文，发送前需要确认改为普通发送。
    state.legacyWorkflow = true;
    state.recipientId = null;
    state.workflowAgent = null;
  } else {
    state.recipientId = agentId;
    state.workflowAgent = workflowAgent;
    state.legacyWorkflow = false;
  }
  notice(state, error, failureId);
}

// ******************************** 快照、轮询与停止 ********************************

function chatPath(id) {
  return "/conversations/" + id;
}

function schedule(current, full = false) {
  clearTimeout(current.timer);
  if (view === current && (full || current.progress?.turns.length)) {
    current.timer = setTimeout(() => refresh(current, !full), 1000);
  }
}

/** 只有当前视图最后一次请求可以更新 DOM。平时只查进度，有变化才读取完整历史。 */
async function refresh(current, progressOnly = false) {
  if (current !== view || !current.id) return;
  clearTimeout(current.timer);
  const request = ++current.request;
  const latest = () => view === current && request === current.request;
  try {
    if (progressOnly) {
      const progress = await api(chatPath(current.id) + "/progress");
      if (!latest()) return;
      const metadata = value => JSON.stringify(value, (key, item) => ["partial","commentary","activity"].includes(key) ? undefined : item);
      if (progress.turns.length && metadata(current.progress) === metadata(progress)) {
        current.progress = progress;
        renderMessages(current.messages, progress.turns, agentName, stopTurn, false, current.recovery);
        schedule(current);
        return;
      }
      if (JSON.stringify(progress) === JSON.stringify(current.progress)) {
        schedule(current);
        return;
      }
    }
    const data = await api(chatPath(current.id) + "/messages?limit=30");
    if (!latest()) return;
    if (data.conversation.parent_conversation_id != null) {
      // 直接打开子会话 ID 时也在父会话内查看，输入框始终对应可继续的会话。
      const parent = openView({ id: data.conversation.parent_conversation_id }, false);
      parent.fallback = current.fallback;
      parent.initialScope = current.initialScope;
      parent.requestedChild = data;
      return;
    }
    const opening = !current.ready;
    const ownerChanged = current.defaultAgentId !== data.conversation.default_agent_id;
    current.ready = true;
    current.info = data.conversation;
    current.defaultAgentId = data.conversation.default_agent_id;
    current.projectId = data.conversation.project_id ?? null;
    if (opening || ownerChanged) {
      selectConversation(data.conversation, current.initialScope, activeAgentId ?? current.fallback?.agentId);
    }
    current.initialScope = undefined;
    current.progress = data.progress;
    current.recovery = data.paused ? { ...data.paused, solo: true } : data.recovery;
    if (!current.stream) {
      current.stream = new AbortController();
      watchEvents(chatPath(current.id)+"/events", current.stream.signal, ({ progress, version }) => {
        if (current !== view) return;
        const changed = current.version !== undefined && current.version !== version;
        current.version = version;
        if (changed || progress.turns.map(t=>t.id).join() !== current.progress.turns.map(t=>t.id).join()
            || progress.last_failure?.id !== current.progress.last_failure?.id) {
          refresh(current);
        } else if (JSON.stringify(progress) !== JSON.stringify(current.progress)) {
          current.progress = progress;
          showTurnActions();
          renderMessages(current.messages, progress.turns, agentName, stopTurn, false, current.recovery);
        }
      });
    }
    const grown = current.messages.length < data.messages.length;
    current.messages = data.messages;
    current.earlier = data.earlier;
    byId("earlier").hidden = !current.earlier;
    current.children = data.children ?? [];
    remember(data.conversation);
    updateHeader(current);
    showDelegations(current.id, current.children, { reveal: current.requestedChild });
    current.requestedChild = null;
    renderMessages(data.messages, data.progress.turns, agentName, stopTurn, opening, current.recovery);
    if (grown && !opening) {
      if (historyScope === "participant") reloadList();
      changes.postMessage({ historyChanged: current.id });
    }
    const state = current.state;
    if (state.notice === current.readError) notice(state, "");
    current.readError = null;
    const failure = data.progress.last_failure;
    if (failure && failure.id !== state.seenFailure && failure.id !== data.recovery?.id) {
      state.seenFailure = failure.id;
      if (!dismissed(current.id, failure.id)) {
        recover(state, failure.message, failure.error, failure.agent_id, failure.id, failure.workflow ? failure.agent_id : null);
      }
    }
    showList();
    showComposer();
    schedule(current);
  } catch (error) {
    if (!latest()) return;
    if (error.status === 404) {
      conversations = conversations.filter(item => item.id !== current.id);
      const draft = current.state.draft;
      sessions.delete(current.id);
      if (!activeAgentId && current.fallback) {
        const { agentId, projectId, scope } = current.fallback;
        selectContext(agentId, projectId, scope);
        reloadList();
      }
      const fresh = openView(null);
      if (!fresh.state.draft) fresh.state.draft = draft;
      notice(fresh.state, "该会话已删除");
      return;
    }
    current.readError = "读取会话失败：" + error.message;
    if (!current.state.notice || current.state.notice === current.readError) notice(current.state, current.readError);
    schedule(current, true);
  }
}

async function stopTurn(turnId) {
  const current = view;
  try {
    await api(chatPath(current.id) + "/turns/" + turnId, { method: "DELETE" });
    changes.postMessage(current.id);
  } catch (error) {
    if (error.status !== 404) notice(current.state, error.message);
  }
  await refresh(current);
}

// ******************************** 提交、命名与删除 ********************************

// 把目标 Run 一同计入重试标识；引导失败时保留原草稿，不自动转为排队。
async function postTurn(current, body, run = null) {
  const state = current.state;
  const payload = JSON.stringify([run, body]);
  if (state.admission?.payload !== payload) {
    state.admission = { payload, id: Array.from(crypto.getRandomValues(new Uint32Array(4))).join("-") };
  }
  body.request_id = state.admission.id;
  const path = chatPath(current.id) + "/turns" + (run == null ? "" : "/" + run + "/steer");
  await api(path, { method: "POST", body });
  state.admission = null;
  changes.postMessage(current.id);
}

steer.addEventListener("click", async () => {
  const current = view;
  const state = current.state;
  const turn = current.progress?.turns[0];
  const draft = state.draft;
  if (!current.ready || !draft.trim() || state.admitting || turn?.status !== "running" || !turn.can_steer) return;
  state.admitting = true;
  notice(state, "");
  try {
    await postTurn(current, { message: draft.trim() }, turn.id);
    if (state.draft === draft) state.draft = "";
  } catch (error) {
    notice(state, error.message);
  } finally {
    state.admitting = false;
    if (view.state === state) showComposer();
    if (current.id === view.id) refresh(view);
  }
});

form.addEventListener("submit", async event => {
  event.preventDefault();
  const current = view;
  const state = current.state;
  const text = state.draft.trim();
  if (!text || !current.ready || state.admitting) return;
  const collaboration = hasFeature("collaboration");
  const legacy = state.legacyWorkflow || (!collaboration && state.workflowAgent != null);
  if (legacy) {
    if (!confirm("旧协作草稿将改为普通发送，是否继续？")) return;
    state.legacyWorkflow = false;
    state.workflowAgent = null;
    state.recipientId = null;
  }
  const recipientId = state.recipientId;
  const workflowAgent = collaboration ? state.workflowAgent : null;
  state.workflowAgent = null;
  state.admitting = true;
  state.draft = "";
  state.recipientId = null;
  notice(state, "");
  try {
    if (!current.id) {
      // 即使切到别的会话，首条消息仍属于在此创建的会话。
      sessions.delete(current.draftKey);
      const info = await api("/conversations", { method: "POST", body: { agent_id: current.defaultAgentId, project_id: current.projectId } });
      current.id = info.id;
      current.info = info;
      sessions.set(info.id, state);
      remember(info, true);
      if (current === view) updateHeader(current);
      showList();
    }
    const body = { message: text };
    if (state.space) body.workspace_id=state.space;
    if (recipientId != null) body.agent_id = recipientId;
    if (workflowAgent != null) { body.agent_id = workflowAgent; body.workflow = true; }
    await postTurn(current, body);
  } catch (error) {
    const draftKey = current.draftKey;
    if (!current.id && !sessions.has(draftKey)) sessions.set(draftKey, state);
    recover(current.id ? state : sessions.get(draftKey), text, error.message, recipientId, null, workflowAgent);
  } finally {
    state.admitting = false;
    if (view.state === state) showComposer();
    if (current.id === view.id && current.id) refresh(view);
  }
});

input.addEventListener("keydown", event => {
  if (event.key === "Enter" && !event.shiftKey && !event.isComposing && event.keyCode !== 229) {
    event.preventDefault();
    form.requestSubmit();
  }
});

byId("rename-chat").addEventListener("click", async () => {
  menu.open = false;
  const current = view;
  const title = prompt("会话名称", current.info.title)?.trim();
  if (!title || title === current.info.title) return;
  try {
    const info = await api(chatPath(current.id), { method: "PATCH", body: { title } });
    remember(info);
    if (view.id === info.id) {
      view.info = info;
      updateHeader(view);
      refresh(view);
    }
    showList();
    changes.postMessage(info.id);
  } catch (error) { notice(current.state, error.message); }
});

setupHandoff(() => view, () => agents, info => {
  if (view.id === info.id) {
    view.info = info;
    view.defaultAgentId = info.default_agent_id;
    selectConversation(info);
    updateHeader(view);
    showComposer();
    refresh(view);
  }
  reloadList();
  changes.postMessage(info.id);
});

byId("delete-chat").addEventListener("click", async () => {
  menu.open = false;
  const current = view;
  if (!confirm("永久删除「" + current.info.title + "」及其全部消息？")) return;
  try {
    await api(chatPath(current.id), { method: "DELETE" });
    conversations = conversations.filter(item => item.id !== current.id);
    sessions.delete(current.id);
    if (view.id === current.id) openView(null);
    showList();
    changes.postMessage(current.id);
  } catch (error) { notice(current.state, error.message); }
});

document.addEventListener("click", event => {
  if (menu.open && !menu.contains(event.target)) menu.open = false;
});
menu.addEventListener("keydown", event => {
  if (event.key === "Escape") {
    menu.open = false;
    menu.querySelector("summary").focus();
  }
});

// ******************************** 页面加载与跨标签同步 ********************************

function listFilter() {
  if (historyScope === "project") return "project_id=" + activeProjectId;
  if (historyScope === "participant") return "participant_agent_id=" + activeAgentId;
  return "agent_id=" + activeAgentId;
}

async function loadList() {
  if (!activeAgentId) return;
  const request = ++listRequest;
  const data = await api("/conversations?" + listFilter());
  if (request !== listRequest) return;
  conversations = data.conversations;
  showList();
}

function reloadList() {
  const filter = listFilter();
  loadList().catch(error => {
    if (filter === listFilter()) notice(view.state, error.message);
  });
}

/** 历史每次只按一个维度查询；选中的助手和项目共同决定下一段会话的归属。 */
function selectContext(agentId, projectId, scope = historyScope) {
  const previous = listFilter();
  if (agentId !== activeAgentId) {
    activeAgentId = agentId;
    setToolAgent(agentId);
    showAgents(agents, agentId);
    byId("new-project").disabled = byId("project-select").disabled = !agentId;
  }
  if (projectId !== activeProjectId) {
    activeProjectId = projectId;
    showProjects(projects, projectId);
  }
  historyScope = !projectId && scope === "project" ? "agent" : scope;
  const picker = byId("history-scope");
  picker.value = historyScope;
  picker.disabled = !activeAgentId;
  picker.querySelector('[value="project"]').disabled = !activeProjectId;
  if (previous === listFilter()) return false;
  ++listRequest;
  conversations = [];
  showList();
  return true;
}

/** 从参与历史进入会话时继续浏览原助手，当前会话可由另一位助手负责。 */
function selectConversation(info, scope = historyScope, participantId = activeAgentId) {
  const agentId = scope === "participant" && participantId ? participantId : info.default_agent_id;
  if (selectContext(agentId, info.project_id, scope)) reloadList();
}

function startDraft(agentId, projectId, scope = historyScope) {
  selectContext(agentId, projectId, scope);
  openView(null);
  reloadList();
}

async function loadAgents() {
  const request = ++agentRequest;
  const data = await api("/agents");
  if (request === agentRequest) {
    agents = data.agents;
    showAgentCatalog();
  }
  return data.default_agent_id;
}

function showAgentCatalog() {
  showAgents(agents, activeAgentId);
  recipient.replaceChildren(new Option("默认助手", ""), ...agents.map(agent => new Option(agent.name, String(agent.id))));
  showList();
  showContext(view);
  showDelegations(view.id, view.children, { namesChanged: true });
  showComposer();
  if (view.ready) renderMessages(view.messages, view.progress?.turns ?? [], agentName, stopTurn, false, view.recovery);
}

async function loadProjects() {
  const data = await api("/projects");
  // 项目只能新增；保留列表请求发出后刚在本标签页建好的项目。
  const byProjectId = new Map(projects.map(project => [project.id, project]));
  for (const project of data.projects) byProjectId.set(project.id, project);
  projects = [...byProjectId.values()];
  showProjects(projects, activeProjectId);
  showList();
  showContext(view);
}

setupToolSettings(() => activeAgentId);
byId("agent-select").addEventListener("change", event => startDraft(Number(event.target.value), activeProjectId));
byId("project-select").addEventListener("change", event => {
  startDraft(activeAgentId, Number(event.target.value) || null, "project");
});
byId("history-scope").addEventListener("change", event => {
  if (selectContext(activeAgentId, activeProjectId, event.target.value)) reloadList();
  updateHeader(view);
});
setupProjectEditor((project, active) => {
  if (!projects.some(item => item.id === project.id)) projects.push(project);
  showProjects(projects, activeProjectId);
  if (active) startDraft(activeAgentId, project.id, "project");
  changes.postMessage({ projectsChanged: true });
});
setupAgentEditor((agent, created) => {
  ++agentRequest;
  const summary = { id: agent.id, name: agent.name, model: agent.model,
    has_workflow: Boolean(agent.preferences?.auto_split || agent.preferences?.workflow?.length) };
  const at = agents.findIndex(item => item.id === agent.id);
  if (at < 0) agents.push(summary);
  else agents[at] = summary;
  showAgentCatalog();
  if (created) startDraft(agent.id, activeProjectId);
  changes.postMessage({ agentsChanged: true, agent_id: agent.id, revision: agent.revision });
});

changes.addEventListener("message", event => {
  if (event.data?.mcpChanged || event.data?.toolPolicyChanged) return;
  if (event.data?.projectsChanged) {
    loadProjects().catch(error => notice(view.state, error.message));
    return;
  }
  if (event.data?.agentsChanged) {
    loadAgents().catch(error => notice(view.state, error.message));
    return;
  }
  reloadList();
  if (event.data === view.id || event.data?.historyChanged === view.id) refresh(view);
});
document.addEventListener("visibilitychange", () => {
  if (document.hidden) return;
  api("/capabilities").then(applyServerFeatures).catch(() => applyServerFeatures({}));
  reloadList();
  if (view.id) refresh(view);
});

async function initialize() {
  const params = new URLSearchParams(location.search);
  const [defaultId] = await Promise.all([loadAgents(), loadProjects()]);
  const features = await api("/capabilities").catch(() => ({}));
  applyServerFeatures(features);
  assemblePlugins(features.plugins ?? []);
  byId("bench-open").hidden = !features.management;
  byId("command-settings").hidden = !features.management;
  const requestedAgent = Number(params.get("agent"));
  const fallbackId = agents.some(agent => agent.id === requestedAgent) ? requestedAgent : defaultId;
  const requestedProject = Number(params.get("project"));
  const projectId = projects.some(project => project.id === requestedProject) ? requestedProject : null;
  const requestedScope = params.get("scope");
  const scope = requestedScope === "participant" ? "participant" : projectId && requestedScope !== "agent" ? "project" : "agent";
  const requested = params.get("conversation");
  if (requested && requested !== "new" && /^[1-9]\d*$/.test(requested) && Number.isSafeInteger(Number(requested))) {
    // 直链只需会话 ID，读取消息后用实际的助手和项目修正导航。
    const current = openView({ id: Number(requested) }, false);
    current.initialScope = scope;
    current.fallback = { agentId: fallbackId, projectId, scope };
    return;
  }
  selectContext(fallbackId, projectId, scope);
  const initial = openView(null);
  await loadList();
  if (view !== initial || initial.id || initial.state.admitting || input.value || initial.explicit) return;
  if (!requested && conversations.length) openView(conversations[0]);
  else if (requested && requested !== "new") notice(initial.state, "该会话不存在");
}

workbench(()=>({id:view.id,projectId:view.projectId,agentId:view.state.recipientId??view.defaultAgentId,
  agents, workspaceId:view.state.space,setSpace:id=>{view.state.space=id;},
  openChat:info=>{selectConversation(info, info.project_id ? "project" : "agent");openView(info);}}),async agent=>{
    changes.postMessage({agentsChanged:true,agent_id:agent.id,revision:agent.revision});
    await loadAgents();
  });
openView(null, false);
initialize().catch(error => notice(view.state, error.message));

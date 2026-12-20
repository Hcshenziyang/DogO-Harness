import "./vendor/markdown-it.min.js";
import { stepTitle } from "./run-trace.js";
import { byId, element } from "./ui.js";
import { api } from "./api.js";
import { hasFeature, pluginModule } from "./features.js";

// ******************************** Markdown 与复制 ********************************

// 禁用原始 HTML 和外部图片，模型文本只通过 Markdown 规则生成标记。
const markdown = window.markdownit({ html: false, breaks: true }).disable("image");
markdown.validateLink = url => /^(https?:\/\/|mailto:)/i.test(url);

function copyButton(text, label) {
  const button = element("button", "btn-bubble-action", "复制");
  button.type = "button";
  button.setAttribute("aria-label", label);
  let timer;
  button.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = "已复制";
    } catch {
      button.textContent = "复制失败";
    }
    clearTimeout(timer);
    timer = setTimeout(() => { button.textContent = "复制"; }, 1800);
  });
  return button;
}

/** 使用实际代码节点的文本复制，保留缩进和换行。 */
function renderMarkdown(bubble, content) {
  bubble.innerHTML = markdown.render(content);
  for (const link of bubble.querySelectorAll("a[href]")) {
    link.target = "_blank";
    link.rel = "noopener noreferrer";
  }
  for (const code of bubble.querySelectorAll("pre > code")) {
    const pre = code.parentElement;
    const block = element("div", "code-block");
    const bar = element("div", "code-heading");
    const wrap = element("button", "btn-bubble-action", "自动换行");
    wrap.type = "button";
    wrap.onclick = () => {
      wrap.textContent = pre.classList.toggle("wrapped") ? "横向滚动" : "自动换行";
    };
    bar.append(element("span", "", code.className.replace(/^language-/, "")), wrap, copyButton(code.textContent, "复制代码"));
    pre.replaceWith(block);
    block.append(bar, pre);
  }
  for (const table of bubble.querySelectorAll("table")) {
    const tsv = Array.from(table.rows, row => Array.from(row.cells, cell => cell.textContent).join("\t")).join("\n");
    const copy = copyButton(tsv, "复制表格");
    copy.title = "复制到电子表格";
    table.after(copy);
  }
  for (const item of bubble.querySelectorAll("li")) {
    const first = item.firstChild?.nodeName === "P" ? item.firstChild.firstChild : item.firstChild;
    if (first?.nodeType !== Node.TEXT_NODE) continue;
    const match = first.data.match(/^\[([ xX])\]\s+/);
    if (!match) continue;
    const check = element("input");
    check.type = "checkbox";
    check.checked = match[1] !== " ";
    check.disabled = true;
    first.deleteData(0, match[0].length);
    first.before(check, " ");
    item.style.listStyle = "none";
  }
}

// ******************************** 气泡与阅读位置 ********************************

const messages = byId("messages");
const scroll = byId("chat-scroll");
const bottom = byId("scroll-bottom");
let previous = [];

function nearBottom() {
  return scroll.scrollHeight - scroll.scrollTop - scroll.clientHeight <= 80;
}

function updateBottomButton() {
  bottom.hidden = nearBottom();
}

bottom.addEventListener("click", () => scroll.scrollTo({ top: scroll.scrollHeight, behavior: "smooth" }));
scroll.addEventListener("scroll", updateBottomButton, { passive: true });
new ResizeObserver(updateBottomButton).observe(scroll);

function stopButton(id, running, stopTurn) {
  const stop = element("button", "btn-bubble-action", running ? "停止" : "取消排队");
  stop.type = "button";
  if (running) stop.title = "停止本轮，已发出的工具操作可能仍会执行";
  stop.addEventListener("click", async () => {
    stop.disabled = true;
    try { await stopTurn(id); } finally { stop.disabled = false; }
  });
  return stop;
}

function messageRow(item, stopTurn) {
  if (item.role === "paused") {
    const row = element("div", "conversation-work");
    const button = element("button", "work-summary", item.pending ? "已暂停 · 请核对未知结果" : "已暂停");
    button.type = "button";
    button.dataset.trace = item.id;
    button.setAttribute("aria-haspopup", "dialog");
    button.append(element("span", null, item.pending ? "查看记录 ›" : "查看与恢复 ›"));
    row.append(button);
    return row;
  }
  if (item.role === "team") {
    const { id, status, total, done, question, pausing, error } = item.summary;
    const row = element("div", "conversation-work");
    const collaboration = hasFeature("collaboration");
    const managed = !byId("bench-open").hidden;
    const button = element(managed ? "button" : "div", "work-summary");
    const heading = item.pending ? "等待审批" : question && status === "running" ? "等待回答" :
      pausing && status === "running" ? "将在下一步暂停" :
      item.summary.revising && status === "running" ? "按审查意见返工" :
      item.summary.reviewing_again && status === "running" ? "正在复审" :
      ({succeeded:"协作完成",failed:"协作未通过",paused:"协作已暂停",cancelled:"已停止",interrupted:"已中断"})[status] ??
      (done===total?"正在复核":"正在协作");
    const meter = element("progress");
    meter.setAttribute("aria-hidden","true");
    meter.max = total;
    meter.value = done;
    button.append(heading, meter, done+"/"+total);
    if (managed) {
      button.type = "button";
      button.dataset.collaboration = id;
      button.setAttribute("aria-haspopup","dialog");
      button.setAttribute("aria-controls","workbench");
      button.append(element("span",null,"查看详情 ›"));
    } else if (status === "running" && !item.streaming) {
      button.append(stopButton(id, true, stopTurn));
    }
    row.append(button);
    if (error && status !== "paused") row.append(element("p","bench-error",error));
    return row;
  }
  const stopped = item.status === "cancelled";
  const row = element("div", "message " + item.role + (stopped ? " stopped" : item.status ? " pending" : ""));
  if (item.agent_id != null) row.dataset.agentId = item.agent_id;
  const avatar = element("div", "avatar");
  avatar.setAttribute("aria-hidden", "true");
  if (item.role === "user") avatar.textContent = "我";
  else avatar.append(document.querySelector(".brand-logo svg").cloneNode(true));

  const wrap = element("div", "bubble-wrap");
  if (item.steering) {
    const state = { pending: "引导本轮 · 等待生效", applied: "已加入本轮", unapplied: "引导本轮 · 未生效" };
    wrap.append(element("div", "message-author steer-note", state[item.steering]));
  } else if (item.author) {
    wrap.append(element("div", "message-author", item.role === "user" ? "发给 " + item.author : item.author));
  }
  const bubble = element("div", "bubble");
  const actions = element("div", "message-actions");
  if (item.status && !stopped) {
    const running = item.status === "running";
    if (item.commentary) {
      bubble.append(element("div", "turn-commentary", item.commentary));
    }
    if (item.content) {
      const partial = element("div", "partial");
      renderMarkdown(partial, item.content);
      bubble.append(partial);
    }
    const indicator = element("div", "turn-indicator");
    bubble.append(indicator);
    if (running && item.pending && !byId("bench-open").hidden) {
      const review = element("button", "btn-bubble-action", "等待审批 · 查看请求");
      review.type = "button";
      review.dataset.approval = item.id;
      review.setAttribute("aria-haspopup", "dialog");
      review.setAttribute("aria-controls", "workbench");
      indicator.append(review);
    } else if (running) {
      indicator.append(element("span", "turn-action", item.action));
    } else {
      indicator.textContent = item.status === "queued" ? "排队中" : "正在停止…";
    }
    if (running && !byId("bench-open").hidden) {
      const trace = element("button", "btn-bubble-action", "执行追踪");
      trace.type = "button";
      trace.dataset.trace = item.id;
      trace.setAttribute("aria-haspopup", "dialog");
      trace.setAttribute("aria-controls", "workbench");
      indicator.append(trace);
    }
    if (item.status !== "stopping") indicator.append(stopButton(item.id, running, stopTurn));
  } else {
    if (item.role === "assistant" && item.content) {
      renderMarkdown(bubble, item.content);
      const toggle = element("button", "btn-bubble-action", "原文");
      toggle.type = "button";
      toggle.onclick = () => {
        const raw = bubble.classList.toggle("raw-markdown");
        toggle.textContent = raw ? "排版" : "原文";
        if (raw) bubble.textContent = item.content;
        else renderMarkdown(bubble, item.content);
      };
      actions.append(toggle);
      if (!stopped) item.delivery?.replyCheck(actions, item.content, { element, api });
    }
    else bubble.textContent = item.content;
    if (item.content) actions.append(copyButton(item.content, item.role === "assistant" ? "复制回复" : "复制消息"));
  }
  wrap.append(bubble);
  if (stopped) {
    wrap.append(element("div", "stop-note", item.content ? "已停止 · 回复未完成" : "已停止，尚未生成回复"));
  }
  if (actions.childElementCount) wrap.append(actions);
  row.append(avatar, wrap);
  return row;
}

/** 打开会话时定位到末尾；轮询时保留相同气泡节点和用户的阅读位置。 */
export function renderMessages(history, turns, agentName, stopTurn, open = false, recovery = null) {
  const follow = open || nearBottom();
  const rows = [];
  const card = (summary,pending=false,streaming=false) => rows.push({role:"team",summary,pending,streaming,id:summary.id,content:JSON.stringify([summary,pending,streaming])});
  for (const item of history) {
    rows.push({ ...item, delivery: pluginModule("delivery"), author: item.agent_id == null ? null : agentName(item.agent_id) });
    if (item.collaboration) card(item.collaboration);
  }
  if (!turns.length && recovery) {
    rows.push({role:"user",content:recovery.message});
    if (recovery.solo) rows.push({role:"paused", id:recovery.id, pending:recovery.unknown});
    else card(recovery);
  }
  for (const turn of turns) {
    const identity = { agent_id: turn.agent_id, author: agentName(turn.agent_id) };
    rows.push({ ...identity, role: "user", content: turn.message });
    for (const item of turn.steering ?? []) {
      rows.push({ ...identity, role: "user", content: item.message, steering: item.pending ? "pending" : "applied" });
    }
    if (turn.collaboration) {
      card(turn.collaboration,turn.command?.pending,Boolean(turn.partial));
      if (!turn.partial && !turn.commentary) continue;
    }
    const action = turn.pausing ? "当前步骤结束后暂停" :
      turn.activity && turn.activity.kind !== "model" ? stepTitle(turn.activity) :
      turn.partial ? "正在回复" : "正在处理";
    rows.push({ ...identity, role: "assistant", status: turn.status, id: turn.id, action,
      commentary: turn.commentary, pending: !turn.collaboration && turn.command?.pending, content: turn.partial });
  }
  if (open) {
    messages.replaceChildren();
    previous = [];
  }
  rows.forEach((item, index) => {
    const old = previous[index];
    if (old && old.delivery === item.delivery && old.commentary === item.commentary && old.action === item.action && old.role === item.role && old.content === item.content && old.status === item.status && old.pending === item.pending
        && old.steering === item.steering && old.id === item.id && old.agent_id === item.agent_id && old.author === item.author) return;
    const row = messageRow(item, stopTurn);
    if (messages.children[index]) messages.children[index].replaceWith(row);
    else messages.append(row);
  });
  while (messages.childElementCount > rows.length) messages.lastElementChild.remove();
  previous = rows;
  byId("empty-chat").hidden = rows.length > 0;
  if (follow) scroll.scrollTop = scroll.scrollHeight;
  updateBottomButton();
}

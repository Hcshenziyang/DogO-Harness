import "./vendor/markdown-it.min.js";
import { byId, element } from "./ui.js";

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

function messageRow(item, stopTurn) {
  const row = element("div", "message " + item.role + (item.status ? " pending" : ""));
  if (item.agent_id != null) row.dataset.agentId = item.agent_id;
  const avatar = element("div", "avatar");
  avatar.setAttribute("aria-hidden", "true");
  if (item.role === "user") avatar.textContent = "我";
  else avatar.append(document.querySelector(".brand-logo svg").cloneNode(true));

  const wrap = element("div", "bubble-wrap");
  if (item.author) {
    wrap.append(element("div", "message-author", item.role === "user" ? "发给 " + item.author : item.author));
  }
  const bubble = element("div", "bubble");
  const actions = element("div", "message-actions");
  if (item.status) {
    const running = item.status === "running";
    if (item.content) {
      const partial = element("div", "partial");
      renderMarkdown(partial, item.content);
      bubble.append(partial);
    }
    const indicator = element("div", "turn-indicator");
    bubble.append(indicator);
    indicator.textContent = running ? "回复中…" : item.status === "queued" ? "排队中" : "正在停止…";
    if (item.status !== "stopping") {
      const stop = element("button", "btn-bubble-action", running ? "停止" : "取消排队");
      stop.type = "button";
      if (running) stop.title = "停止本轮，已发出的工具操作可能仍会执行";
      stop.addEventListener("click", async () => {
        stop.disabled = true;
        try { await stopTurn(item.id); } finally { stop.disabled = false; }
      });
      indicator.append(stop);
    }
  } else {
    if (item.role === "assistant") {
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
    }
    else bubble.textContent = item.content;
    actions.append(copyButton(item.content, item.role === "assistant" ? "复制回复" : "复制消息"));
  }
  wrap.append(bubble);
  if (actions.childElementCount) wrap.append(actions);
  row.append(avatar, wrap);
  return row;
}

/** 打开会话时定位到末尾；轮询时保留相同气泡节点和用户的阅读位置。 */
export function renderMessages(history, turns, agentName, stopTurn, open = false) {
  const follow = open || nearBottom();
  const rows = history.map(item => ({ ...item, author: item.agent_id == null ? null : agentName(item.agent_id) }));
  for (const turn of turns) {
    const identity = { agent_id: turn.agent_id, author: agentName(turn.agent_id) };
    rows.push({ ...identity, role: "user", content: turn.message }, { ...identity, role: "assistant", status: turn.status, id: turn.id, content: turn.partial });
  }
  if (open) {
    messages.replaceChildren();
    previous = [];
  }
  rows.forEach((item, index) => {
    const old = previous[index];
    if (old && old.role === item.role && old.content === item.content && old.status === item.status
        && old.id === item.id && old.agent_id === item.agent_id && old.author === item.author) return;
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

import { api } from "./api.js";
import { byId, element } from "./ui.js";
import { hasFeature } from "./features.js";

/** 父会话快照提供已完成的子任务列表。展开某一项时才读取它的消息。 */
export function setupDelegations(agentName) {
  const section = byId("delegated-children");
  const list = byId("delegation-list");
  const records = new Map();
  let parentId;

  function renderHistory(record) {
    const rows = record.messages.map(message => {
      const row = element("div", "delegation-message");
      const author = message.role === "assistant" ? record.child.worker_name ?? agentName(message.agent_id ?? record.child.default_agent_id) : "任务";
      row.append(element("strong", "", author), element("div", "delegation-text", message.content));
      return row;
    });
    if (!rows.length) rows.push(element("p", "", "没有可显示的消息"));
    record.body.replaceChildren(...rows);
  }

  async function load(record) {
    if (record.loading || record.messages || records.get(record.child.id) !== record) return;
    record.loading = true;
    record.body.textContent = "正在读取…";
    try {
      const data = await api("/conversations/" + record.child.id + "/messages");
      if (records.get(record.child.id) !== record) return;
      record.messages = data.messages;
      renderHistory(record);
    } catch (error) {
      if (records.get(record.child.id) !== record) return;
      const retry = element("button", "btn btn-ghost", "重试");
      retry.type = "button";
      retry.addEventListener("click", () => load(record));
      record.body.replaceChildren(element("p", "", error.message), retry);
    } finally {
      record.loading = false;
    }
  }

  function create(child) {
    const node = element("details", "delegation-record");
    node.dataset.id = child.id;
    const summary = element("summary");
    const body = element("div", "delegation-history");
    node.append(summary, body);
    const record = { child, node, summary, body, loading: false, messages: null };
    node.addEventListener("toggle", () => { if (node.open) load(record); });
    return record;
  }

  return function show(id, children, { namesChanged = false, reveal } = {}) {
    if (hasFeature("collaboration") && !byId("bench-open").hidden) {
      children = children.filter(child => !child.worker_name || child.id === reveal?.conversation.id);
    }
    if (id !== parentId) {
      parentId = id;
      records.clear();
      list.replaceChildren();
      section.open = false;
    }
    const visible = new Set(children.map(child => child.id));
    for (const [key, record] of records) {
      if (visible.has(key)) continue;
      record.node.remove();
      records.delete(key);
    }
    children.forEach((child, index) => {
      const record = records.get(child.id) ?? create(child);
      records.set(child.id, record);
      record.child = child;
      record.summary.textContent = (child.worker_name ?? agentName(child.default_agent_id)) + " · " + child.title;
      if (list.children[index] !== record.node) list.insertBefore(record.node, list.children[index] ?? null);
      if (reveal?.conversation.id === child.id) {
        record.messages = reveal.messages;
        record.node.open = section.open = true;
        renderHistory(record);
      } else if (namesChanged && record.messages) {
        renderHistory(record);
      }
    });
    byId("delegation-count").textContent = String(children.length);
    section.hidden = children.length === 0;
  };
}

import { api } from "./api.js";
import { changes } from "./changes.js";
import { byId, element } from "./ui.js";
import { hasFeature, pluginModule } from "./features.js";

export function setupToolSettings(currentAgent) {
  const dialog = byId("tool-dialog");
  const form = byId("tool-form");
  const save = byId("save-tools");
  const error = byId("tool-error");
  let memoryField;
  let edit;
  setupExecutionSettings(() => edit);

  const hideField = (formNode, name, hidden) => {
    const field = formNode.elements.namedItem(name);
    const label = field?.closest("label");
    if (label) label.hidden = hidden;
    if (field) field.hidden = hidden;
  };
  const commands = form.elements.run_command;
  function updateQueries() {
    form.elements.auto_directory_queries.disabled = !commands.checked;
  }
  commands.addEventListener("change", updateQueries);

  function feedback(message = "") {
    error.textContent = message;
    error.hidden = !message;
  }

  byId("edit-tools").addEventListener("click", async () => {
    const session = { agentId: currentAgent(), name: byId("agent-select").selectedOptions[0]?.text };
    if (!session.agentId) return;
    memoryField?.remove();
    memoryField = pluginModule("memory")?.permission(form);
    session.switches = form.querySelectorAll('input[type="checkbox"]');
    hideField(form, "delegate_task", !hasFeature("collaboration"));
    edit = session;
    form.reset();
    byId("tool-title").textContent = "内置工具 · " + session.name;
    feedback();
    for (const input of session.switches) input.disabled = true;
    save.disabled = true;
    dialog.showModal();
    try {
      const policy = await api("/agents/" + session.agentId + "/tools");
      if (edit !== session || !dialog.open) return;
      session.revision = policy.revision;
      session.memoryUpdate = policy.memory_update;
      for (const input of session.switches) {
        input.checked = policy[input.name] === true;
        input.disabled = false;
      }
      updateQueries();
      save.disabled = false;
    } catch (err) {
      if (edit === session) feedback(err.message);
    }
  });
  changes.addEventListener("message", event => {
    if (dialog.open && event.data?.toolPolicyChanged === edit?.agentId) {
      feedback("另一个标签页已保存工具设置，请重新打开查看最新内容。");
      save.disabled = true;
    }
  });
  byId("close-tools").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => { if (!dialog.open) edit = null; });
  form.addEventListener("submit", async event => {
    event.preventDefault();
    if (!edit || save.disabled) return;
    const session = edit;
    const body = { revision: session.revision, memory_update: session.memoryUpdate };
    for (const input of session.switches) body[input.name] = input.checked;
    feedback();
    save.disabled = true;
    try {
      await api("/agents/" + session.agentId + "/tools", { method: "PUT", body });
      changes.postMessage({ toolPolicyChanged: session.agentId });
      if (edit === session && dialog.open) dialog.close();
    } catch (err) {
      if (edit === session) {
        feedback(err.message);
        save.disabled = err.status === 409;
      }
    }
  });
}

// 执行设置有独立的版本号和保存操作。撤销授权时保留尚未保存的设置。
function setupExecutionSettings(current) {
  const dialog = byId("execution-dialog"), form = byId("execution-form");
  const save = byId("save-execution"), error = byId("execution-error"), grants = byId("command-grants");
  const fields = form.querySelectorAll("input, textarea");
  const hideExecutionField = (name, hidden) => {
    const field = form.elements.namedItem(name);
    const label = field?.closest("label");
    if (label) label.hidden = hidden;
    if (field) field.hidden = hidden;
  };
  const scopes = { task: "任务", session: "会话", workspace: "工作目录" };
  let edit;
  const feedback = (message = "") => {
    error.textContent = message;
    error.hidden = !message;
  };
  function renderGrants(session) {
    grants.replaceChildren();
    if (!session.grants.length) grants.append(element("p", "edit-hint", "暂无临时授权"));
    for (const grant of session.grants) {
      const item = element("div", "command-grant");
      const expires = new Date(grant.expires_at * 1000).toLocaleString();
      const info = [scopes[grant.scope], grant.isolated ? "隔离" : "本机", grant.directory, "到期 " + expires];
      const row = element("div", "bench-row");
      const revoke = element("button", null, "撤销");
      revoke.type = "button";
      revoke.onclick = async () => {
        revoke.disabled = true;
        try {
          await api(session.path + "/" + grant.id, { method: "DELETE" });
          if (edit !== session) return;
          session.grants = session.grants.filter(g => g.id !== grant.id);
          renderGrants(session);
        } catch (err) {
          if (edit === session) feedback(err.message);
          revoke.disabled = false;
        }
      };
      row.append(element("code", null, grant.command), revoke);
      item.append(row, element("p", "edit-hint", info.join(" · ")));
      grants.append(item);
    }
  }
  byId("edit-execution").onclick = async () => {
    hideExecutionField("child_commands", !hasFeature("collaboration"));
    hideExecutionField("child_mcp", !hasFeature("collaboration"));
    const agent = current();
    if (!agent) return;
    const session = edit = { path: "/agents/" + agent.agentId + "/execution" };
    byId("execution-title").textContent = "执行设置 · " + agent.name;
    feedback();
    form.reset();
    grants.replaceChildren();
    for (const field of fields) field.disabled = true;
    save.disabled = true;
    dialog.showModal();
    try {
      const { rules, grants } = await api(session.path);
      if (edit !== session || !dialog.open) return;
      session.revision = rules.revision;
      session.grants = grants;
      for (const field of fields) {
        const value = rules[field.name];
        if (field.type === "checkbox") field.checked = value;
        else field.value = Array.isArray(value) ? value.join("\n") : value;
        field.disabled = false;
      }
      save.disabled = false;
      renderGrants(session);
    } catch (err) {
      if (edit === session) feedback(err.message);
    }
  };
  byId("close-execution").onclick = () => dialog.close();
  dialog.onclose = () => { if (!dialog.open) edit = null; };
  form.onsubmit = async event => {
    event.preventDefault();
    if (!edit || save.disabled) return;
    const session = edit;
    const body = { revision: session.revision };
    for (const field of fields) {
      if (field.type === "checkbox") body[field.name] = field.checked;
      else body[field.name] = field.type === "textarea" ? field.value.split("\n").filter(Boolean) : field.value;
    }
    save.disabled = true;
    feedback();
    try {
      await api(session.path, { method: "PUT", body });
      if (edit === session) dialog.close();
    } catch (err) {
      if (edit !== session) return;
      feedback(err.message);
      save.disabled = err.status === 409;
    }
  };
}

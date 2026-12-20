// 助手和工具表单由宿主统一按版本提交。项目笔记独立校验版本。
export function agentFields(form) {
  const label = document.createElement("label");
  label.htmlFor = "agent-memory";
  label.textContent = "私有记忆 ";
  const hint = document.createElement("span");
  hint.textContent = "该助手的各段会话共用，最多 4000 字符";
  label.append(hint);
  const memory = document.createElement("textarea");
  memory.id = "agent-memory";
  memory.name = "memory";
  memory.rows = 4;
  const projectLabel = document.createElement("label");
  const project = document.createElement("input");
  project.type = "checkbox";
  project.id = "agent-project-notes";
  projectLabel.append(project, " 注入项目笔记");
  form.elements.instructions.after(label, memory, projectLabel);
  return {
    load(agent) {
      memory.value = agent?.memory ?? "";
      project.checked = !!agent?.preferences?.project_notes;
    },
    save(preferences) { preferences.project_notes = project.checked; },
    remove() { label.remove(); memory.remove(); projectLabel.remove(); },
  };
}

export function permission(form) {
  const label = document.createElement("label");
  const field = document.createElement("input");
  field.type = "checkbox";
  field.name = "memory_update";
  label.append(field, " 允许助手更新私有记忆");
  form.elements.read_file.closest("label").before(label);
  return label;
}

export async function renderNotes(root, { path, api, text, row, card, button, send, render, isCurrent }) {
  const url = path + "/notes";
  const notes = await api(url);
  if (!isCurrent()) return;
  const memo = text("项目笔记", notes.body, "area");
  row(card(root, "项目共享笔记"), memo, button("保存笔记", async () => {
    await send(url, { revision: notes.revision, body: memo.value }, "PUT");
    if (isCurrent()) await render();
  }));
}

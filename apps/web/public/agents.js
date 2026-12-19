import { api } from "./api.js";
import { changes } from "./changes.js";
import { byId } from "./ui.js";
import { hasFeature } from "./features.js";

const picker = byId("agent-select");
const dialog = byId("agent-dialog");
const form = byId("agent-form");
const errorText = byId("agent-error");
let editing;

export function showAgents(agents, selectedId) {
  picker.replaceChildren(...agents.map(agent => {
    const option = new Option(agent.name, String(agent.id));
    option.dataset.model = agent.model;
    return option;
  }));
  picker.value = String(selectedId);
  picker.disabled = !picker.value;
  byId("new-agent").disabled = byId("edit-agent").disabled = !picker.value;
}

function showError(message = "") {
  errorText.textContent = message;
  errorText.hidden = !message;
}

function applyFeatureVisibility() {
  const collaboration = hasFeature("collaboration");
  const memory = hasFeature("memory");
  const hideField = (id, hidden) => {
    const field = byId(id);
    const label = field?.closest("label") ?? form.querySelector('label[for="' + id + '"]');
    if (label) label.hidden = hidden;
    if (field) field.hidden = hidden;
  };
  hideField("agent-role", !collaboration);
  hideField("agent-temporary", !collaboration);
  hideField("agent-auto-split", !collaboration);
  hideField("agent-memory", !memory);
  const advanced = form.querySelector(".agent-advanced");
  if (advanced) advanced.hidden = !collaboration;
  const summary = form.querySelector(".agent-options summary");
  if (summary) summary.textContent = collaboration ? "协作、思考、上下文和技能" : "思考、上下文和技能";
}

function applyDynamicFeatureVisibility() {
  if (hasFeature("memory")) return;
  const projectNotes = form.querySelector('#agent-fields input[data-key="project_notes"]');
  const label = projectNotes?.closest("label");
  if (label) label.hidden = true;
  if (projectNotes) projectNotes.hidden = true;
}

export function setupAgentEditor(onSaved) {
  const save = byId("save-agent");
  let revisionTimer;
  applyFeatureVisibility();

  function observeRevision(edit, revision) {
    if (editing !== edit || !dialog.open) return;
    edit.latestRevision = Math.max(edit.latestRevision, revision);
    if (edit.latestRevision > edit.revision) {
      showError("助手设置或私有记忆已更新。当前草稿仍在，重新打开可查看最新内容。");
      save.disabled = true;
    }
  }

  async function checkRevision() {
    const edit = editing;
    if (!dialog.open || document.hidden || !edit?.revision || edit.checking || edit.latestRevision > edit.revision) return;
    edit.checking = true;
    try {
      const agent = await api("/agents/" + edit.id);
      observeRevision(edit, agent.revision);
    } catch {
      // 后台核对暂时失败时保留草稿，保存时服务端仍会检查版本。
    } finally {
      edit.checking = false;
    }
  }

  changes.addEventListener("message", event => {
    const { agentsChanged, agent_id, revision } = event.data ?? {};
    if (agentsChanged && editing?.id === agent_id && Number.isSafeInteger(revision)) {
      observeRevision(editing, revision);
    }
  });
  window.addEventListener("focus", checkRevision);
  document.addEventListener("visibilitychange", checkRevision);

  async function open(create) {
    const option = picker.selectedOptions[0];
    if (!option) return;
    const edit = { id: create ? null : Number(option.value), latestRevision: 0 };
    clearInterval(revisionTimer);
    editing = edit;
    form.reset();
    form.querySelector(".agent-options").open = false;
    showError();
    byId("agent-form-title").textContent = create ? "新建助手" : "编辑助手";
    const models = byId("agent-model");
    models.replaceChildren();
    models.disabled = true;
    const fields = [...form.querySelectorAll("input, textarea")];
    for (const field of fields) field.readOnly = !create;
    save.disabled = true;
    dialog.showModal();
    try {
      const [catalog, agent] = await Promise.all([
        api("/models"), create ? null : api("/agents/" + edit.id)
      ]);
      if (editing !== edit || !dialog.open) return;
      models.replaceChildren(...catalog.models.map(m => new Option(m.label, m.id)));
      const selected = agent?.model ?? option.dataset.model;
      if (catalog.models.some(m => m.id === selected)) {
        models.value = selected;
      } else if (agent) {
        const missing = new Option(selected + "（未配置，请重新选择）", "");
        missing.disabled = true;
        models.prepend(missing);
        models.value = "";
      }
      models.disabled = false;
      if (!catalog.models.length) { showError(catalog.warning ?? "请先配置全局模型"); return; }
      if (catalog.warning) showError(catalog.warning);
      const prefs = edit.preferences = agent?.preferences ?? {};
      edit.memory = agent?.memory ?? "";
      byId("agent-temporary").checked=!!prefs.allow_temporary;
      const chosen = byId("team-selective"), members = byId("team-members");
      chosen.checked=Array.isArray(prefs.teammates);
      const options = Array.from(picker.options).filter(o=>Number(o.value)!==edit.id);
      members.replaceChildren(...options.map(o=>new Option("#"+o.value+" · "+o.text,o.value,false,
        prefs.teammates?.includes(+o.value) ?? !o.dataset.model?.startsWith("cli/"))));
      chosen.onchange=()=>{members.disabled=!chosen.checked;};
      chosen.onchange();
      byId("temporary-models").replaceChildren(...catalog.models.filter(m=>!m.id.startsWith("cli/"))
        .map(m=>new Option(m.label,m.id,false,prefs.temporary_models?.includes(m.id))));
      const advanced = byId("agent-fields");
      advanced.replaceChildren();
      const settings={summarize:"摘要与原文重读",project_notes:"注入项目笔记",git_worktrees:"独立 Git 工作树",preview_only:"仅预览",
        share_dialogue:"共享对话",max_depth:"委派深度",verification:"验证命令"};
      for (const [key,label] of Object.entries(settings)) {
        const node=document.createElement("label"),field=document.createElement("input");
        node.textContent=label+" ";
        field.type=key==="verification"?"text":key==="max_depth"?"number":"checkbox";
        if (field.type==="checkbox") field.checked=!!prefs[key];
        else field.value=prefs[key]??(field.type==="number"?0:"");
        field.dataset.key=key;
        node.append(field);
        advanced.append(node);
      }
      applyDynamicFeatureVisibility();
      const stages=byId("agent-workflow");
      stages.value=JSON.stringify(prefs.workflow??[],null,2);
      const parse=()=>{
        const value=JSON.parse(stages.value);
        if (!Array.isArray(value)) throw new Error("流程需要 JSON 数组");
        return value;
      };
      byId("add-stage").onclick=()=>{
        const member=members.selectedOptions[0];
        if (!member) {showError("请先选择允许参与的固定助手");return;}
        try { stages.value=JSON.stringify([...parse(),{agent_id:+member.value,task:"",read_only:true}],null,2); }
        catch (e) { showError(e.message); }
      };
      byId("add-temporary").onclick=()=>{
        byId("agent-temporary").checked=true;
        try { stages.value=JSON.stringify([...parse(),{temporary:{role:"",skills:[]},task:"",read_only:true}],null,2); }
        catch (e) { showError(e.message); }
      };
      byId("copy-stages").onclick=()=>navigator.clipboard.writeText(stages.value).catch(e=>showError(e.message));
      byId("agent-role").value = prefs.role ?? "";
      byId("agent-auto-split").checked = !!prefs.auto_split;
      byId("agent-history").value = prefs.history_turns ?? 0;
      byId("agent-context").value = prefs.context_kib ?? 0;
      byId("agent-mode").value = prefs.skill_mode ?? "auto";
      byId("agent-skills").value = (prefs.skills ?? []).join(", ");
      const quick = byId("agent-quick");
      const effort = byId("agent-effort");
      quick.checked = !!prefs.quick;
      const names = { off: "关闭", on: "开启", low: "低", medium: "中", high: "高", max: "最高" };
      function updateEffort(value) {
        const levels = catalog.models.find(m => m.id === models.value)?.efforts ?? [];
        effort.replaceChildren(new Option("默认", ""), ...levels.map(level => new Option(names[level], level)));
        effort.value = levels.includes(value) ? value : "";
        effort.disabled = quick.checked || !levels.length;
      }
      models.onchange = () => updateEffort("");
      quick.onchange = () => updateEffort(effort.value);
      updateEffort(prefs.effort);
      if (create) { save.disabled = false; return; }
      edit.revision = agent.revision;
      for (const name of ["name", "instructions", "memory"]) {
        form.elements.namedItem(name).value = agent[name];
      }
      for (const field of fields) field.readOnly = false;
      save.disabled = false;
      observeRevision(edit, agent.revision);
      // 模型从后端写入记忆。只在已有助手的编辑窗口打开时追踪版本。
      revisionTimer = setInterval(checkRevision, 5000);
    } catch (error) {
      if (editing === edit) showError(error.message);
    }
  }

  byId("new-agent").addEventListener("click", () => open(true));
  byId("edit-agent").addEventListener("click", () => open(false));
  byId("close-agent").addEventListener("click", () => dialog.close());
  dialog.addEventListener("close", () => {
    if (!dialog.open) {
      clearInterval(revisionTimer);
      editing = null;
    }
  });

  form.addEventListener("submit", async event => {
    event.preventDefault();
    const edit = editing;
    if (!edit || save.disabled) return;
    const collaboration = hasFeature("collaboration");
    const memory = hasFeature("memory");
    const body = Object.fromEntries(new FormData(form));
    if (!memory) body.memory = edit.memory ?? "";
    body.preferences = {
      ...edit.preferences,
      quick: byId("agent-quick").checked, effort: byId("agent-effort").value,
      history_turns: Number(byId("agent-history").value),
      context_kib: Number(byId("agent-context").value),
      skill_mode: byId("agent-mode").value,
      skills: byId("agent-skills").value.split(/[,，\s]+/).filter(Boolean),
    };
    if (collaboration) {
      body.preferences.role = byId("agent-role").value;
      body.preferences.auto_split = byId("agent-auto-split").checked;
      body.preferences.allow_temporary = byId("agent-temporary").checked;
      body.preferences.temporary_models = Array.from(byId("temporary-models").selectedOptions, o=>o.value);
      body.preferences.teammates = byId("team-selective").checked ? Array.from(byId("team-members").selectedOptions, o=>+o.value) : null;
      for (const field of byId("agent-fields").querySelectorAll("input")) {
        if (field.dataset.key === "project_notes" && !memory) continue;
        body.preferences[field.dataset.key]=field.type==="checkbox"?field.checked:field.type==="number"?Number(field.value):field.value;
      }
      try { body.preferences.workflow=JSON.parse(byId("agent-workflow").value); }
      catch { showError("请检查工作流 JSON"); return; }
    }
    if (edit.id) body.revision = edit.revision;
    save.disabled = true;
    showError();
    try {
      const agent = await api(edit.id ? "/agents/" + edit.id : "/agents", {
        method: edit.id ? "PUT" : "POST", body,
      });
      const active = dialog.open && editing === edit;
      if (active) dialog.close();
      onSaved(agent, active && !edit.id);
    } catch (error) {
      if (editing === edit && !(edit.latestRevision > edit.revision)) {
        showError(error.message);
        save.disabled = error.status === 409;
      }
    }
  });
}

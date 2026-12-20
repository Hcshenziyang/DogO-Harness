// 固定模板不插入用户数据，已保存的用户字段只通过表单属性加载。
export function mount(byId, delivery) {
  byId("agent-team").innerHTML = `
    <label for="agent-role">协作职责</label>
    <input id="agent-role" maxlength="240">
    <label><input type="checkbox" id="agent-temporary"> 允许按需创建临时助手 <span>需开启委派。普通对话可直接回答，复杂工作可组合固定成员和临时角色。</span></label>
    <label><input type="checkbox" id="agent-auto-split"> 主助手自动拆分任务 <span>需开启委派。发送时勾选协作流程，使用获准的成员。</span></label>
  `;
  byId("agent-stages").innerHTML = `
    <details class="agent-advanced">
      <summary>协作流程与上下文</summary>
      <div id="agent-fields"></div>
      <label for="temporary-models">临时助手可另选的模型 · 不选时跟随本轮</label>
      <select multiple id="temporary-models" size="3"></select>
      <label><input type="checkbox" id="team-selective"> 仅允许选中的固定助手</label>
      <select multiple id="team-members" size="3" aria-label="固定成员"></select>
      <label for="agent-workflow">工作流步骤 · JSON 数组</label>
      <textarea id="agent-workflow" rows="5" spellcheck="false"></textarea>
      <div class="bench-row"><button type="button" id="add-stage">添加固定助手</button>
      <button type="button" id="add-temporary">添加临时助手</button>
      <button type="button" id="copy-stages">复制流程</button></div>
      <small>每步选 agent_id 或 temporary。临时角色可填写 role、skills、model。depends_on 指定前序步骤编号，默认等待全部前序。</small>
    </details>
  `;
  delivery?.mount(byId);
}

export function load({ byId, picker, prefs, edit, catalog, showError, hasFeature }) {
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
  const settings={git_worktrees:"独立 Git 工作树",preview_only:hasFeature("change_review") ? "仅预览，手动选择写回" : "仅预览，不自动写回（手动写回需启用变更审阅）",
    share_dialogue:"共享对话",max_depth:"委派深度"};
  for (const [key,label] of Object.entries(settings)) {
    const node=document.createElement("label"),field=document.createElement("input");
    node.textContent=label+" ";
    field.type=key==="max_depth"?"number":"checkbox";
    if (field.type==="checkbox") field.checked=!!prefs[key];
    else field.value=prefs[key]??(field.type==="number"?0:"");
    field.dataset.key=key;
    node.append(field);
    advanced.append(node);
  }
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
}

export function save(prefs, byId) {
  prefs.role = byId("agent-role").value;
  prefs.auto_split = byId("agent-auto-split").checked;
  prefs.allow_temporary = byId("agent-temporary").checked;
  prefs.temporary_models = Array.from(byId("temporary-models").selectedOptions, o=>o.value);
  prefs.teammates = byId("team-selective").checked ? Array.from(byId("team-members").selectedOptions, o=>+o.value) : null;
  for (const field of byId("agent-fields").querySelectorAll("input")) {
    prefs[field.dataset.key]=field.type==="checkbox"?field.checked:field.type==="number"?Number(field.value):field.value;
  }
  let workflow;
  try { workflow = JSON.parse(byId("agent-workflow").value); }
  catch { throw new Error("请检查工作流 JSON"); }
  if (!Array.isArray(workflow)) throw new Error("流程需要 JSON 数组");
  prefs.workflow = workflow;
}

export function actions(panel, n, { turn, entry, change, run, send, dialog, text, row, button }) {
  if (turn && ["running","waiting"].includes(n.status)) {
    const reply=text("补充说明"), token={id:n.id,revision:n.revision};
    const line=row(panel,reply,button("发送",()=>change({...token,action:"feedback",feedback:reply.value})),
      button("停止节点",()=>change({...token,action:"stop"})));
    if (n.status==="waiting") line.append(button("替换指令",()=>change({...token,action:"edit",stage:{...n.stage,task:reply.value}})));
  } else if (n.attempt && ["paused","failed","cancelled","interrupted"].includes(entry.status)
             && !entry.steps.some(s=>s.status==="unknown")) {
    const note=text("返工要求");
    row(panel,note,button("返工并继续",async()=>{
      if (!note.value.trim()) throw new Error("请填写返工要求");
      if (!confirm("重新执行此步骤及依赖它的后续步骤？")) return;
      await send(run+"/resume",{rework:{id:n.id,revision:n.revision,feedback:note.value}});
      dialog.close();
    }));
  }
}

export async function appendNode(root, nodes, { turn, agent_id, api, context, change, select, text, row, button }) {
  if (turn && nodes.length<8 && nodes.some(n=>["running","waiting"].includes(n.status))) {
    const {preferences}=await api("/agents/"+agent_id);
    const choices=context().agents.filter(a=>a.id!==agent_id && (preferences.teammates?.includes(a.id)??!a.model.startsWith("cli/"))).map(a=>[a.id,a.name]);
    if (preferences.allow_temporary) choices.push(["temporary","临时助手"]);
    if (choices.length) {
      const agent=select(choices), task=text("新任务"),role=text("角色职责"),skills=text("技能名，用逗号分隔");
      agent.onchange=()=>{role.hidden=skills.hidden=agent.value!=="temporary";};
      agent.onchange();
      row(root,agent,role,skills,task,button("追加只读任务",()=>{
        const worker=agent.value==="temporary"?{temporary:{role:role.value,skills:skills.value.split(/[,，\s]+/).filter(Boolean)}}:{agent_id:+agent.value};
        return change({id:nodes.length+1,action:"append",stage:{...worker,task:task.value,read_only:true}});
      }));
    }
  }
}

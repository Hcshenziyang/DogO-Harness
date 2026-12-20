// 仅提交用户确认的名称和记录版本，绑定信息由服务端从历史恢复。
export function promotion(panel, n, { run, send, render, element, button, onPromoted }) {
  const role = n.stage.temporary;
  if (role && n.status==="completed") {
    if (n.promoted_id) panel.append(element("small",null,"已保存为固定助手"));
    else panel.append(button("保存为固定助手",async()=>{
      const name=prompt("保留职责、模型和技能，工具权限默认关闭。请填写助手名称",role.role);
      if (!name?.trim()) return;
      const agent=await send(run+"/graph/"+n.id+"/promote",{name,revision:n.revision});
      await onPromoted(agent);
      await render();
    }));
  }
}

// 插件只起草，安装仍由普通技能编辑器确认。
export function draft(root, { run, workflow, canExtractWorkflow, api, row, button, isCurrent, edit }) {
  if (workflow && !canExtractWorkflow) return;
  row(root, button(workflow ? "保存为流程技能" : "提取 Skill 草稿", async () => {
    const result = await api(run + "/skill" + (workflow ? "?format=workflow" : ""));
    if (isCurrent()) await edit({...result, workflow});
  }));
}

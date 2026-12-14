import { api } from "./api.js";
import { byId, element } from "./ui.js";

const names = { running:"执行中", succeeded:"成功", failed:"失败", queued:"排队中", stopping:"停止中",
  interrupted:"已中断", paused:"暂停", cancelled:"已取消", waiting:"等待", completed:"完成" };
const pretty = value => JSON.stringify(value, null, 2);
const send = (path, body, method="POST") => api(path,{method,body});
const remove = path => api(path,{method:"DELETE"});

export function workbench(context, openChat) {
  const dialog = byId("workbench"), content = byId("bench-content"), issue = byId("bench-error");
  const workspace = byId("bench-space"), tabs = byId("bench-tabs");
  let selected, timer, epoch=0;
  const text = (label, value="", type="text") => {
    const input = element(type==="area"?"textarea":"input");
    if (type!=="area") input.type=type;
    input.value = value;
    input.placeholder = label;
    input.setAttribute("aria-label",label);
    input.autocomplete = "off";
    return input;
  };
  const tag = (title,input) => {
    const node=element("label",null,title+" ");
    node.append(input);
    return node;
  };
  const select = (list,value) => {
    const field=element("select");
    for (const [id,label] of list) field.append(new Option(label,id));
    if (value!=null) field.value=value;
    return field;
  };
  const button = (label,action) => {
    const b=element("button",null,label);
    b.type="button";
    b.onclick=async () => {
      b.disabled=true;
      issue.textContent="";
      try { await action(); } catch (e) { issue.textContent=e.message; }
      finally { b.disabled=false; }
    };
    return b;
  };
  function row(parent,...children) {
    const r=element("div","bench-row");
    r.append(...children);
    parent.append(r);
    return r;
  }
  function card(parent,title) {
    const r=element("section","bench-card");
    r.append(element("strong",null,title));
    parent.append(r);
    return r;
  }
  function target() {
    const { projectId }=context();
    if (!projectId) throw new Error("请先选择一个项目。");
    return "/projects/"+projectId;
  }
  const space = () => {
    if (!Number(workspace.value)) throw new Error("请先选择工作目录。");
    return Number(workspace.value);
  };
  const agentName = id => context().agents.find(item=>item.id===id)?.name ?? "#"+id;
  async function render(draw=selected) {
    selected=draw;
    const id=++epoch;
    clearTimeout(timer);
    issue.textContent="";
    const root=element("div");
    content.replaceChildren(root);
    try { await draw(root,id); }
    catch (e) { if (epoch===id) issue.textContent=e.message; }
  }

  async function tasks(root,before,status="") {
    const filter=select([["","全部状态"],...Object.entries(names).slice(0,8)],status);
    filter.onchange=()=>render(r=>tasks(r,null,filter.value));
    row(root,filter,button("刷新",()=>render()),button("计划与资源",()=>render(schedule)));
    const data=await api("/tasks?"+new URLSearchParams({...before?{before}:{},...status?{status}:{}}));
    for (const t of data.runs) {
      const c=card(root,"#"+t.id+" · "+agentName(t.agent)+" · "+(names[t.status]??t.status)+(t.pending?" · 待审批":""));
      c.append(element("p",null,t.message));
      const chat="/conversations/"+t.chat.id, run=chat+"/runs/"+t.id;
      const line=row(c,button("打开会话",()=>{dialog.close();openChat(t.chat);}),
        button("执行详情",()=>render((r,id)=>detail(r,id,t,chat,run))));
      if (t.status==="running") line.append(button("暂停",async()=>{await send(run+"/pause",{});await render();}));
      if (["running","queued"].includes(t.status)) line.append(button("停止",async()=>{await remove(chat+"/turns/"+t.id);await render();}));
      if (["paused","interrupted","failed"].includes(t.status)) {
        const steps=text("追加步数","8","number");
        line.append(tag("追加步数",steps),button("恢复",async()=>{await send(run+"/resume",{extra_steps:Number(steps.value)});await render();}));
      }
      if (t.error) c.append(element("p","bench-error",t.error));
    }
    if (!data.runs.length) root.append("暂无匹配任务");
    if (data.runs.length===60) root.append(button("更早记录",()=>render(r=>tasks(r,data.runs.at(-1).id,status))));
  }

  async function detail(root,id,t,chat,run) {
    row(root,button("返回列表",()=>render(r=>tasks(r))),button("刷新",()=>render()));
    const [progress,files,history]=await Promise.all([api(chat+"/progress"),api(run+"/changes"),api(chat+"/runs")]);
    const turn=progress.turns.find(x=>x.id===t.id);
    if (turn?.command?.pending) {
      const cmd=turn.command;
      const panel=card(root,"审批 · "+cmd.directory+" · "+(cmd.target??(cmd.isolated?"隔离环境":"本机")));
      panel.append(element("pre",null,cmd.command));
      const scope=select([["once","仅这一次"],["task","任务"],["session","会话"],["project","项目"]]);
      if (cmd.background||cmd.target) scope.disabled=true;
      const decide=async allow=>{await send(chat+"/turns/"+turn.id+"/commands/"+cmd.id,{allow,scope:allow?scope.value:"once"});await render();};
      row(panel,scope,button("拒绝",()=>decide(false)),button("允许",()=>decide(true)));
    }
    const entry=history.runs.find(r=>r.id===t.id);
    if (entry?.steps.some(s=>s.name==="workflow_stage")) {
      const {nodes}=await api(run+"/graph");
      const change=async body=>{await send(run+"/graph",body);await render();};
      for (const n of nodes) {
        const panel=card(root,n.id+" · "+agentName(n.stage.agent_id)+" · "+(names[n.status]??n.status));
        panel.append(element("p",null,n.stage.task),element("p",null,n.question||n.reason||"等待依赖 "+n.waiting_for.join("、")));
        if (["running","waiting"].includes(n.status)) {
          const reply=text("补充说明"), token={id:n.id,revision:n.revision};
          const line=row(panel,reply,button("发送",()=>change({...token,action:"feedback",feedback:reply.value})),
            button("停止节点",()=>change({...token,action:"stop"})));
          if (n.status==="waiting") line.append(button("替换指令",()=>change({...token,action:"edit",stage:{...n.stage,task:reply.value}})));
        }
      }
      if (turn) {
        const agent=select(context().agents.map(a=>[a.id,a.name])), task=text("新任务");
        row(root,agent,task,button("追加只读任务",()=>change({id:nodes.length+1,action:"append",stage:{agent_id:+agent.value,task:task.value,read_only:true}})));
      }
    }
    for (const f of files.changes) {
      const panel=card(root,f.path);
      panel.append(button("查看变更段",async()=>{
        const diff=await api(run+"/changes?id="+f.id), keep=new Set(diff.keep);
        panel.replaceChildren(element("strong",null,f.path));
        for (const h of diff.hunks) {
          const check=text("采用","","checkbox");
          check.checked=keep.has(h.id);
          check.onchange=()=>check.checked?keep.add(h.id):keep.delete(h.id);
          row(panel,tag("采用 · 第 "+h.old_line+" 行",check));
          panel.append(element("pre","removed",h.before),element("pre","added",h.after));
        }
        const apply=async values=>{
          if (!confirm("将所选内容写回 "+f.path+"？")) return;
          await send(run+"/changes",{files:[{id:diff.id,revision:diff.revision,keep:values}]});
          await render();
        };
        row(panel,button("撤销此文件",()=>apply([])),button("应用选择",()=>apply([...keep])));
      }));
    }
    if (entry?.status==="succeeded") row(root,button("提取 Skill 草稿",async()=>{
      const draft=await api(run+"/skill");
      workspace.value=draft.workspace_id;
      await render(r=>skills(r,draft));
    }));
    for (const step of entry?.steps??[]) {
      const d=element("details","bench-card");
      d.append(element("summary",null,agentName(step.agent_id)+" · "+step.name+" · "+(names[step.status]??step.status)),
        element("pre",null,[step.detail,step.result,step.usage&&pretty(step.usage)].filter(Boolean).join("\n")));
      root.append(d);
    }
  }

  async function schedule(root) {
    const {id:chat,agentId:agent_id,projectId:project}=context(), data=await api("/tasks");
    if (chat) {
      const panel=card(root,"当前会话 · "+agentName(agent_id));
      const message=text("任务指令","","area"),start=text("开始时间","","datetime-local"),
        interval=text("间隔分钟","0","number"),watch=text("文件相对路径"),flow=text("协作任务","","checkbox");
      panel.append(message);
      row(panel,start,tag("间隔分钟",interval),tag("协作",flow));
      row(panel,watch,button("添加计划",async()=>{
        await send("/tasks",{chat,agent_id,workspace_id:+workspace.value||null,message:message.value,
          start:start.value?Math.floor(new Date(start.value).getTime()/1000):0,repeat:+interval.value*60,
          watch:watch.value,workflow:flow.checked});
        await render();
      }));
      panel.append(element("small",null,"重复间隔填 0 表示单次，指定现有文件则在内容变化时触发。"));
    }
    for (const job of data.jobs) {
      const panel=card(root,"#"+job.id+" · "+job.spec.message);
      row(panel,job.error||job.spec.watch||(job.due?new Date(job.due*1000).toLocaleString():"已触发"),
        button("移除计划",async()=>{await remove("/tasks/"+job.id);await render();}));
    }
    if (project) {
      const rule=data.allocation.find(r=>r[0]===project);
      const slots=text("并发",rule?.[1]??data.slots,"number"),priority=text("优先级",rule?.[2]??2,"number");
      row(card(root,"项目资源 · 全局 "+data.slots+" 个并发槽位"),tag("并发",slots),tag("优先级 0–5",priority),
        button("保存",async()=>{await send("/tasks",{project,slots:+slots.value,priority:+priority.value},"PUT");await render();}));
    }
  }

  async function project(root) {
    const path=target(), permissions=path+"/agents/"+context().agentId+"/permissions";
    const [notes,policy]=await Promise.all([api(path+"/notes"),api(permissions)]);
    const memo=text("项目笔记",notes.body,"area");
    row(card(root,"项目共享笔记"),memo,button("保存笔记",async()=>{
      await send(path+"/notes",{...notes,body:memo.value},"PUT"); await render();
    }));
    const panel=card(root,"项目权限上限 · "+agentName(context().agentId));
    const labels={read_file:"读取",write_file:"写入",run_command:"命令",echo:"回显",mcp:"MCP",memory_update:"记忆",
      delegate_task:"委派",sandbox:"强制隔离",child_commands:"子任务命令",child_mcp:"子任务 MCP"};
    const line=row(panel);
    for (const [key,label] of Object.entries(labels)) {
      const check=text(label,"","checkbox");
      check.checked=policy.rules[key];
      check.onchange=()=>policy.rules[key]=check.checked;
      line.append(tag(label,check));
    }
    const execution=text("docker:镜像、vm:实例或 ssh:别名",policy.rules.execution),transfer=text("仅发送指定文件，每行一个相对路径",policy.rules.transfer.join("\n"),"area");
    row(panel,tag("前台命令目标，留空使用本机",execution),transfer);
    const commands=text("自动审批的完整命令，每行一条",policy.rules.allow_commands.join("\n"),"area");
    row(panel,commands,button("保存权限",async()=>{
      await send(permissions,{...policy.rules,execution:execution.value,transfer:transfer.value.split("\n").filter(Boolean),allow_commands:commands.value.split("\n").filter(Boolean)},"PUT");
      await render();
    }));
    for (const grant of policy.grants) row(panel,grant.command+" · "+grant.scope,
      button("撤销",async()=>{await remove(permissions+"/"+grant.id);await render();}));
  }

  async function skills(root,draft) {
    const path=target()+"/workspaces/"+space()+"/skills", list=await api(path);
    const name=text("技能名称",draft?.name), body=text("SKILL.md 正文",draft?.body,"area");
    let current;
    const panel=card(root,"工作目录中的 Skill");
    for (const item of list.skills) row(panel,item.name+" · "+(item.issue||item.version||"本地"),
      button("编辑",async()=>{
        current=(await api(path+"?name="+encodeURIComponent(item.name))).skills.find(x=>x.name===item.name);
        name.value=current.name; name.disabled=true; body.value=current.body;
      }));
    row(root,name,button("新建",()=>render(r=>skills(r))));
    root.append(body);
    const change=async action=>{
      await send(path,{action,name:name.value,revision:current?.revision,body:body.value});await render(r=>skills(r));
    };
    row(root,button("保存",()=>change(current?"update":"install")),button("卸载",async()=>{
      if (current && confirm("卸载 "+current.name+"？")) await change("remove");
    }));
  }

  async function terminals(root,id) {
    const path=target()+"/terminals",cmd=text("启动命令");
    row(root,cmd,button("启动终端",async()=>{
      await send(path,{workspace_id:space(),agent_id:context().agentId,command:cmd.value});await render();
    }));
    for (const session of (await api(path)).sessions) {
      const panel=card(root,session.command+" · "+session.root), p=path+"/"+session.id;
      const output=element("pre"),entry=text("发送一行");
      panel.append(output);
      const act=async action=>{await send(p,{action,input:entry.value+"\n"});entry.value="";};
      row(panel,entry,button("输入",()=>act("input")),button("停止",()=>act("stop")),
        button("移除",async()=>{await act("forget");await render();}));
      async function read() {
        if (epoch!==id || !dialog.open) return;
        try {
          const result=await send(p,{action:"read"});
          output.textContent=result.output||result.status;
          if (result.status==="running") setTimeout(read,700);
        } catch (e) { issue.textContent=e.message; }
      }
      read();
    }
  }

  async function models(root) {
    const [catalog,bill]=await Promise.all([api("/providers"),api("/usage")]);
    for (const meter of bill.usage) row(root,meter.model+" · "+(meter.estimated?"约 ":"")+meter.tokens+" tokens"+(meter.usd==null?"":" · $"+meter.usd.toFixed(5)));
    const edit=p=>{
      const form=card(root,"编辑连接");
      const name=text("名称",p.name),url=text("接口地址",p.url),key=text("API Key，留空保留",null,"password"),list=text("模型，逗号分隔",p.models?.join(","));
      name.disabled=!!p.name;
      const fallback=text("备用模型",p.fallback),input=text("输入",p.input_price??0,"number"),
        output=text("输出",p.output_price??0,"number"),monthly=text("每月上限",p.monthly_tokens??0,"number");
      row(form,name,url,key);row(form,list,fallback);
      row(form,tag("输入 $/百万",input),tag("输出 $/百万",output),tag("月额度",monthly));
      row(form,button("保存",async()=>{
        await send("/providers",{...p,name:name.value,url:url.value,api_key:key.value||undefined,
          models:list.value.split(",").map(x=>x.trim()),fallback:fallback.value,
          input_price:+input.value,output_price:+output.value,monthly_tokens:+monthly.value,revision:p.revision??0},"PUT");await render();
      }));
    };
    for (const p of catalog.providers) row(root,p.name,button("编辑",()=>edit(p)),button("删除",async()=>{
      if (confirm("删除供应商 "+p.name+"？")) { await send("/providers",p,"DELETE");await render(); }
    }));
    row(root,button("添加供应商",()=>edit({})));
    const client=text("xAI OAuth 客户端 ID");
    row(root,client,button("Grok 设备登录",async()=>{
      const challenge=await send("/grok",{action:"login",client_id:client.value});
      const panel=card(root,challenge.url+" · "+challenge.code);
      row(panel,button("检查登录",async()=>{
        const reply=await send("/grok",{action:"poll"});
        if (!reply.pending) await render();
        else panel.append("等待授权");
      }));
    }),button("退出 Grok",async()=>{if(confirm("移除本机 Grok 登录？")){await send("/grok",{action:"logout"});await render();}}));
  }

  const pages={"任务":r=>tasks(r),"计划":schedule,"项目与权限":project,"技能":r=>skills(r),"终端":terminals,"模型与用量":models};
  for (const [name,page] of Object.entries(pages)) tabs.append(button(name,()=>render(page)));
  byId("bench-open").onclick=async()=>{
    dialog.showModal();
    const {projectId,workspaceId}=context();
    try {
      workspace.replaceChildren(new Option("选择目录",""));
      if (projectId) {
        const list=await api(target()+"/workspaces");
        for (const ws of list.workspaces) workspace.append(new Option(ws.root,ws.id));
        workspace.value=workspaceId??(list.workspaces.length===1?list.workspaces[0].id:"");
      }
      workspace.onchange=()=>{context().setSpace(+workspace.value||null);render();};
      await render(pages["任务"]);
    } catch(e) { issue.textContent=e.message; }
  };
  dialog.onclose=()=>{++epoch;clearTimeout(timer);content.replaceChildren();};
}

import { skillTemplates, templateBody } from "./skill-templates.js";
import { runTrace } from "./run-trace.js";
import { api } from "./api.js";
import { byId, element } from "./ui.js";
import { hasFeature, projectPriorityVisible } from "./features.js";

const names = { running:"执行中", succeeded:"成功", failed:"失败", queued:"排队中", stopping:"停止中",
  interrupted:"已中断", paused:"已暂停", cancelled:"已取消", waiting:"等待", completed:"完成", blocked:"被阻塞", stopped:"已停止", started:"进行中", unknown:"结果未知",not_executed:"未执行",awaiting_approval:"待审批" };
const pretty = value => JSON.stringify(value, null, 2);
const send = (path, body, method="POST") => api(path,{method,body});
const remove = path => api(path,{method:"DELETE"});

export function workbench(context, onPromoted) {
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
    const hiddenTopLevel=[monitor,schedule,project,terminals].filter(page=>!Object.values(pages).includes(page));
    if (draw === undefined || hiddenTopLevel.includes(draw)) draw=historyPage;
    selected=draw;
    workspace.hidden=(draw===monitor && hasFeature("monitor")) || tabs.hidden;
    for (const tab of tabs.children) tab.setAttribute("aria-pressed",String(pages[tab.textContent]===draw));
    const id=++epoch;
    clearTimeout(timer);
    issue.textContent="";
    const root=element("div");
    content.replaceChildren(root);
    try { await draw(root,id); }
    catch (e) { if (epoch===id) issue.textContent=e.message; }
  }

  function controls(panel,entry,chat,run) {
    const status=entry.status;
    const collaborative=entry.steps.some(s=>["workflow_stage","plan_tasks","merge_group"].includes(s.name));
    const readOnly=!hasFeature("collaboration") && collaborative;
    const line=row(panel);
    if (!readOnly && status==="running") {
      if (entry.pausing) line.append("当前步骤结束后暂停");
      else line.append(button("暂停",async()=>{await send(run+"/pause",{});await render();}));
    }
    if (["running","queued"].includes(status)) line.append(button("停止",async()=>{await remove(chat+"/turns/"+entry.id);await render();}));
    const resume=async ()=>{
      await send(run+"/resume",{});
      dialog.close();
    };
    if (entry.steps.some(s=>s.status==="unknown")) {
      line.append("有结果未知的操作，请核对执行记录。");
    } else if (!readOnly && status==="paused") {
      line.append(button("恢复执行",resume));
    } else if (!readOnly && (status==="failed" || status==="interrupted")) {
      line.append(button("重试",resume));
    }
    return line;
  }

  async function historyPage(root) {
    const current=context().id;
    const actions=[button("刷新",()=>render())];
    if (hasFeature("scheduler")) actions.push(button("会话计划",()=>render(schedule)));
    row(root,...actions);
    if (!current) { root.append("打开会话后可以查看执行记录"); return; }
    const chat="/conversations/"+current;
    const {runs}=await api(chat+"/runs");
    for (const t of runs.reverse()) {
      const pending=t.steps.some(s=>s.status==="awaiting_approval");
      const panel=card(root,"#"+t.id+" · "+agentName(t.agent_id)+" · "+(names[t.status]??t.status)+(pending?" · 待审批":""));
      panel.append(element("p",null,t.message));
      const run=chat+"/runs/"+t.id;
      controls(panel,t,chat,run).prepend(button("执行详情",()=>render((r,id)=>detail(r,id,t,chat,run))));
      if (t.error && t.status !== "paused") panel.append(element("p","bench-error",t.error));
    }
    if (!runs.length) root.append("本会话还没有执行记录");
  }

  async function detail(root,id,t,chat,run,focused=false) {
    if (!focused) row(root,button("返回会话记录",()=>render(historyPage)),button("刷新",()=>render()));
    const [progress,files,history]=await Promise.all([api(chat+"/progress"),api(run+"/changes"),api(chat+"/runs?run_id="+t.id)]);
    const turn=progress.turns.find(x=>x.id===t.id);
    if (turn?.command?.pending) {
      const approval=turn.command;
      const tool=approval.kind==="tool";
      const title=tool
        ? (approval.source==="mcp"?"MCP 工具":"内置工具")+" · "+approval.tool
        : approval.directory+" · "+(approval.target??(approval.isolated?"隔离环境":"本机"));
      const panel=card(root,"审批 · "+title);
      const owner=agentName(approval.agent_id??turn.agent_id);
      const actor=approval.temporary_role?"临时助手「"+approval.temporary_role+"」 · "+owner:owner;
      panel.append(element("p",null,[actor,approval.model].filter(Boolean).join(" · ")));
      if (tool && approval.directory) panel.append(element("p",null,"工作目录 · "+approval.directory));
      if (approval.rule) panel.append(element("p",null,"工具策略 · "+approval.rule+" · 仅限本次"));
      if (approval.source==="mcp") panel.append(element("p",null,"以下参数将发送给 MCP 服务。"));
      panel.append(element("pre",null,tool?approval.arguments:approval.command));
      const scope=approval.once?null:select([["once","仅这一次"],["task","本任务（最长 30 分钟）"],
        ["session","本会话（最长 1 小时）"],["workspace","当前目录（24 小时）"]]);
      scope?.setAttribute("aria-label","授权范围");
      const decide=async allow=>{
        await send(chat+"/turns/"+turn.id+"/commands/"+approval.id,{allow,scope:allow && scope?scope.value:"once"});
        await render();
      };
      row(panel,...(scope?[scope]:[]),button("拒绝",()=>decide(false)),button(scope?"允许":"允许这一次",()=>decide(true)));
    }
    const entry=history.runs.find(r=>r.id===t.id);
    if (entry) {
      const actions=controls(root,{...entry,pausing:turn?.pausing},chat,run);
      if (focused && turn) actions.append(button("刷新",()=>render()));
      if (!focused || entry.status!=="succeeded") actions.prepend(element("strong",null,names[entry.status]??entry.status));
      if (!actions.childNodes.length) actions.remove();
      if (entry.error && entry.status !== "paused") root.append(element("p","bench-error",entry.error));
    }
    if (entry?.steps.some(s=>s.name==="workflow_stage")) {
      const collaboration=hasFeature("collaboration");
      const {nodes,agent_id}=await api(run+"/graph");
      const change=async body=>{await send(run+"/graph",body);await render();};
      for (const n of nodes) {
        const role=n.stage.temporary;
        const label=n.name??role?.role??agentName(n.stage.agent_id);
        const panel=card(root,label+" · "+(role?"临时":"固定"));
        const title=panel.firstElementChild;
        title.className="worker-heading";
        title.prepend(element("span","worker-number",n.id));
        title.append(element("span","worker-status",names[n.status]??n.status));
        panel.dataset.status=n.status;
        panel.append(element("p",null,n.stage.task));
        const source=(role?.context_only || n.stage.context_only)?"仅看交接":role?.independent_review?"独立审查":n.stage.read_only?"只读":"";
        const skills=role?(n.skills??role.skills??[]).map(name=>"$"+name):[];
        const dependencies=n.dependencies.length&&!n.waiting_for.length?"依赖 "+n.dependencies.map(id=>"#"+id).join("、"):"";
        panel.append(element("small","worker-meta",[n.model,source,dependencies,...skills].filter(Boolean).join(" · ")));
        if (n.reason||n.question||n.waiting_for.length) panel.append(element("p",null,n.question||n.reason||"等待 "+n.waiting_for.join("、")));
        if (n.feedback) {
          const note=element("details");
          note.append(element("summary",null,"补充说明与返工要求"),element("pre",null,n.feedback.trim()));
          panel.append(note);
        }
        for (const attempt of n.history) {
          const item=element("details");
          const caption=attempt.status==="completed" && n.history.length===1 ? "查看交接" :
            "第 "+attempt.attempt+" 次 · "+(names[attempt.status]??attempt.status);
          item.append(element("summary",null,caption));
          const labels={check_output:"交付检查",review_changes:"审查裁决"};
          for (const step of attempt.steps) {
            const title=step.kind==="model"?"模型请求":Object.hasOwn(labels,step.name)?labels[step.name]:step.name;
            item.append(element("p",null,[title,names[step.status]??step.status,step.report].filter(Boolean).join(" · ")));
          }
          item.append(element("pre",null,attempt.answer||attempt.reason||""));
          if (attempt.conversation_id) {
            const read=button("查看完整对话",async()=>{
              const child=await api("/conversations/"+attempt.conversation_id+"/messages");
              read.replaceWith(...child.messages.map(m=>element("pre",null,m.content)));
            });
            row(item,read);
          }
          panel.append(item);
        }
        if (role && n.status==="completed" && hasFeature("experience")) {
          if (n.promoted_id) panel.append(element("small",null,"已保存为固定助手"));
          else panel.append(button("保存为固定助手",async()=>{
            const name=prompt("保留职责、模型和技能，工具权限默认关闭。请填写助手名称",role.role);
            if (!name?.trim()) return;
            const agent=await send(run+"/graph/"+n.id+"/promote",{name,revision:n.revision});
            await onPromoted(agent);
            await render();
          }));
        }
        if (collaboration && turn && ["running","waiting"].includes(n.status)) {
          const reply=text("补充说明"), token={id:n.id,revision:n.revision};
          const line=row(panel,reply,button("发送",()=>change({...token,action:"feedback",feedback:reply.value})),
            button("停止节点",()=>change({...token,action:"stop"})));
          if (n.status==="waiting") line.append(button("替换指令",()=>change({...token,action:"edit",stage:{...n.stage,task:reply.value}})));
        } else if (collaboration && n.attempt && ["paused","failed","cancelled","interrupted"].includes(entry.status)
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
      if (collaboration && turn && nodes.length<8 && nodes.some(n=>["running","waiting"].includes(n.status))) {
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
    for (const f of files.changes) {
      const panel=card(root,f.path);
      if (hasFeature("change_review")) {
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
      } else {
        panel.append(button("查看变更",async()=>{
          const diff=await api(run+"/changes?id="+f.id);
          panel.replaceChildren(element("strong",null,f.path));
          for (const h of diff.hunks) {
            row(panel,element("small",null,"变更区域 · 原第 "+h.old_line+" 行"));
            panel.append(element("pre","removed",h.before),element("pre","added",h.after));
          }
        }));
      }
    }
    if (focused && hasFeature("collaboration") && hasFeature("experience")
        && context().projectId && entry?.status==="succeeded" && entry.workspace_id) {
      row(root,button("保存为流程技能",async()=>{
        const draft=await api(run+"/skill?format=workflow");
        if (epoch!==id || !dialog.open) return;
        await open(r=>{
          workspace.value=draft.workspace_id;
          return skills(r,{...draft,workflow:true});
        });
      }));
    }
    if (focused) {
      row(root,button("完整执行记录",()=>open((r,i)=>detail(r,i,t,chat,run))));
      if (turn && epoch===id) watchTurn(root,id,chat,turn);
      return;
    }
    if (hasFeature("experience") && context().projectId && entry?.status==="succeeded") row(root,button("提取 Skill 草稿",async()=>{
      const draft=await api(run+"/skill");
      workspace.value=draft.workspace_id;
      await render(r=>skills(r,draft));
    }));
    const trace=runTrace(root,agentName,names);
    if (entry) trace(entry);
    if (turn && epoch===id) watchTurn(root,id,chat,turn,trace);
  }

  // 单任务追踪独立刷新，不重新加载整个会话的历史、变更和协作详情。
  async function tracePage(root,id,chat,runID) {
    const run=chat+"/runs/"+runID;
    const actions=element("div");
    root.append(actions);
    const trace=runTrace(root,agentName,names);
    let last;
    async function update() {
      const {runs}=await api(chat+"/runs?run_id="+runID);
      if (id!==epoch || !dialog.open) return;
      const entry=runs[0];
      if (!entry) { issue.textContent="此任务已不存在"; return; }
      trace(entry);
      const key=JSON.stringify([entry.status,entry.pausing,entry.steps.some(s=>s.status==="awaiting_approval")]);
      if (key!==last) {
        last=key;
        actions.replaceChildren();
        const line=controls(actions,entry,chat,run);
        line.prepend(button("完整执行记录",()=>open((r,i)=>detail(r,i,entry,chat,run))));
        if (entry.steps.some(s=>s.status==="awaiting_approval")) {
          line.prepend(button("查看审批",()=>open((r,i)=>detail(r,i,entry,chat,run,true),true)));
        }
      }
      if (["running","queued","stopping"].includes(entry.status)) {
        timer=setTimeout(()=>update().catch(e=>{if(id===epoch) issue.textContent=e.message;}),1000);
      }
    }
    await update();
  }

  // Read compact progress while the detail view is visible. Only replace it
  // on a state change, and never discard an answer or an open transcript.
  function watchTurn(root,id,chat,turn,trace) {
    const key=t=>JSON.stringify([t?.status,t?.command,t?.collaboration,t?.pausing]);
    const live=()=>dialog.open && id===epoch;
    let edited=false;
    root.addEventListener("input",()=>{edited=true;});
    const reading=()=>edited || root.querySelector("details[open],input:focus,textarea:focus,select:focus,button:disabled");
    async function poll() {
      if (!live()) return;
      if (trace || !reading()) {
        try {
          if (trace) {
            const {runs}=await api(chat+"/runs?run_id="+turn.id);
            if (!live()) return;
            if (runs[0]) trace(runs[0]);
          }
          const progress=await api(chat+"/progress");
          const next=progress.turns.find(t=>t.id===turn.id);
          if (!live()) return;
          if (!reading() && key(next)!==key(turn)) {
            await render();
            return;
          }
        } catch (error) {
          if (live()) issue.textContent=error.message;
        }
      }
      if (live()) timer=setTimeout(poll,1000);
    }
    timer=setTimeout(poll,1000);
  }

  async function schedule(root) {
    const {id:chat,agentId:agent_id,projectId:project}=context(), data=await api("/tasks?chat="+(chat??0));
    let plugin=null;
    try { plugin=await import("./plugins/scheduler.js"); } catch {}
    const schedulerVisible=Boolean(plugin) && hasFeature("scheduler");
    if (chat && schedulerVisible) {
      const panel=card(root,"当前会话 · "+agentName(agent_id));
      const message=text("任务指令","","area"),start=text("开始时间","","datetime-local"),
        interval=text("间隔分钟","0","number"),watch=text("文件相对路径"),
        flow=hasFeature("collaboration")?text("协作任务","","checkbox"):null;
      plugin.renderEditor(panel,{message,start,interval,watch,flow,row,tag,button,element,onAdd:async()=>{
        await send("/tasks",{chat,agent_id,workspace_id:+workspace.value||null,message:message.value,
          start:start.value?Math.floor(new Date(start.value).getTime()/1000):0,repeat:+interval.value*60,
          watch:watch.value,workflow:flow?.checked??false});
        await render();
      }});
    }
    for (const job of data.jobs) {
      const panel=card(root,"#"+job.id+" · "+job.spec.message);
      const detail=job.error||job.spec.watch||(job.due?new Date(job.due*1000).toLocaleString():"已触发");
      if (schedulerVisible) row(panel,detail,button("移除计划",async()=>{await plugin.removeJob(remove,job.id);await render();}));
      else row(panel,detail);
    }
    if (project && projectPriorityVisible) {
      const priority=select([0,1,2,3,4,5].map(n=>[n,n===2?"2（默认）":n]),data.priorities[project]??2);
      row(card(root,"项目排队优先级"),tag("数值越大越优先",priority),
        button("保存",async()=>{await send("/tasks",{project,priority:+priority.value},"PUT");await render();}));
    }
  }

  async function project(root) {
    const path=target(), notes=await api(path+"/notes");
    const memo=text("项目笔记",notes.body,"area");
    row(card(root,"项目共享笔记"),memo,button("保存笔记",async()=>{
      await send(path+"/notes",{...notes,body:memo.value},"PUT"); await render();
    }));
  }

  async function skills(root,draft) {
    const path=target()+"/workspaces/"+space()+"/skills", list=await api(path);
    const name=text("技能名称",draft?.name), body=text("SKILL.md 正文",draft?.body,"area");
    if (draft?.workflow) root.append(element("p",null,"流程草稿含任务说明、助手名称和验收条件。请移除敏感内容，保存后才会安装。执行时会重新检查权限。"));
    let current;
    const templates=(await skillTemplates().catch(error=>{
      issue.textContent=error.message;
      return [];
    })).filter(item=>hasFeature("collaboration") || !/流程|workflow/i.test(item.id+" "+item.title));
    const starter=select([["","起始模板"],...templates.map(item=>[item.id,item.title])]);
    starter.hidden=!templates.length;
    starter.setAttribute("aria-label","起始模板");
    const lockTemplate=()=>{ starter.disabled=!!(current || name.value || body.value); };
    name.oninput=body.oninput=lockTemplate;
    lockTemplate();
    starter.onchange=async()=>{
      const template=templates.find(item=>item.id===starter.value);
      if (!template || starter.disabled) return;
      starter.disabled=true;
      issue.textContent="";
      try {
        const source=await templateBody(template);
        // 静态资源加载期间用户可能已经录入正文或打开另一个技能。
        if (current || name.value || body.value) return;
        body.value=source;
        if (template.suggestName) name.value=template.id;
      } catch(e) { issue.textContent=e.message; }
      finally { starter.value=""; lockTemplate(); }
    };
    const panel=card(root,"工作目录中的 Skill");
    const kinds={skill:"能力",role:"角色",workflow:"流程"};
    for (const item of list.skills.filter(item=>hasFeature("collaboration") || item.kind!=="workflow"))
      row(panel,item.name+" · "+(kinds[item.kind]??"技能")+" · "+(item.issue||item.version||"本地"),
      button("编辑",async()=>{
        current=(await api(path+"?name="+encodeURIComponent(item.name))).skills.find(x=>x.name===item.name);
        name.value=current.name; name.disabled=true; body.value=current.body; lockTemplate();
      }));
    row(root,name,button("新建",()=>render(r=>skills(r))),starter);
    root.append(body);
    const change=async action=>{
      await send(path,{action,name:name.value,revision:current?.revision,body:body.value});await render(r=>skills(r));
    };
    row(root,button("保存",()=>change(current?"update":"install")),button("卸载",async()=>{
      if (current && confirm("卸载 "+current.name+"？")) await change("remove");
    }));
  }

  async function terminals(root,id) {
    const {projectId,agentId}=context();
    const path=projectId?target()+"/terminals":"/terminals",cmd=text("启动命令");
    if (!projectId) root.append(element("p",null,"终端将在默认工作目录启动。"));
    row(root,cmd,button("启动终端",async()=>{
      await send(path,{workspace_id:projectId?space():undefined,agent_id:agentId,command:cmd.value});await render();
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

  async function processes(root) {
    const {projectId}=context(), path=projectId?target()+"/terminals":"/terminals";
    root.append(element("p",null,"仅列出后台进程并提供停止操作。"));
    const {sessions}=await api(path);
    if (!sessions.length) { root.append(element("p",null,"当前没有后台进程")); return; }
    for (const session of sessions) {
      const panel=card(root,session.command+" · "+session.root);
      const running=["running","stopping"].includes(session.status);
      panel.append(element("p",null,running?"正在运行":"已停止"));
      if (running) row(panel,button("停止",async()=>{await send(path+"/"+session.id,{action:"stop",input:""});await render();}));
      row(panel,button("清除",async()=>{await send(path+"/"+session.id,{action:"forget",input:""});await render();}));
    }
  }

  async function models(root) {
    const catalog=await api("/providers");
    let usagePlugin=null;
    try { usagePlugin=await import("./plugins/usage.js"); } catch {}
    const usageVisible=Boolean(usagePlugin) && hasFeature("usage");
    let usage=[], usageError=null;
    if (usageVisible) {
      try { ({usage}=await usagePlugin.loadUsage(api)); }
      catch (error) { usageError=error.message; }
    }
    if (usageVisible) usagePlugin.renderMonthly(root, usage, usageError, card, row);
    const edit=p=>{
      const form=card(root,"编辑连接");
      const name=text("名称",p.name),url=text("接口地址",p.url),key=text("API Key，留空保留",null,"password"),list=text("模型，逗号分隔",p.models?.join(","));
      name.disabled=!!p.name;
      const fallback=text("备用模型",p.fallback);
      row(form,name,url,key);row(form,list,fallback);
      let input, output;
      if (usageVisible) {
        input=text("输入",p.input_price??0,"number");
        output=text("输出",p.output_price??0,"number");
        row(form,tag("输入 $/百万",input),tag("输出 $/百万",output));
      }
      row(form,button("保存",async()=>{
        await send("/providers",{name:name.value,url:url.value,api_key:key.value||undefined,
          models:list.value.split(",").map(x=>x.trim()),fallback:fallback.value,
          input_price:usagePlugin?usagePlugin.priceValue(usageVisible,input,p.input_price):(p.input_price??0),
          output_price:usagePlugin?usagePlugin.priceValue(usageVisible,output,p.output_price):(p.output_price??0),revision:p.revision??0},"PUT");await render();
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

  // 仅在面板可见时轮询。翻页和关闭后，旧请求不能覆盖当前视图。
  async function monitor(root,id) {
    const sections={active:"进行中",attention:"待处理",failed:"失败与中断",recent:"最近运行",schedules:"后台计划"};
    const metrics=element("div","monitor-metrics"), filters=element("div","bench-row");
    const list=element("div","monitor-list"), paging=element("div","bench-row");
    root.append(metrics,filters,list,paging,element("small",null,"每 5 秒刷新 · 月用量按 UTC 统计 · 请回到会话处理审批、回复和重试"));
    let section="active", request=0, previous;
    const cursors=[];
    for (const [key,name] of Object.entries(sections)) {
      const tab=button(name,()=>{section=key;cursors.length=0;return load(true);});
      tab.dataset.section=key;
      filters.append(tab);
    }
    const number=n=>n.toLocaleString();
    const usage=data=>(data.estimated?"约 ":"")+number(data.tokens)+" tokens";
    function display(entry) {
      const item=element("article","monitor-entry");
      const status=entry.pending?"待审批":entry.question?"待回复":names[entry.status]??
        ({scheduled:"待触发",error:"调度失败"}[entry.status]??entry.status);
      const label=element("span",null,status);
      label.dataset.state=entry.pending||entry.question?"attention":entry.status;
      const info=element("div");
      const who=[entry.project??"普通会话",entry.agent,...entry.workers].join(" · ");
      let detail=new Date(entry.created*1000).toLocaleString()+" · "+entry.calls+" 次调用 · "+usage(entry);
      if (entry.due!=null) {
        detail=entry.watch?"文件变动":entry.interval?"每 "+entry.interval+" 秒":"单次";
        if (entry.due>0) detail+=" · 下次"+(entry.watch?"检查 ":"触发 ")+new Date(entry.due*1000).toLocaleString();
      }
      info.append(element("strong",null,entry.chat.title+"  #"+entry.id),element("div",null,who),element("small",null,detail));
      const jump=button("进入会话",()=>{dialog.close();context().openChat(entry.chat);});
      jump.dataset.entry=entry.id;
      item.append(label,info,jump);
      return item;
    }
    async function load(reset=false) {
      clearTimeout(timer);
      const seq=++request, live=()=>dialog.open && epoch===id && seq===request;
      if (reset) {
        previous=null;
        list.replaceChildren(element("p",null,"正在读取…"));
        paging.replaceChildren();
        for (const b of filters.children) b.setAttribute("aria-pressed",String(b.dataset.section===section));
      }
      try {
        if (!reset && document.hidden) return;
        const path="/monitor?section="+section+(cursors.length?"&before="+cursors.at(-1):"");
        const data=await api(path);
        if (!live()) return;
        issue.textContent="";
        metrics.replaceChildren(...[
          ["运行中 / 总槽位",data.running+" / "+data.slots],["排队",data.queued],
          ["待处理",data.attention],["失败与中断",data.failed],["后台计划",data.schedules],
          ["本月 "+number(data.month.calls)+" 次调用",usage(data.month)]
        ].map(([title,value])=>{
          const box=element("div");
          box.append(element("small",null,title),element("strong",null,String(value)));
          return box;
        }));
        const key=JSON.stringify([data.rows,data.more]);
        if (key===previous) return;
        previous=key;
        const focus=list.contains(document.activeElement) ? document.activeElement.dataset.entry : null;
        list.replaceChildren(...data.rows.map(display));
        if (!data.rows.length) list.append(element("p",null,"当前没有符合条件的记录"));
        if (focus) list.querySelector('[data-entry="'+focus+'"]')?.focus({preventScroll:true});
        paging.replaceChildren();
        if (cursors.length) paging.append(button("上一页",()=>{cursors.pop();return load(true);}));
        if (data.more) paging.append(button("下一页",()=>{cursors.push(data.rows.at(-1).id);return load(true);}));
      } catch (e) {
        if (live()) issue.textContent=e.message;
      } finally {
        if (live()) timer=setTimeout(()=>load(),5000);
      }
    }
    await load(true);
  }

  const pages={"会话记录":historyPage};
  if (hasFeature("monitor")) pages["运行监视"]=monitor;
  if (hasFeature("scheduler")) pages["计划"]=schedule;
  if (hasFeature("memory")) pages["项目笔记"]=project;
  pages["技能"]=r=>skills(r);
  if (hasFeature("terminal")) pages["终端"]=terminals;
  else pages["后台进程"]=processes;
  pages[hasFeature("usage")?"模型与用量":"模型"]=models;
  for (const [name,page] of Object.entries(pages)) tabs.append(button(name,()=>render(page)));
  byId("bench-open").onclick=()=>open(historyPage);
  byId("messages").addEventListener("click",event=>{
    const trigger=event.target.closest("[data-collaboration],[data-approval],[data-trace]");
    const id=Number(trigger?.dataset.collaboration??trigger?.dataset.approval??trigger?.dataset.trace);
    const current=context().id;
    if (!current || !id || byId("bench-open").hidden) return;
    const chat="/conversations/"+current;
    if (trigger.dataset.trace) {
      open((root,epoch)=>tracePage(root,epoch,chat,id),true);
      byId("bench-title").textContent="执行追踪";
      return;
    }
    open((root,epoch)=>detail(root,epoch,{id},chat,chat+"/runs/"+id,true),true);
    if (trigger.dataset.approval) byId("bench-title").textContent="工具审批";
  });
  async function open(page,focused=false) {
    dialog.classList.toggle("conversation-detail",focused);
    workspace.hidden=tabs.hidden=focused;
    byId("bench-title").textContent=focused?(hasFeature("collaboration")?"协作详情":"执行详情"):"会话与项目";
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop=content.scrollTop=0;
    if (focused) return render(page);
    const request=++epoch;
    clearTimeout(timer);
    const {projectId,workspaceId}=context();
    try {
      for (const tab of tabs.children) tab.hidden=!projectId && ["项目笔记","技能"].includes(tab.textContent);
      workspace.replaceChildren(new Option(projectId?"选择目录":"默认工作目录",""));
      workspace.disabled=!projectId;
      if (projectId) {
        const list=await api(target()+"/workspaces");
        if (epoch!==request || !dialog.open) return;
        for (const ws of list.workspaces) workspace.append(new Option(ws.root,ws.id));
        workspace.value=workspaceId??(list.workspaces.length===1?list.workspaces[0].id:"");
      }
      workspace.onchange=()=>{context().setSpace(+workspace.value||null);render();};
      await render(page);
    } catch(e) { issue.textContent=e.message; }
  };
  dialog.onclose=()=>{++epoch;clearTimeout(timer);content.replaceChildren();};
}

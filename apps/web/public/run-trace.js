import { element } from "./ui.js";

const titles = new Map(Object.entries({
  read_file:"读取文件", search_files:"搜索文件", write_file:"写入文件", edit_file:"编辑文件",
  edit_range:"替换段落", run_command:"运行命令", load_skill:"载入技能", plan_tasks:"拆分任务",
  delegate_task:"委派任务", workflow_stage:"协作任务", merge_group:"合并副本", review_changes:"审查裁决",
  check_output:"交付检查", publish_files:"写回工作目录", read_memory:"读取记忆", write_memory:"保存记忆",
}));

export function stepTitle({kind,name}) {
  return kind==="model" ? "模型请求" : titles.get(name) ?? name;
}

function elapsed(ms) {
  if (ms==null) return "—";
  if (ms<1000) return ms+" ms";
  if (ms<60000) return (ms/1000).toFixed(1)+" s";
  return Math.floor(ms/60000)+":"+String(Math.floor(ms/1000)%60).padStart(2,"0");
}

// 一行对应一个持久化步骤。刷新时复用节点，保留展开状态、键盘焦点和阅读位置。
export function runTrace(root,agentName,names) {
  const panel=element("section","run-trace");
  const headline=element("div","trace-heading");
  const heading=element("strong"), stats=element("span");
  headline.append(heading,stats);
  const caption=element("p","trace-caption");
  const key=element("div","trace-key"), scale=element("span");
  key.append(element("span","trace-model","模型"),element("span","trace-tool","工具与协作"),
    element("span","trace-wait","等待"),scale);
  const steps=element("div","trace-steps");
  panel.append(headline,caption,key,steps);
  root.append(panel);

  function add(step,index) {
    const row=element("details"), summary=element("summary");
    const title=element("span","trace-title",stepTitle(step));
    title.title=step.name;
    const who=element("span","trace-worker",step.worker_name??agentName(step.agent_id));
    who.title=who.textContent;
    const track=element("span","trace-track"), bar=element("span",step.kind==="model"?"trace-model":"trace-tool");
    bar.append(element("span","trace-wait"));
    track.append(bar);
    track.setAttribute("aria-hidden","true");
    summary.append(element("span","trace-index",index+1),title,who,track,
      element("span","trace-duration"),element("span","trace-status"));
    row.append(summary,element("pre"));
    steps.append(row);
    return row;
  }

  return entry=>{
    const span=entry.steps.reduce((m,s)=>Math.max(m,(s.offset_ms??0)+(s.span_ms??0)),0);
    const usage=entry.steps.filter(s=>s.usage).map(s=>s.usage);
    const tokens=usage.reduce((n,u)=>n+u.tokens,0);
    heading.textContent="#"+entry.id+" · "+(names[entry.status]??entry.status);
    stats.textContent=[entry.steps.length+" 步",span?elapsed(span):"",
      usage.length?(usage.some(u=>u.estimated)?"约 ":"")+tokens.toLocaleString()+" tokens":""].filter(Boolean).join("  ·  ");
    caption.textContent=entry.message;
    scale.textContent=span?"首步开始至 "+elapsed(span)+" · 含等待":"按调用顺序";
    entry.steps.forEach((step,i)=>{
      const row=steps.children[i]??add(step,i);
      const bar=row.querySelector(".trace-track").firstChild;
      const duration=step.span_ms??step.duration_ms;
      const wait=step.status==="awaiting_approval"?duration:step.wait_ms??0;
      row.dataset.status=step.status;
      row.querySelector(".trace-status").textContent=names[step.status]??step.status;
      row.querySelector(".trace-duration").textContent=elapsed(duration);
      bar.hidden=step.offset_ms==null || duration==null;
      bar.style.left="min(calc(100% - 3px), "+Math.max(0,step.offset_ms??0)*100/Math.max(1,span)+"%)";
      bar.style.width=Math.max(0,duration??0)*100/Math.max(1,span)+"%";
      bar.firstChild.style.width=Math.min(100,Math.max(0,wait)*100/Math.max(1,duration))+"%";
      const pre=row.lastChild;
      if (row.dataset.detail!==step.status) {
        row.dataset.detail=step.status;
        pre.textContent=[step.name,step.call_id,step.offset_ms!=null?"开始 +"+elapsed(step.offset_ms):"",
          step.wait_ms!=null?"等待 "+elapsed(step.wait_ms):"",step.duration_ms!=null?"执行 "+elapsed(step.duration_ms):"",
          step.detail,step.result,step.usage&&JSON.stringify(step.usage,null,2)].filter(Boolean).join("\n");
      }
    });
  };
}

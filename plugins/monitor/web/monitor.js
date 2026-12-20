// 仅在面板可见时轮询。翻页和关闭后，旧请求不能覆盖当前视图。
export async function renderMonitor(root, { element, api, button, names, issue, isCurrent, openChat, refresh }) {
  const style = element("link");
  style.rel = "stylesheet";
  style.href = new URL("./monitor.css", import.meta.url).href;
  root.append(style);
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
    const jump=button("进入会话",()=>openChat(entry.chat));
    jump.dataset.entry=entry.id;
    item.append(label,info,jump);
    return item;
  }
  async function load(reset=false) {
    refresh();
    const seq=++request, live=()=>isCurrent() && seq===request;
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
      if (live()) refresh(()=>load(),5000);
    }
  }
  await load(true);
}

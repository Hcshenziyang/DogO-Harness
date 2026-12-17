const { chromium }=require("playwright");
const assert=require("node:assert/strict");
(async()=>{
  const browser=await chromium.launch({executablePath:process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE});
  try {
    const page=await browser.newPage();
    page.setDefaultTimeout(5500);
    const errors=[];
    page.on("pageerror",e=>errors.push(e.message));
    const [base,token]=process.argv.slice(2);
    await page.goto(base);
    await page.locator("#admin-login input").fill(token);
    await page.locator("#admin-login button[value=ok]").click();
    const button=name=>page.locator("#workbench").getByRole("button",{name,exact:true});
    const collaboration=page.locator("#messages [data-collaboration]");
    await collaboration.waitFor();
    assert.match(await collaboration.textContent(),/协作完成.*2\/2/);
    assert.equal(await page.locator("#messages .message.assistant").count(),1);
    assert.equal(await page.locator("#delegated-children").isVisible(),false);
    assert.ok(!(await page.locator("#messages").textContent()).includes("校对结果仅在详情可见"));
    const desktop=page.viewportSize();
    const capture=async name=>{
      if (process.env.DOGO_UI_PREVIEW!=="1") return;
      // 等窗口缩放后的下一次合成，避免截图在底部混入上一帧。
      await page.evaluate(()=>new Promise(done=>requestAnimationFrame(()=>requestAnimationFrame(done))));
      await page.screenshot({path:"target/qa-"+name+".png",animations:"disabled"});
    };
    await capture("conversation");
    await page.setViewportSize({width:375,height:770});
    const compact=await collaboration.boundingBox();
    assert.ok(compact && compact.x>=0 && compact.x+compact.width<=375);
    assert.ok(await collaboration.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await capture("conversation-compact");
    await page.setViewportSize(desktop);
    await collaboration.click();
    await page.getByText(/网页校对 · 临时/).first().waitFor();
    assert.equal(await page.locator("#bench-title").innerText(),"协作详情");
    assert(await page.locator("#bench-space").isHidden() && await page.locator("#bench-tabs").isHidden());
    await page.locator("#bench-content details summary").first().click();
    await page.getByText("校对结果仅在详情可见",{exact:true}).first().waitFor();
    await capture("collaboration");
    await page.setViewportSize({width:375,height:770});
    assert.ok(await page.locator("#bench-content").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await capture("collaboration-compact");
    await page.setViewportSize(desktop);
    page.once("dialog",async d=>d.accept("网页固定校对"));
    await button("保存为固定助手").click();
    await page.getByText("已保存为固定助手",{exact:true}).first().waitFor();
    await button("保存为流程技能").click();
    const workflowDraft=page.getByPlaceholder("SKILL.md 正文");
    await workflowDraft.waitFor();
    assert.match(await workflowDraft.inputValue(),/dogo-workflow/);
    assert.ok(!(await workflowDraft.inputValue()).includes("校对结果仅在详情可见"));
    await button("关闭").click();
    await collaboration.first().click();
    await button("完整执行记录").click();
    await button("返回会话记录").waitFor();
    assert(await page.locator("#bench-tabs").isVisible());
    await button("关闭").click();
    // Start a second turn from the composer and recover only the affected branch.
    await page.locator("#message-input").fill("会话内返工");
    await page.locator("#turn-workflow").check();
    await page.locator("#send-message").click();
    await collaboration.filter({hasText:"等待回答"}).click();
    const question = page.locator("#bench-content .bench-card").filter({hasText:"用哪种标点？"});
    await question.getByPlaceholder("补充说明").fill("用分号");
    await question.getByRole("button",{name:"发送",exact:true}).click();
    await button("关闭").click();
    await collaboration.filter({hasText:"协作未通过"}).click();
    const blocked = page.locator("#bench-content .bench-card").filter({hasText:"网页校对"}).first();
    await blocked.getByPlaceholder("返工要求").fill("改用逗号");
    page.once("dialog",d=>d.accept());
    await blocked.getByRole("button",{name:"返工并继续"}).click();
    await collaboration.filter({hasText:"协作完成"}).nth(1).waitFor();
    assert.equal(await collaboration.count(),2);
    assert.equal(await page.locator("#messages .message.assistant").count(),2);
    assert.equal(await page.locator("#message-input").inputValue(),"");
    assert.ok(!(await page.locator("#messages").textContent()).includes("逗号已核对"));
    console.log("PASS in-chat question, answer, blocked receipt and targeted rework");
    // 同一份历史里，主动停止、暂停和异常中断提供的操作各不相同。
    await page.route("**/api/conversations/*/runs",route=>route.fulfill({
      headers:{"Access-Control-Allow-Origin":new URL(base).origin},
      json:{runs:["cancelled","paused","failed","interrupted"].map((status,id)=>({
        id:id+1,agent_id:1,message:status,status,steps:[]
      }))}
    }),{times:1});
    await page.locator("#bench-open").click();
    const run=status=>page.locator("#bench-content .bench-card").filter({hasText:status});
    await run("cancelled").waitFor();
    assert.deepEqual(await run("cancelled").getByRole("button").allTextContents(),["执行详情"]);
    assert.equal(await run("cancelled").getByRole("spinbutton").count(),0);
    assert.equal(await run("paused").getByRole("button",{name:"恢复执行"}).count(),1);
    for (const status of ["failed","interrupted"]) {
      assert.equal(await run(status).getByRole("button",{name:"重试"}).count(),1);
    }
    await button("运行监视").click();
    await button("最近运行").click();
    const entries=page.locator(".monitor-entry");
    await entries.first().waitFor();
    assert.match(await page.locator(".monitor-metrics").innerText(),/tokens/);
    assert(await page.locator("#bench-space").isHidden());
    assert.equal(await page.locator(".monitor-entry button:not([data-entry])").count(),0);
    await capture("monitor");
    await page.setViewportSize({width:375,height:770});
    assert.ok(await page.locator("#bench-content").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    await capture("monitor-compact");
    const target=entries.last().getByRole("button",{name:"进入会话"});
    await target.scrollIntoViewIfNeeded();
    const bounds=await target.boundingBox();
    assert.ok(bounds && bounds.x>=0 && bounds.x+bounds.width<=375 && bounds.y>=0 && bounds.y+bounds.height<=770);
    await target.click();
    await page.locator("#workbench").waitFor({state:"hidden"});
    await page.setViewportSize(desktop);
    await collaboration.first().waitFor();
    await page.locator("#bench-open").click();
    await button("项目与权限").click();
    await page.getByPlaceholder("项目笔记").fill("browser-shared");
    await button("保存笔记").click();
    await page.waitForFunction(()=>document.querySelector('#bench-content textarea')?.value==="browser-shared");
    await button("技能").click();
    const starter=page.getByRole("combobox",{name:"起始模板"});
    // 核对本次实装的清单和正文，增删扩展时无需修改浏览器用例。
    const templates=new URL("./templates/", page.url());
    const manifest=await page.request.get(new URL("catalog.json",templates).href);
    assert(manifest.ok());
    const {entries:templatesInBuild}=await manifest.json();
    await starter.waitFor();
    assert.deepEqual(await starter.locator("option").evaluateAll(items=>items.slice(1).map(o=>o.value)),
                     templatesInBuild.map(item=>item.id));
    for (const {id,suggestName} of templatesInBuild) {
      const source=await page.request.get(new URL(id+"/SKILL.md",templates).href);
      assert(source.ok());
      const expected=(await source.text()).replace(/\r\n?/g,"\n");
      assert(expected.trim());
      await starter.selectOption(id);
      await page.waitForFunction(text=>document.querySelector('#bench-content textarea')?.value===text,expected);
      assert.equal(await page.getByPlaceholder("技能名称").inputValue(),suggestName?id:"");
      assert(await starter.isDisabled());
      await button("新建").click();
      await page.waitForFunction(()=>document.querySelector('#bench-content textarea')?.value==="");
    }
    await page.getByPlaceholder("技能名称").fill("qa");
    assert(await starter.isDisabled());
    await page.getByPlaceholder("SKILL.md 正文").fill("# sample");
    await button("保存").click();
    await button("编辑").click();
    await page.waitForFunction(()=>document.querySelector('#bench-content textarea')?.value==="# sample");
    await button("模型与用量").click();
    await button("添加供应商").click();
    await page.getByPlaceholder("模型，逗号分隔").waitFor();
    await button("计划").click();
    await page.getByPlaceholder("任务指令").fill("web timer");
    await button("添加计划").click();
    await button("移除计划").waitFor();
    await button("会话记录").click();
    await page.waitForTimeout(1300);
    await button("刷新").click();
    await button("执行详情").first().click();
    await button("返回会话记录").waitFor();
    assert.equal(await page.locator("#bench-error").textContent(),"");
    assert.deepEqual(errors,[]);
    console.log("PASS authenticated browser management, notes, skill, schedule and task navigation");
  } catch(e) { console.error(e);process.exitCode=1; } finally { await browser.close(); }
})();

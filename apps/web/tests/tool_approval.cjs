const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const { useFullFeatures } = require("./full_features.cjs");

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const [base, token] = process.argv.slice(2);
    await useFullFeatures(page);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(base);
    await page.locator("#admin-login input").fill(token);
    await page.locator("#admin-login button[value=ok]").click();
    await page.getByText("我会先核对笔记，再更新内容。").waitFor();
    await page.getByRole("button", { name: "执行追踪" }).click();
    const trace = page.locator("#workbench .run-trace");
    await trace.getByText("待审批", { exact:true }).waitFor();
    assert.equal(await trace.locator(".trace-track").count(), 2);
    const row = trace.locator("details").last();
    await row.locator("summary").click();
    const duration = row.locator(".trace-duration");
    const before = await duration.textContent();
    await page.waitForFunction(old => document.querySelector(".trace-steps details:last-child .trace-duration")?.textContent !== old, before);
    assert(await row.locator("pre").isVisible());
    if (process.env.DOGO_TRACE_CAPTURE) await page.locator("#workbench").screenshot({path:process.env.DOGO_TRACE_CAPTURE});
    await page.setViewportSize({ width:375, height:770 });
    assert(await trace.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await page.setViewportSize({ width:1024, height:800 });
    await page.keyboard.press("Escape");
    await page.getByRole("button", { name: "等待审批 · 查看请求" }).click();
    const card = page.locator("#workbench .bench-card").filter({ hasText: "mcp__remote__notes" });
    await card.waitFor();
    assert.match(await card.textContent(), /MCP 工具.*modify.*仅限本次/);
    assert.match(await card.locator("pre").textContent(), /<b>only-text<\/b>/);
    assert.equal(await card.locator("pre b, select").count(), 0);
    await card.getByRole("button", { name: "允许这一次" }).click();
    await card.waitFor({ state: "detached" });
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });

// 用真实页面和后端验证引导、回车排队、迟到的请求和停止后重新打开会话。
const { chromium } = require("playwright");
const assert = require("node:assert/strict");
const { useFullFeatures } = require("./full_features.cjs");

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await useFullFeatures(page);
    await page.goto(process.argv[2]);
    const input = page.locator("#message-input");
    const steer = page.locator("#steer-message");
    const send = page.locator("#send-message");
    await page.locator("#turn-agent:enabled").waitFor();
    assert(await steer.isHidden());
    await input.fill("检查项目");
    await send.click();
    await steer.waitFor();
    assert.equal(await send.getAttribute("aria-label"), "排队发送");
    await input.fill("只查登录");
    // 模拟页面刚看到可引导，服务端已结束的竞争。输入必须能原样重试。
    await page.route("**/turns/*/steer", route => route.fulfill({
      status: 409, json: { error: "该回合已结束" }
    }), { times: 1 });
    await steer.click();
    await page.getByText("该回合已结束", { exact: true }).waitFor();
    assert.equal(await input.inputValue(), "只查登录");
    await steer.click();
    await page.getByText("引导本轮 · 等待生效", { exact: true }).waitFor();
    assert.equal(await input.inputValue(), "");
    await input.fill("继续");
    await input.press("Enter");
    await page.getByText("已处理继续", { exact: true }).waitFor();
    assert.equal(await page.getByText("已加入本轮", { exact: true }).count(), 1);
    assert.equal(await page.getByText("过期答案").count(), 0);
    await input.fill("试试停止");
    await input.press("Enter");
    await page.locator(".partial").getByText("未完成的正文").waitFor();
    await page.getByRole("button", { name: "停止", exact: true }).click();
    const stopped = page.locator(".message.stopped");
    await stopped.waitFor();
    await page.reload();
    await stopped.waitFor();
    assert.match(await stopped.locator(".bubble").textContent(), /未完成的正文/);
    assert.match(await stopped.locator(".stop-note").textContent(), /已停止/);
    assert.equal(await page.getByText("试试停止", { exact: true }).count(), 1);
    assert.equal(await stopped.getByRole("button", { name: "停止" }).count(), 0);
    assert(await steer.isHidden());
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
})().catch(error => { console.error(error); process.exitCode = 1; });

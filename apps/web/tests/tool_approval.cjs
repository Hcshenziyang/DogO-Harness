const { chromium } = require("playwright");
const assert = require("node:assert/strict");

(async () => {
  const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });
  try {
    const page = await browser.newPage();
    page.setDefaultTimeout(8000);
    const [base, token] = process.argv.slice(2);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(base);
    await page.locator("#admin-login input").fill(token);
    await page.locator("#admin-login button[value=ok]").click();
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

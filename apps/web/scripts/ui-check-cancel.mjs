import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const chrome = process.env.CHROME_BIN ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const base = process.env.WEB_BASE ?? "http://localhost:15173";
const password = process.env.SEED_PASSWORD;
if (!password) throw new Error("Set SEED_PASSWORD for the development test account.");
const docTitle = process.env.DOC_TITLE;
assert.ok(docTitle, "DOC_TITLE is required");

const browser = await chromium.launch({ executablePath: chrome, headless: true });
const context = await browser.newContext({
  viewport: { width: 1440, height: 1000 },
  colorScheme: "dark",
});
const page = await context.newPage();
const errors = [];
page.on("pageerror", (error) => errors.push(`pageerror: ${error.message}`));
page.on("response", (response) => {
  if (response.status() < 400) return;
  const url = response.url();
  if (url.endsWith("/favicon.ico")) return;
  if (response.status() === 401 && url.includes("/api/v1/auth/me")) return;
  errors.push(`http: ${response.status()} ${url}`);
});

try {
  await page.goto(`${base}/login`, { waitUntil: "networkidle" });
  await page.fill("#login-id", "alice");
  await page.fill("#password", password);
  await page.click('button[type="submit"]');
  await page.waitForURL(`${base}/`);
  await page.getByText("顧客管理システム").first().click();
  await page.waitForURL(/\/documents$/);

  const row = page.locator("tbody tr", { hasText: docTitle }).first();
  await row.waitFor({ timeout: 30_000 });
  await row.locator("a.row-title").click();
  await page.waitForURL(/\/documents\/[^/]+$/);

  await page.getByRole("button", { name: /^(解析を実行|再解析)$/ }).click();
  await page.locator(".job-strip").waitFor({ timeout: 30_000 });
  await page.getByRole("button", { name: "解析を取消" }).click();
  const cancelledBadge = page.locator(".job-strip .badge", { hasText: "取消済み" });
  await cancelledBadge.waitFor({ timeout: 60_000 });
  const docBadge = await cancelledBadge.innerText();
  await page.waitForTimeout(1500);
  await page.screenshot({ path: "/tmp/fumishiru-cancel-doc-1440.png", fullPage: true });
  await page.setViewportSize({ width: 607, height: 900 });
  await page.waitForTimeout(400);
  await page.screenshot({ path: "/tmp/fumishiru-cancel-doc-607.png", fullPage: true });
  await page.setViewportSize({ width: 1440, height: 1000 });

  console.log(JSON.stringify({ docBadge, errors }));
  assert.equal(errors.length, 0, errors.join("\n"));
} finally {
  await browser.close();
}
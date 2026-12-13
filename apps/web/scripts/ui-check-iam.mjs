// Standalone, mocked API: no credentials or live directory required.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const base = process.env.WEB_BASE || "http://127.0.0.1:15173";
const page = await browser.newPage({ viewport: { width: 607, height: 900 } });
page.setDefaultTimeout(6000);
const owner = { login_id: "owner", display_name: "責任者", user_id: "one", is_active: true, role: "OWNER", role_source: "SCIM" };
const member = { login_id: "reader", display_name: "担当者", user_id: "two", is_active: true, role: "VIEWER", role_source: "SCIM" };
const members = [owner, member];
let writes = 0;
let concurrentChange = true;
let fetches = 0;
let revocations = 0;
const errors = [];
page.on("pageerror", (err) => errors.push(err.message));
try {
  await page.route("**/api/v1/**", (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname.slice("/api/v1".length);
    const send = (json) => route.fulfill({ json });
    if (path === "/auth/me") return send({ user_id: owner.user_id, display_name: owner.display_name,
      memberships: [{ project_id: "p", project_name: "経理", project_code: "P", role: owner.role }] });
    if (path === "/projects/p/members") {
      if (++fetches === 1) return route.fulfill({ status: 503, json: { code: "UNAVAILABLE" } });
      return send({ members });
    }
    if (path === "/projects/p/members/one" && req.method() === "PATCH") {
      assert.deepEqual(req.postDataJSON(), { role: "OWNER", expected_role: "OWNER", expected_role_source: "SCIM", preserve_role: true });
      owner.role_source = "MANUAL";
      writes++;
      return route.fulfill({ status: 204 });
    }
    if (path === "/projects/p/members/two" && req.method() === "PATCH") {
      const expected = concurrentChange ? "VIEWER" : "TESTER";
      assert.deepEqual(req.postDataJSON(), {
        role: "DEVELOPER", expected_role: expected, expected_role_source: "SCIM", preserve_role: false,
      });
      if (concurrentChange) {
        member.role = "TESTER";
        concurrentChange = false;
        return route.fulfill({ status: 409, json: { code: "CONFLICT_MEMBER_CHANGED" } });
      }
      writes++;
      member.role = req.postDataJSON().role;
      member.role_source = "MANUAL";
      return route.fulfill({ status: 204 });
    }
    if (path === "/auth/sessions") {
      const now = new Date().toISOString();
      const row = { created_at: now, last_seen_at: now, expires_at: now };
      return send({ sessions: [{ ...row, id: "current", current: true },
        ...(!revocations ? [{ ...row, id: "mobile", current: false }] : [])] });
    }
    if (path === "/auth/logout-all" && req.method() === "POST") {
      revocations++;
      return send({ revoked: 1 });
    }
    return route.fulfill({ status: 404, json: {} });
  });
  await page.goto(base + "/users?project=p");
  await page.getByRole("alert").waitFor();
  assert.equal(await page.locator(".empty").count(), 0);
  await page.getByRole("button", { name: "再試行" }).click();
  const ownerChoice = page.locator("tbody tr", { hasText: owner.display_name }).locator("select");
  await ownerChoice.waitFor();
  assert.equal(await ownerChoice.isDisabled(), true);
  const row = page.locator("tbody tr", { hasText: member.display_name });
  await row.getByText("ディレクトリ同期").waitFor();
  await row.locator("select").selectOption("DEVELOPER");
  await page.getByRole("dialog").getByText(/変更後は手動管理/).waitFor();
  await page.keyboard.press("Escape");
  assert.equal(writes, 0);
  await row.locator("select").selectOption("DEVELOPER");
  await page.getByRole("button", { name: "変更を確定" }).click();
  await page.getByText(/変更は保存されていません/).waitFor();
  assert.equal(writes, 0);
  assert.equal(await row.locator("select").inputValue(), "TESTER");
  await row.locator("select").selectOption("DEVELOPER");
  await page.getByRole("button", { name: "変更を確定" }).click();
  await row.getByText("手動", { exact: true }).waitFor();
  assert.equal(writes, 1);
  assert.equal(member.role, "DEVELOPER");
  await page.getByText(/このプロジェクトで同期中の所属は 1 件/).waitFor();
  const ownerRow = page.locator("tbody tr", { hasText: owner.display_name });
  await ownerRow.getByRole("button", { name: "ロールを維持して手動管理へ" }).click();
  await page.getByRole("dialog").getByText(/設定元を手動に変更します/).waitFor();
  await page.getByRole("dialog").getByRole("button", { name: "変更を確定" }).click();
  await ownerRow.getByText("手動", { exact: true }).waitFor();
  await page.getByText(/このプロジェクトの所属はすべて手動管理です/).waitFor();
  assert.equal(writes, 2);
  assert.equal(await ownerChoice.isDisabled(), true);
  assert.equal(owner.role, "OWNER");
  await page.goto(base + "/security");
  const button = page.getByRole("button", { name: "他の端末をサインアウト", exact: true }).first();
  await button.click();
  await page.getByRole("dialog").waitFor();
  assert.equal(revocations, 0);
  await page.getByRole("dialog").getByRole("button", { name: "他の端末をサインアウト" }).click();
  await page.waitForFunction(() => document.querySelectorAll("tbody tr").length === 1);
  assert.equal(revocations, 1);
  assert.equal(await button.isDisabled(), true);
  assert.deepEqual(errors, []);
  console.log("IAM UI: error/retry, source, role preview/cancel/apply and session review OK");
} finally {
  await browser.close();
}

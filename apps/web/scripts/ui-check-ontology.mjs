// Ontology 画面の受入。DRAFT の作成 → 型/関係型の編集 → マトリクス → 破棄まで。
//
//   npm run check:ui:ontology
//   WEB_BASE=http://localhost:15206 CHROME_BIN=... npm run check:ui:ontology
//
// 前提: 使い捨ての API、Vite とテスト専用の知識庫。
// 画面から作った DRAFT は最後に API で破棄する。**公開版には触らない。**
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const chrome =
  process.env.CHROME_BIN ?? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const base = process.env.WEB_BASE ?? "http://localhost:15206";
const origin = new URL(base);
if (origin.protocol !== "http:" || !["127.0.0.1", "localhost", "[::1]"].includes(origin.hostname)
    || process.env.FUMISHIRU_DISPOSABLE_ONTOLOGY !== "1") {
  throw new Error("Use a disposable loopback API and set FUMISHIRU_DISPOSABLE_ONTOLOGY=1.");
}
const login = process.env.SEED_LOGIN ?? "alice";
const password = process.env.SEED_PASSWORD;
if (!password) throw new Error("Set SEED_PASSWORD for the development test account.");
const projectName = process.env.PROJECT_NAME ?? "顧客管理システム";

const browser = await chromium.launch({ executablePath: chrome, headless: true });
const context = await browser.newContext({
  viewport: { width: 1600, height: 1000 },
  colorScheme: "dark",
});
const page = await context.newPage();
const errors = [];
page.on("pageerror", (error) => errors.push(`pageerror: ${error.message}`));
page.on("response", (response) => {
  if (response.status() < 400) return;
  const url = response.url();
  if (url.endsWith("/favicon.ico")) return;
  // ログイン前の /auth/me は 401 が正常。
  if (response.status() === 401 && url.includes("/api/v1/auth/me")) return;
  // 破棄してから「DRAFT を読む」は 404 が正常（画面は公開版を出す）。
  if (response.status() === 404 && url.includes("/graph/ontology/draft")) return;
  errors.push(`http: ${response.status()} ${url}`);
});

let projectId = "";

try {
  await page.goto(`${base}/login`, { waitUntil: "networkidle" });
  await page.fill("#login-id", login);
  await page.fill("#password", password);
  await page.click('button[type="submit"]');
  await page.waitForURL((url) => url.pathname === "/" || url.pathname.endsWith("/documents"));
  if (new URL(page.url()).pathname === "/") {
    // Multiple memberships require choosing a project from the list.
    await page.locator(".project-card").filter({ hasText: projectName }).first().click();
  }
  await page.waitForURL(/\/documents$/);
  projectId = new URL(page.url()).pathname.split("/")[2];

  const draftUrl = `${base}/api/v1/projects/${projectId}/graph/ontology/draft`;
  assert.equal((await context.request.get(draftUrl)).status(), 404, "既存の草稿は変更しません");

  await page.goto(`${base}/projects/${projectId}/ontology`, { waitUntil: "networkidle" });

  const publishedRows = await page.locator(".graph-layout .panel").nth(0).locator("tbody tr").count();
  assert.ok(publishedRows > 0, "公開版の実体型が表示されていない");

  // ── DRAFT を作る
  await page.getByRole("button", { name: "型を編集" }).click();
  await page.locator(".chip-warn", { hasText: "編集中" }).waitFor({ timeout: 10_000 });

  const initial = await (await context.request.get(draftUrl)).json();
  assert.ok(initial.draft_etag);
  const entityRows = page.locator(".graph-layout .panel").nth(0).locator("tbody tr");
  const relationRows = page.locator(".graph-layout .panel").nth(1).locator("tbody tr");

  // ── 実体型: 追加 → 編集 → 削除
  await page.locator('input[placeholder="名前"]').nth(0).fill("E2E_TYPE");
  await page.locator('input[placeholder="表示名"]').nth(0).fill("E2E 型");
  await page.getByRole("button", { name: "型を追加", exact: true }).click();
  const addedRow = entityRows.filter({ hasText: "E2E_TYPE" }).first();
  await addedRow.waitFor({ timeout: 10_000 });
  assert.match(await addedRow.innerText(), /E2E 型/);
  const stale = await context.request.delete(draftUrl, { headers: {"If-Match": initial.draft_etag} });
  assert.equal(stale.status(),409);
  assert.equal((await (await context.request.get(draftUrl)).json()).id,initial.id);

  await addedRow.getByRole("button", { name: "編集" }).click();
  // クリック直後に fill すると、行の値がフォームへ反映される前の入力が
  // 上書きされる。「編集中は名前が disabled」を確定信号として待つ。
  await page.waitForFunction(
    () => {
      const input = document.querySelectorAll('input[placeholder="名前"]')[0];
      return input instanceof HTMLInputElement && input.disabled;
    },
    null,
    { timeout: 5000 },
  );
  const nameInput = page.locator('input[placeholder="名前"]').nth(0);
  assert.equal(await nameInput.isDisabled(), true, "編集中は名前を編集できてはいけない");
  await page.locator('input[placeholder="表示名"]').nth(0).fill("E2E 型 更新");
  await page.getByRole("button", { name: "更新" }).first().click();
  // 行が存在するだけでは再描画前を読むことがある。**新しい表示名が出るまで**待つ。
  await entityRows
    .filter({ hasText: "E2E 型 更新" })
    .first()
    .waitFor({ timeout: 10_000 });

  // ── 関係型: 明示的な端点つきで追加（マトリクスが点灯する条件）
  await page.locator('input[placeholder="名前"]').nth(1).fill("E2E_REL");
  await page.locator('input[placeholder="表示名"]').nth(1).fill("E2E 関係");
  await page.locator('input[placeholder^="始点の型"]').fill("Document");
  await page.locator('input[placeholder^="終点の型"]').fill("Sheet");
  await page.getByRole("button", { name: "関係型を追加" }).click();
  await relationRows.filter({ hasText: "E2E_REL" }).first().waitFor({ timeout: 10_000 });

  // ── マトリクス: 絞り込み → セル押下でフォームに反映
  await page.getByRole("button", { name: "マトリクス" }).click();
  await page.fill('input[placeholder="型を絞り込む"]', "Document");
  const heads = await page.locator("table.matrix th.matrix-head").allInnerTexts();
  assert.deepEqual(heads, ["Document"], `絞り込み後の見出し: ${heads.join(",")}`);

  // 絞り込みは行と列の両方に効くので、Document だけにすると Sheet 列が消える。
  // セルを見るために絞り込みを解除する。
  await page.fill('input[placeholder="型を絞り込む"]', "");
  await page.waitForTimeout(300);
  const allHeads = await page.locator("table.matrix th.matrix-head").allInnerTexts();
  const sheetIndex = allHeads.indexOf("Sheet");
  assert.ok(sheetIndex >= 0, `Sheet 列が無い: ${allHeads.slice(0, 8).join(",")}`);

  const documentRow = page.locator("table.matrix tbody tr", { hasText: "Document" }).first();
  const litCell = documentRow.locator("td.matrix-cell").nth(sheetIndex);
  await litCell.waitFor({ timeout: 10_000 });
  assert.match(await litCell.getAttribute("title"), /Document → Sheet: .*E2E_REL/);
  await litCell.click();
  const sourceValue = await page.locator('input[placeholder^="始点の型"]').inputValue();
  assert.equal(sourceValue, "Document", "セル押下で始点が入る");

  // ── 破棄: 公開版は変わらない
  assert.ok(await page.getByRole("button", { name: "この版を公開" }).isDisabled());
  await page.getByRole("button", { name: "取消", exact: true }).click();
  await page.getByRole("button", { name: "編集を閉じる" }).click();
  let latest = await (await context.request.get(draftUrl)).json();
  assert.equal(latest.id,initial.id);
  // 自由定義の非表示項目。スキーマだけの変更も ETag を更新する。
  const schema = { type: "object", properties: { trace: { type: "string" } } };
  for (const [key, name, flag] of [
    ["entity_types", "E2E_TYPE", "is_abstract"], ["relation_types", "E2E_REL", "is_transitive"],
  ]) {
    const endpoint = draftUrl.replace(/draft$/, key.replace("_", "-"));
    const put = async (suffix, data, status = 200) => {
      const res = await context.request.put(endpoint + suffix, {
        headers: { "If-Match": latest.draft_etag }, data,
      });
      assert.equal(res.status(), status);
      if (status !== 200) return;
      const saved = await res.json();
      assert.notEqual(saved.draft_etag, latest.draft_etag);
      latest = saved;
    };
    const current = () => latest[key].find((item) => item.name === name);
    await put("", { ...current(), [flag]: true });
    await put("", { ...current(), properties_schema: schema });
    const edit = { ...current(), display_name_ja: "表示の変更", [flag]: false, properties_schema: {} };
    await put("?create_only=true", edit, 400);
    await put("?create_only=false", edit);
    assert.equal(current().display_name_ja, "表示の変更");
    assert.equal(current()[flag], true);
    assert.deepEqual(current().properties_schema, schema);
    if (key === "relation_types") {
      await put("", { ...current(), properties_schema: undefined, display_name_ja: "旧版からの変更" });
      assert.deepEqual(current().properties_schema, schema);
    }
  }
  // 同じ草稿を開いた二人が同時に変更。後続の保存は競合になり、先着した変更だけが残る。
  const writes = await Promise.all(["E2E_LEFT", "E2E_RIGHT"].map((name) =>
    context.request.put(draftUrl.replace(/draft$/, "entity-types"), {
      headers: { "If-Match": latest.draft_etag },
      data: { name, display_name_ja: name, parent_type: null, is_abstract: false, properties_schema: {} },
    }),
  ));
  assert.deepEqual(writes.map((r) => r.status()).sort(), [200, 409]);
  const winner = await writes.find((r) => r.status() === 200).json();
  const saved = await (await context.request.get(draftUrl)).json();
  assert.equal(saved.id, initial.id);
  assert.notEqual(saved.draft_etag, latest.draft_etag);
  assert.equal(saved.draft_etag, winner.draft_etag);
  const accepted = writes[0].status() === 200 ? "E2E_LEFT" : "E2E_RIGHT";
  assert.deepEqual(saved.entity_types.map((t) => t.name).filter((n) => /^E2E_(LEFT|RIGHT)$/.test(n)), [accepted]);
  assert.equal((await context.request.delete(draftUrl, {
    headers: { "If-Match": winner.draft_etag },
  })).status(), 204);
  await page.reload({ waitUntil: "networkidle" });
  const afterRows = await page.locator(".graph-layout .panel").nth(0).locator("tbody tr").count();
  assert.equal(afterRows, publishedRows, "DRAFT を破棄しても公開版の行数は変わらない");
  assert.equal(
    await page.locator(".chip-warn", { hasText: "編集中" }).count(),
    0,
    "破棄後は編集中の表示が消える",
  );

  assert.deepEqual(errors, [], `画面エラー: ${errors.join(" / ")}`);
  console.log(
    JSON.stringify(
      { publishedRows, filteredHeads: heads, afterRows, errors: errors.length },
      null,
      1,
    ),
  );
} finally {
  // Do not discard an unknown shared draft after failure.
  await browser.close();
}

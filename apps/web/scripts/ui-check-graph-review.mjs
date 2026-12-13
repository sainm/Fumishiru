// Controlled HTTP fixtures; never modify a real ontology or upload documents.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const base = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const page = await browser.newPage({ viewport: { width: 1440, height: 960 } });
page.setDefaultTimeout(6500);
const project = "/projects/qa";
const prefix = "顧客請求情報を対象とした機能設計書 / ";
const schema = { type: "object", properties: { trace: { type: "string" } } };
const entity = { name: "Invoice", display_name_ja: "請求書", is_abstract: true, properties_schema: schema };
const relation = { name: "COVERS", display_name_ja: "包含", cardinality: "1:N", is_transitive: true,
  source_types: ["Invoice"], target_types: ["*"], properties_schema: schema };
let published = { version: "v1", status: "PUBLISHED", entity_types: [entity], relation_types: [relation] };
let draft = { ...published, version: "draft", status: "DRAFT", draft_etag: "one" };
const rows = Array.from({ length: 51 }, (_, i) => {
  const locator = { kind: "xlsx", sheet: "明細", range: "A" + (i + 1) + ":D" + (i + 1) };
  return { id: "n" + (i + 1), name: prefix + locator.range, entity_type: "Region",
    revision: "old", resolution: "RESOLVED",
    properties: { document_id: "doc", revision_id: "old", node_type: "REGION", locator } };
});
const errors = [];
const writes = [];
const jumps = [];
const more = [];
page.on("pageerror", (error) => errors.push(error.message));
const button = (name) => page.getByRole("button", { name, exact: true });
try {
  await page.route("**/api/v1/**", async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice("/api/v1".length);
    const send = (json, status = 200) => route.fulfill({ json, status });
    if (path === "/auth/me") return send({ user_id: "QA", display_name: "QA",
      memberships: [{ project_id: "qa", project_name: "QA", project_code: "QA", role: "OWNER" }] });
    if (path === project + "/retrieval:query") return send({
      stats: { candidates: 0, latency_ms: 1 }, stages: [], chunks: [], sources: [],
      degraded: ["extraction_partial:2", "extraction_unknown:1"],
    });
    if (path.endsWith("/graph/stats")) return send({ pg_nodes: 51, pg_relationships: 0 });
    if (path.endsWith("/graph/ontology")) return send(published);
    if (path.endsWith("/graph/ontology/versions")) return send({ items: [
      { id: published.version, status: published.status, version: published.version },
    ] });
    if (path.endsWith("/graph/ontology/drafts")) return send(draft);
    if (path.endsWith("/graph/ontology/publish")) {
      published = { ...draft, version: "v2", status: "PUBLISHED" };
      return send(published);
    }
    if (path.endsWith("-types")) {
      const body = req.postDataJSON();
      writes.push([url.searchParams.get("create_only"), req.headers()["if-match"], body]);
      const key = path.endsWith("entity-types") ? "entity_types" : "relation_types";
      draft = { ...draft, draft_etag: "etag" + writes.length, [key]: [body] };
      return send(draft);
    }
    if (path.endsWith("/graph/entities")) {
      if (url.searchParams.get("q") === "offline") return send({ code: "UNAVAILABLE" }, 503);
      const cursor = url.searchParams.get("cursor");
      if (cursor) {
        more.push([cursor, url.searchParams.get("q")]);
        return send({ items: rows.slice(50), has_more: false });
      }
      return send({ items: rows.slice(0, 50), next_cursor: "next", has_more: true });
    }
    if (path.endsWith("/graph/subgraph")) {
      const node = rows.find(({ id }) => id === url.searchParams.get("root"));
      return send({ nodes: [node], edges: [] });
    }
    if (path.includes("/graph/traceability/")) return send({ ancestors: [], descendants: [] });
    if (path === "/documents/doc") return send({ id: "doc", title: "明細", project_id: "qa", current_revision: { id: "new" } });
    if (path.endsWith("/tree") || path.endsWith("/chunks")) {
      jumps.push([url.searchParams.get("revision_id"), url.searchParams.get("parent") ?? url.searchParams.get("node_id")]);
      const locator = rows[50].properties.locator;
      if (path.endsWith("/tree")) return send({ nodes: [], parent_node: { id: "n51", kind: "REGION", name: "明細", locator } });
      return send({ items: [{ id: "c", text: "当該位置の本文", locator, token_count: 4, ordinal: 0, chunk_type: "TABLE" }] });
    }
    errors.push(req.method() + " " + path);
    return send({}, 404);
  });

  await page.goto(base + project + "/search?q=X01");
  await page.getByText("検索範囲全体の結果は確認できません。").waitFor();
  const warning = await page.locator(".page-notice").innerText();
  assert.match(warning, /2 版に抽出時の警告/);
  assert.match(warning, /1 版は抽出範囲が未計測/);

  assert.equal(await page.getByRole("link", { name: "この版の原本・抽出範囲を確認" }).count(), 0);
  await page.goto(base + project + "/search?q=X01&revision=old&document=doc");
  await page.getByText("検索範囲全体の結果は確認できません。").waitFor();
  const editionLink = page.getByRole("link", { name: "この版の原本・抽出範囲を確認" });
  assert.equal(await editionLink.getAttribute("href"), project + "/documents/doc?revision=old");
  await page.locator("input.search-query").fill("X02");
  await page.locator("form button[type=submit]").click();
  await page.waitForURL((url) => url.searchParams.get("q") === "X02");
  assert.equal(new URL(page.url()).searchParams.get("document"), "doc");
  assert.equal(await editionLink.getAttribute("href"), project + "/documents/doc?revision=old");

  await page.goto(base + project + "/graph");
  await page.locator(".graph-node").waitFor();
  const first = await page.locator("svg.graph-canvas text").textContent();
  await page.locator("input.search-query").fill("not-yet-submitted");
  await button("さらに読み込む").click();
  await page.locator("aside button.tree-item").nth(50).click();
  await page.locator(".graph-node").waitFor();
  assert.deepEqual(more, [["next", null]]);
  assert.notEqual(await page.locator("svg.graph-canvas text").textContent(), first);
  await page.getByRole("link", { name: "この版の該当箇所を開く" }).click();
  await page.locator('[data-node="n51"]').waitFor();
  await page.locator(".chunk-text", { hasText: "当該位置の本文" }).waitFor();
  assert.deepEqual(jumps, [["old", "n51"], ["old", "n51"]]);
  await page.goto(base + project + "/graph");
  await page.locator("input.search-query").fill("offline");
  await page.locator("form button[type=submit]").click();
  await page.locator(".page-error").waitFor();
  assert.equal(await page.locator(".graph-layout .empty").count(), 0);

  // Build a same-document history stack around the editor. No page reload
  // or DOM click is involved when the browser moves Back or Forward.
  await page.locator('a[href$="/ontology"]').click();
  const graphLink = page.locator('.page-head a[href$="/graph"]');
  await graphLink.click();
  await page.locator('a[href$="/ontology"]').waitFor();
  await page.goBack();
  const names = page.getByPlaceholder("名前", { exact: true });
  const displays = page.getByPlaceholder("表示名", { exact: true });
  const publish = button("この版を公開");
  await button("型を編集").click();
  await names.first().fill("DraftType");
  const warningDialog = page.getByRole("dialog", {name: "入力中の内容を破棄しますか？"});
  for (const leave of [() => page.goBack(), () => page.goForward(), () => graphLink.click()]) {
    await leave();
    await warningDialog.getByRole("button", {name: "キャンセル"}).click();
    await page.waitForURL(base + project + "/ontology");
    assert.equal(await names.first().inputValue(), "DraftType");
  }
  await page.goBack();
  await warningDialog.getByRole("button", {name: "保存せずに移動"}).click();
  await page.waitForURL(base + project + "/graph");
  await page.locator('a[href$="/ontology"]').click();
  await button("型を編集").click();
  assert.equal(await names.first().inputValue(), "");
  assert.equal(writes.length, 0, "Discarding unsaved input must not alter the shared draft");
  await names.first().fill("Invoice");
  await displays.first().fill("別名");
  assert.ok(await button("型を追加").isDisabled());
  assert.ok(await publish.isDisabled());
  page.once("dialog", (dialog) => dialog.dismiss());
  await button("編集を閉じる").click();
  assert.equal(await names.first().inputValue(), "Invoice");
  await names.last().fill("COVERS");
  await displays.last().fill("別名");
  assert.ok(await button("関係型を追加").isDisabled());
  await button("取消").first().click();
  assert.equal(await names.last().inputValue(), "COVERS");
  assert.ok(await publish.isDisabled());
  await button("取消").click();
  assert.equal(writes.length, 0);
  for (const [index, name] of [[0, "請求明細"], [1, "関連"]]) {
    await button("編集").nth(index).click();
    await displays.nth(index).fill(name);
    await button("更新").click();
    await page.locator("tbody tr").filter({ hasText: name }).waitFor();
  }
  assert.deepEqual(writes.map(([mode, tag]) => [mode, tag]), [["false", "one"], ["false", "etag1"]]);
  assert.equal(writes[0][2].is_abstract, true);
  assert.equal(writes[1][2].is_transitive, true);
  assert.deepEqual(writes[0][2].properties_schema, schema);
  assert.deepEqual(writes[1][2].properties_schema, schema);
  await publish.click();
  await page.locator('option[value="v2"]').waitFor({ state: "attached" });
  assert.deepEqual(errors, []);
  console.log("Extraction scope warnings, 51st graph node, pinned Office jumps, failed list, form guards, schema and version refresh passed.");
} finally {
  await browser.close();
}

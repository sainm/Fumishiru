// Controlled browser regression against the real web app; no application service is used.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const base = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const page = await browser.newPage();
page.setDefaultTimeout(9000);
const project = "/projects/qa";
const document = { id: "doc", project_id: "qa", doc_type: "MANUAL", title: "引継書" };
const revision = {
  id: "edition", status: "CURRENT", parse_status: "FAILED", parsed_at: null,
  mime_type: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  file_size: 2000, chunk_count: 0, page_count: 0, acquired_at: "2026-01-01T00:00:00Z",
};
const node = (id) => ({ id, name: "Node" + id, entity_type: "Section", revision: "r1", resolution: "EXACT" });
const modelOptions = ["1", "2"].map((rev) => ({ model_id: "m" + rev, name: "local", revision: rev, dim: 1024 }));
const builds = [
  { id: "B1", model_id: "m1", status: "READY", model_name: "local", revision: "1", is_active: false, chunk_count: 210 },
  { id: "B2", model_id: "m2", status: "BUILDING", model_name: "local", revision: "2", is_active: false,
    chunk_count: 200, target_chunks: 210, job_id: "J2", job_status: "RUNNING" },
  { id: "B3", model_id: "m1", status: "FAILED", model_name: "local", revision: "1", is_active: false,
    chunk_count: 0, target_chunks: 210, job_id: "J3", job_status: "FAILED", error_message: "Model offline" },
];
let locator = { kind: "pptx", slide: 7, shape_ids: ["2"] };
let quote = "スライドの根拠";
let role = "OWNER";
let projection = "off";
let attempts = 0;
let holdB;
const blocked = new Promise((resolve) => { holdB = resolve; });
const models = [];
const activations = [];
const errors = [];
page.on("pageerror", (error) => errors.push(error.message));
try {
  await page.route("**/api/v1/**", async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice("/api/v1".length);
    const send = (json) => route.fulfill({ json });
    if (path === "/auth/me") return send({ user_id: "QA", display_name: "Demo",
      memberships: [{ project_id: "qa", project_name: "Demo", project_code: "QA", role }] });
    if (path === project + "/jobs") return send({ items: [{
      kind: "DOCUMENT_PARSE", document_id: "doc", revision_id: revision.id, job_id: "failed",
      status: "FAILED", next_action: "REPLACE_SOURCE", can_retry: false,
    }] });
    if (path === "/documents/doc") return send({ ...document, current_revision: revision });
    if (path === "/documents/doc/revisions") return send({ items: [revision] });
    if (path === project + "/embedding-models") return send({ items: modelOptions });
    if (path === project + "/index-builds") {
      if (req.method() === "POST") {
        models.push(req.postDataJSON());
        return send({ job_id: "accepted" });
      }
      return send({ items: builds });
    }
    if (path === "/jobs/J2:cancel") {
      builds[1].job_status = "CANCELLED";
      builds[1].status = "FAILED";
      return send({ status: "CANCELLED" });
    }
    if (path === project + "/index-builds/B1:activate") {
      activations.push(req.postDataJSON());
      if (activations.length === 1) {
        builds.push({ id: "B4", model_id: "retired", model_name: "old", revision: "3",
          status: "READY", is_active: true, chunk_count: 210 });
        return route.fulfill({ status: 409, json: { code: "CONFLICT_REVISION_SUPERSEDED" } });
      }
      builds[3].is_active = false;
      builds[0].is_active = true;
      return send(builds[0]);
    }
    if (path === project + "/retrieval:query") {
      const { query } = req.postDataJSON();
      if (query === "key" && ++attempts === 2) {
        return route.fulfill({ status: 503, json: { code: "MOCK_UNAVAILABLE" } });
      }
      const chunks = query === "key" ? [{
        chunk_id: "C", revision_id: revision.id, document_id: document.id, evidence_id: "E",
        locator, quote: "result " + attempts, score: 0.6, recall_sources: ["lexical"],
      }] : [];
      return send({ query, stats: { candidates: chunks.length, latency_ms: 1 }, stages: [],
        degraded: ["bbox_unavailable", "embedding_local_fallback", ...(chunks.length || query === "ok" ? [] : [query])],
        chunks, sources: [{ ...document, revision_id: revision.id }] });
    }
    if (path === "/evidence/E") return send({
      document_id: document.id, revision_id: revision.id, locator, evidence_id: "E", quote,
    });
    if (path.endsWith("/graph/stats")) return send({
      pg_nodes: 3, pg_relationships: 1, projection_mode: projection, rebuild_required: true,
      pending_events: projection === "off" ? 0 : 3, ontology_version: "1",
    });
    if (path.endsWith("/graph/ontology")) return send({ entity_types: [
      { name: "Section", display_name_ja: "節" }, { name: "Custom", display_name_ja: "独自定義" },
    ], relation_types: [] });
    if (path.endsWith("/graph/entities")) return send({
      items: url.searchParams.has("q") ? [] : [node("A"), node("B"), node("C")],
    });
    if (path.endsWith("/graph/subgraph")) {
      const id = url.searchParams.get("root");
      if (id === "B") await blocked;
      return send({ nodes: [node(id)], edges: [] });
    }
    if (path.includes("/graph/traceability/")) {
      return send({ ancestors: [node("ParentOf" + path.split("/").at(-1))], descendants: [] });
    }
    if (path.endsWith("/graph/ontology/versions")) return send({ items: [] });
    errors.push(req.method() + " " + path);
    return route.fulfill({ status: 500, json: { code: "UNEXPECTED_ROUTE" } });
  });

  await page.goto(base + project + "/documents/doc");
  await page.locator(".revision-row").waitFor();
  assert.equal(await page.locator('.revision-row a[href*="/search"]').count(), 0);
  assert.equal(await page.locator('a[href$="/explorer"]').count(), 0);
  await page.locator(".page-head .next-action", {hasText: "原本を確認"}).waitFor();
  assert.equal(await page.locator(".page-head button", {hasText: /解析/}).count(), 0);
  Object.assign(revision, { parsed_at: revision.acquired_at, parse_status: "SUCCEEDED", page_count: 10, chunk_count: 1 });
  const search = base + project + "/search?q=";
  await page.goto(search + "key");
  const card = page.locator(".result-card");
  await card.getByText("result 1").waitFor();
  await page.locator(".search-form button[type=submit]").click();
  await page.locator('[role=alert]').waitFor();
  assert.equal(await card.count(), 0);
  await page.locator('[role=alert] button').click();
  await card.getByText("result 3").waitFor();
  assert.equal(attempts, 3, "retry must perform a new request");

  await page.locator("nav .advanced-nav summary").click();
  await page.locator('nav a[href$="/indexes"]').click();
  const build = page.locator("button.btn-primary");
  for (const id of ["m1", "m2"]) {
    await page.selectOption("#index-model", id);
    const accepted = page.waitForResponse((res) => res.url().endsWith("/index-builds") && res.request().method() === "POST");
    await build.click();
    await accepted;
  }
  assert.deepEqual(models, [{ model: "local", model_id: "m1" }, { model: "local", model_id: "m2" }]);
  const switchIndex = page.locator("tbody tr").first().locator("button");
  await switchIndex.click();
  await page.getByText("モデル利用不可").waitFor();
  assert.deepEqual(activations, [{ expected_active_build_id: null }]);
  assert.equal(builds[0].is_active, false);
  await switchIndex.click();
  await page.locator("tbody tr").first().getByText("有効", { exact: true }).waitFor();
  assert.deepEqual(activations[1], { expected_active_build_id: "B4" });
  assert.ok(await page.locator("tbody tr").last().locator("button").isDisabled());
  assert.equal(builds[0].is_active, true);
  await page.goBack();
  await card.getByText("result 4").waitFor();

  for (const [kind, type, sourceLocator, expected] of [
    ["pptx", "presentationml.presentation", { slide: 7, shape_ids: ["2"] }, "スライド 7"],
    ["docx", "wordprocessingml.document", { section_path: ["住所"], paragraph: 8 }, "段落 8"],
    ["xlsx", "spreadsheetml.sheet", { sheet: "項目", range: "A2:F2" }, "項目 A2:F2"],
  ]) {
    locator = { kind, ...sourceLocator };
    revision.mime_type = "application/vnd.openxmlformats-officedocument." + type;
    await page.goto(search + "key");
    await card.locator("button").first().click();
    const link = page.locator(".drawer a");
    const url = new URL(await link.getAttribute("href"), base);
    assert.deepEqual(Object.fromEntries(url.searchParams), { revision: revision.id, evidence_id: "E" });
    await page.goto(url.href);
    await page.locator(".evidence-location", { hasText: expected }).waitFor();
    assert.equal(await page.locator("blockquote").innerText(), quote);
  }
  for (const code of ["revision_not_found", "revision_not_parsed", "index_unavailable", "coverage_partial", "ok"]) {
    await page.goto(search + code);
    await page.locator(".results-pane .empty", { hasText: code === "ok" ? "検索結果がありません" : "検索範囲全体" }).waitFor();
    assert.equal(await page.locator(".page-notice").count(), code === "ok" ? 0 : 1);
  }

  await page.goto(base + project + "/indexes");
  const second = page.locator("tbody tr", { hasText: "J2" });
  await second.getByText("200 / 210").waitFor();
  await second.getByRole("button", { name: "キャンセル" }).click();
  await second.getByText("取消済み").first().waitFor();
  await page.reload();
  await second.getByText("取消済み").first().waitFor();
  await page.getByText("Model offline").waitFor();
  assert.equal(await second.locator('a[href="/api/v1/jobs/J2"]').count(), 1);

  await page.goto(base + project + "/graph");
  const rebuild = page.getByRole("button", { name: "再構築", exact: true });
  await page.getByText("PostgreSQL のみ", { exact: true }).waitFor();
  assert.equal(await rebuild.count(), 0);
  assert.equal(await page.getByText("未消費イベント", { exact: false }).count(), 0);
  projection = "paused";
  await page.reload();
  await page.getByText("Neo4j 投影を一時停止中", { exact: true }).waitFor();
  await page.getByText("未消費イベント: 3").waitFor();
  assert.equal(await rebuild.count(), 0);
  projection = "live";
  await page.reload();
  await page.getByText("差分の反映が再開します", { exact: false }).waitFor();
  await rebuild.waitFor();
  await page.locator("svg.graph-canvas").waitFor();
  assert.equal(await page.locator('option[value="Custom"]').count(), 0);
  const slow = page.waitForResponse((res) => res.url().includes("subgraph?root=B"));
  await page.locator("button.tree-item", { hasText: "NodeB" }).click();
  await page.locator("button.tree-item", { hasText: "NodeC" }).click();
  await page.getByText("NodeParentOfC", { exact: false }).waitFor();
  holdB();
  await (await slow).finished();
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.equal(await page.locator("svg text").textContent(), "NodeC");
  assert.equal(await page.getByText("NodeParentOfB", { exact: false }).count(), 0);
  await page.locator("input.search-query").fill("zero");
  await page.locator("form button[type=submit]").click();
  await page.locator(".graph-layout .empty").waitFor();
  assert.equal(await page.locator("svg.graph-canvas").count(), 0);
  role = "VIEWER";
  await page.goto(base + project + "/indexes");
  await second.waitFor();
  assert.equal(await page.locator("#index-model, tbody button").count(), 0);
  await page.goto(base + project + "/ontology");
  await page.getByText("独自定義", { exact: false }).first().waitFor();
  assert.equal(await page.getByRole("button", { name: "公開" }).count(), 0);
  await page.getByText("定義のみ", { exact: true }).first().waitFor();
  assert.deepEqual(errors, []);
  console.log("Knowledge: publication, retries, Office locators, model selection, job outcome and graph races passed");
} finally {
  holdB();
  await browser.close();
}

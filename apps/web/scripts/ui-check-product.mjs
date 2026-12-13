// Production Web UI with controlled API responses. No real users, files or services.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { chromium } from "playwright-core";

const preview = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const page = await browser.newPage();
page.setDefaultTimeout(9500);
const project = "/projects/kb";
const doc = { id: "manual", project_id: "kb", title: "仕様:明細.xlsx", doc_type: "DETAILED_DESIGN" };
const href = project + "/documents/" + doc.id;
const now = "2026-12-13T00:00:00Z";
const mime = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const pdfId = "12345678-cccc-4a7f-ba05-3a8d6370b7ce";
const pdfBytes = await readFile(new URL("../../../tests/fixtures/walking_skeleton_100p.pdf", import.meta.url));
// Chromium can bypass Playwright routing for an <a download> navigation.
// Keep even those requests local; verify the bytes as well as the suggested name.
const fixture = createServer(async (req, res) => {
  if (req.url.startsWith("/api/")) {
    if (req.url.endsWith("/" + pdfId + "/content")) res.writeHead(200, { "content-type": "application/pdf" }).end(pdfBytes);
    else if (req.url.endsWith("/content")) res.writeHead(200, { "content-type": mime }).end(req.url);
    else res.writeHead(404).end();
    return;
  }
  try {
    const asset = await fetch(preview + req.url, { headers: { accept: req.headers.accept ?? "*/*" } });
    res.writeHead(asset.status, { "content-type": asset.headers.get("content-type") ?? "text/plain" });
    res.end(Buffer.from(await asset.arrayBuffer()));
  } catch {
    res.writeHead(502).end();
  }
});
await new Promise(resolve => fixture.listen(0, "127.0.0.1", resolve));
const base = "http://127.0.0.1:" + fixture.address().port;
const edition = (id, status) => ({ id, status, acquired_at: now, parsed_at: now, parse_status: "SUCCEEDED",
  source_revision: "版/1", file_size: 22, page_count: 1, chunk_count: 1, mime_type: mime, content_hash: "fixture" });
const old = edition("12345678-aaaa-4a7f-ba05-3a8d6370b7ce", "SUPERSEDED");
const current = edition("12345678-bbbb-4a7f-ba05-3a8d6370b7ce", "CURRENT");
const pdf = { ...edition(pdfId, "SUPERSEDED"), mime_type: "application/pdf", page_count: 100, file_size: pdfBytes.length };
const pending = { ...edition("87654321-abcd-4a7f-ba05-3a8d6370b7ce", "PENDING"),
  source_revision: "第二版", parsed_at: null, parse_status: "FAILED", chunk_count: 0 };
const coverage = { needs_review: true, units_total: 1, units_without_text: 0, uncached_formula_count: 0,
  skipped_hidden_sheets: 0, unmapped_ranges: 1,
  warnings: [{code: "REGION_TEXT_NOT_EXTRACTED", locator: {sheet: "明細", range: "A4:B7"}}] };
const job = { job_id: "parse", kind: "DOCUMENT_PARSE", status: "FAILED", created_at: now,
  document_id: doc.id, document_title: doc.title, revision_id: pending.id, progress: {}, errors: [],
  can_retry: true, next_action: "RETRY", unresolved: true };
const history = [];
let showPending = false, lineReads = 0, recovered = false;
const requests = [];
const errors = [];
const retrieved = (locator, id) => ({
  locator, evidence_id: id, chunk_id: id, document_id: id, revision_id: id + "1",
  quote: "規定本文", score: 1, text_match: true,
});
const word = retrieved({ kind: "docx", paragraph: 33, paragraph_end: 39, section_path: ["契約"] }, "word");
const slides = retrieved({ kind: "pptx", slide: 12, table: 2, row_start: 21, row_end: 35 }, "slides");
page.on("pageerror", (error) => errors.push(error.message));
try {
  await page.context().route("**/api/v1/**", async (route) => {
    const request = route.request();
    const url = new URL(request.url());
    const path = url.pathname.slice("/api/v1".length);
    const send = (json, status = 200) => route.fulfill({ json, status });
    if (path === "/auth/me") return send({ user_id: "test", display_name: "Test", memberships: [
      { project_id: "kb", project_code: "KB", project_name: "ナレッジ", role: "OWNER" },
    ] });
    if (path === "/documents/manual") return send({ ...doc, current_revision: current });
    if (path === "/documents/manual/revisions") return send({ items: showPending ? [current, pending, old] : [current, old, pdf] });
    if (path === project + "/documents") return send({items: [{...doc, parse_status: "SUCCEEDED",
      updated_at: now, page_count: 1, chunk_count: 1, coverage,
      pending_revision_id: pending.id, pending_source_revision: pending.source_revision,
      pending_parse_status: pending.parse_status }], has_more: false});
    if (path === project + "/jobs") {
      const scope = Object.fromEntries(url.searchParams);
      history.push(scope);
      const unresolved_count = recovered ? 0 : 1;
      if (scope.revision_id || scope.unresolved === "true") {
        return send({ items: recovered ? [] : [job], unresolved_count });
      }
      // The first 25 items contain only a bulk parent and past failures,
      // all since recovered. The actual outstanding job is on the next page.
      if (scope.cursor) return send({ items: recovered ? [] : [job], unresolved_count });
      const finished = lineReads > 0;
      return send({items: [
        {job_id: "batch", kind: "BULK_IMPORT", created_at: now, errors: [], status: finished ? "SUCCEEDED" : "RUNNING",
          progress: {phase: finished ? "DONE" : "PINNING", files_total: 2, files_done: finished ? 2 : 0},
          bulk_counts: { parsed: recovered ? 2 : finished ? 1 : 0, failed: finished && !recovered ? 1 : 0,
            processing: 0, skipped: 0, unprocessed: finished ? 0 : 2 }},
        ...Array.from({length: 24}, (_, i) => ({...job, job_id: "resolved" + i, retry_job_id: "new" + i,
          next_action: null, can_retry: false, unresolved: false, revision_id: "other" + i})),
      ], next_cursor: "next", unresolved_count});
    }
    if (path === "/jobs/batch/lines") {
      if (++lineReads === 1) return send({items: []});
      return send({items: [
        {line: 1, status: "QUEUED", effective_job_id: "done", effective_status: "SUCCEEDED"},
        {line: 2, status: "QUEUED", effective_job_id: "parse", effective_status: "FAILED"},
      ]});
    }
    if (path === "/jobs/parse:retry") {
      recovered = true;
      return send({job_id: "retried"}, 202);
    }
    if (path.endsWith("/tree")) return send({ nodes: [] });
    if (path.endsWith("/chunks")) return send({ items: [], has_more: false });
    if (path.endsWith("/content")) return route.continue();
    if (path === project + "/retrieval:query") {
      const body = request.postDataJSON();
      requests.push(body);
      const chunks = body.query === "位置" ? [word, slides] : [];
      return send({
        chunks, sources: [], stages: [], degraded: chunks.length ? [] : ["extraction_partial:1"],
        stats: { candidates: chunks.length, latency_ms: 1 },
      });
    }
    if (path === "/evidence/word") return send({ ...word, locator: { ...word.locator, paragraph_end: 40 } });
    if (path === "/evidence/slides") return send(slides);
    errors.push(request.method() + " " + path);
    return send({}, 404);
  });

  // A zero-hit search opened from the graph/explorer must still lead back to the fixed original.
  await page.goto(base + href + "/explorer?revision=" + old.id);
  await page.locator(".explorer-layout").waitFor();
  await page.locator('a[href*="/search?revision="]').click();
  await page.locator(".search-query").fill("未掲載");
  const submit = page.locator("form.search-form button[type=submit]");
  await submit.click();
  await page.locator(".page-notice", { hasText: "原本も確認" }).waitFor();
  const original = page.getByRole("link", { name: "この版の原本・抽出範囲を確認" });
  assert.equal(await original.getAttribute("href"), href + "?revision=" + old.id);
  assert.deepEqual(requests[0].document_ids, [doc.id]);
  assert.equal(requests[0].filters.revision_id, old.id);
  await page.getByLabel("検査", { exact: true }).check();
  await Promise.all([page.waitForResponse(res => res.url().endsWith("/retrieval:query")), submit.click()]);
  assert.equal(requests.length, 2, "Submitting with only the diagnostics setting changed must re-query");
  await original.click();
  await page.locator(".edition-summary").waitFor();
  const names = [];
  for (const revision of [current, old]) {
    const link = page.locator('.revision-row a[href$="/' + revision.id + '/content"]');
    const [file] = await Promise.all([page.waitForEvent("download"), link.click()]);
    assert.equal(file.suggestedFilename(), "仕様_明細_版_1_" + revision.id + ".xlsx");
    assert.equal(file.url(), base + "/api/v1/documents/manual/revisions/" + revision.id + "/content");
    assert.equal(await readFile(await file.path(), "utf8"), new URL(file.url()).pathname);
    names.push(file.suggestedFilename());
  }
  assert.notEqual(names[0], names[1], "Names must distinguish versions with the same prefix and label");
  assert.equal(await page.locator(".viewer-pane a").getAttribute("download"), names[1]);
  await page.goto(base + href + "?revision=" + pdf.id);
  await page.locator(".viewer-pane canvas").waitFor();
  const [saved] = await Promise.all([page.waitForEvent("download"), page.getByRole("link", {name: /原本を保存/}).click()]);
  assert.equal(saved.suggestedFilename(), "仕様_明細_版_1_" + pdf.id + ".pdf");
  assert.deepEqual(await readFile(await saved.path()), pdfBytes);
  assert.equal(await page.locator('.revision-row a[href$="/' + pdfId + '/content"]').getAttribute("download"), null);
  assert.equal(new URL(page.url()).searchParams.get("revision"), pdfId);

  await page.goto(base + project + "/search?q=位置");
  await page.locator(".result-meta", {hasText: "段落 33–39"}).waitFor();
  await page.locator(".result-meta", {hasText: "スライド 12 / 表 2 / 行 21–35"}).waitFor();
  await page.locator(".result-actions button").first().click();
  await page.locator(".search-drawer [role=alert]").waitFor();
  assert.equal(await page.locator(".search-drawer a").count(), 0, "A mismatched paragraph end must not be trusted");
  await page.keyboard.press("Escape");
  await page.locator(".result-actions button").last().click();
  await page.locator(".search-drawer .result-meta", {hasText: "表 2 / 行 21–35"}).waitFor();
  await page.locator(".search-drawer a").waitFor();

  showPending = true;
  await page.goto(base + project + "/documents#history");
  const log = page.locator(".task-log");
  await log.getByText("要確認（全ページ） · 1", {exact: true}).waitFor();
  await log.getByText("未処理 2").waitFor();
  await log.getByText("行別の結果").click();
  await log.getByText("行別の結果はまだありません。").waitFor();
  await log.locator(".batch-counts").getByText("失敗・取消 1").waitFor();
  await log.locator(".line-result").last().getByText("失敗").waitFor();
  assert.equal(await log.locator("article").count(), 25);
  const filter = log.getByLabel("未解決の処理のみ");
  await filter.check();
  await log.locator("article").getByText("parse", {exact: true}).waitFor();
  assert.equal(history.at(-1).unresolved, "true");
  assert.equal(await log.locator("article").count(), 1);

  await page.locator("select[name=status]").selectOption("FAILED");
  await Promise.all([page.waitForResponse(res => new URL(res.url()).searchParams.get("status") === "FAILED"),
    page.locator(".filters button[type=submit]").click()]);
  const row = page.locator("table.data tbody tr").first();
  await row.getByText("完了", {exact: true}).waitFor();
  await row.getByText("失敗", {exact: true}).waitFor();
  await row.locator("summary", {hasText: "本文未抽出の範囲 1"}).click();
  await row.getByText("本文未抽出の範囲 · 明細 / A4:B7").waitFor();
  await row.getByRole("link", {name: "保留版 · 第二版"}).click();
  const retry = page.locator(".revision-row").getByRole("button", {name: "この版の解析を再試行"});
  await retry.waitFor();
  assert.equal(history.at(-1).revision_id, pending.id);
  assert.equal(new URL(page.url()).searchParams.get("revision"), pending.id);
  await page.goto(base + project + "/documents?revision_id=" + pending.id + "#history");
  await log.getByText("要確認（対象版） · 1").waitFor();
  assert.equal(history.at(-1).revision_id, pending.id);
  await log.getByText("全ての版に戻る").click();
  await filter.check();
  await log.getByRole("button", {name: "この版の解析を再試行"}).click();
  await log.locator(".batch-counts").getByText("解析済み 2").waitFor();
  assert.equal(await log.getByText(/要確認（全ページ）/).count(), 0);
  assert.equal(await filter.isChecked(), false);
  assert.deepEqual(errors, []);
  console.log("Fixed editions, search, PDF and Office downloads, locators, coverage, live bulk, pending and cross-page recovery passed.");
} finally {
  fixture.close();
  await browser.close();
}

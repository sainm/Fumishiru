// Real production UI, synthetic responses only. No customer files or credentials.
import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { chromium } from "playwright-core";
const base = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const page = await browser.newPage();
page.setDefaultTimeout(6500);
const project = "/projects/demo";
const docs = project + "/documents";
const target = docs + "/d?revision=old&evidence_id=e";
const now = "2026-12-10T11:00:00Z";
const me = { display_name: "テスト利用者", user_id: "qa", memberships: [
  { project_id: "demo", project_code: "TEST", project_name: "顧客管理基盤・文書連携プロジェクト", role: "OWNER" },
] };
const rev = { id: "old", status: "CURRENT", parse_status: "SUCCEEDED", acquired_at: now,
  parsed_at: now, chunk_count: 2, page_count: 2,
  mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  file_size: 20, content_hash: "sample" };
const doc = { title: "顧客管理", id: "d", project_id: "demo", doc_type: "REQUIREMENT",
  current_revision_id: rev.id, current_revision: rev, parse_status: "SUCCEEDED", updated_at: now, chunk_count: 2, page_count: 2 };
const progress = { phase: "DONE", files_done: 1, files_total: 1, chunks_done: 2 };
const job = { job_id: "j", kind: "DOCUMENT_PARSE", created_at: now, status: "SUCCEEDED", progress, errors: [] };
const locator = { kind: "docx", section_path: ["章1"], paragraph: 1 };
const evidence = { document_id: "d", evidence_id: "e", revision_id: "old", quote: "確認対象", locator };
let signedIn = false;
let failList = false;
let retries = 0;
let registrations = 0;
let receipt = null;
const parses = [];
const errors = [];
page.on("pageerror", (error) => errors.push(error.message));
try {
  await page.route("**/api/v1/**", (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice("/api/v1".length);
    const send = (json, status = 200) => route.fulfill({ json, status });
    if (path === "/auth/me") return signedIn ? send(me) : send({}, 401);
    if (path === "/auth/config") return send({ oidc: { provider_label: "Test", start_url: "/oidc/start" } });
    if (path === "/auth/login") { signedIn = true; return send(me); }
    if (path === "/auth/logout") return send({ code: "AUTH_LOGOUT_UNAVAILABLE" }, 503);
    if (path === project + "/jobs") return send({ items: [
      { ...job, job_id: "failed", status: "FAILED", can_retry: !retries, document_id: "d", revision_id: "old",
        document_title: doc.title, retry_job_id: retries ? "replacement" : null },
      { ...job, job_id: "batch", kind: "BULK_IMPORT" },
      { ...job, job_id: "check", progress: { ...progress, coverage: { needs_review: true,
        units_total: 2, units_without_text: 1, uncached_formula_count: 0, skipped_hidden_sheets: 0,
        warnings: [{code: "TEXT_NOT_EXTRACTED", locator: { page: 2 }}] } } },
    ] });
    if (path === "/jobs/batch/lines") return send({ items: [{ line: 1, status: "QUEUED", child_status: "FAILED" }] });
    if (path === "/jobs/failed:retry") { retries++; return send({ ...job, job_id: "replacement" }, 202); }
    if (path === "/jobs/j") return send(job);
    if (path === docs + ":upload-url") return send({ upload_url: "/api/v1/upload", object_key: "file" });
    if (path === "/upload") return route.fulfill({ status: 204 });
    if (path === docs + "/remote/revisions") {
      if (url.searchParams.get("parse") !== "true") errors.push("missing atomic parse");
      if (!registrations++) { receipt = req.postData(); return send({}, 503); }
      if (receipt !== req.postData()) errors.push("changed registration during retry");
      return send({ revision: rev, job_id: "j" });
    }
    if (path === docs) {
      if (failList) return send({ code: "UNAVAILABLE" }, 503);
      const q = url.searchParams.get("q");
      return send({ items: q === "remote" ? [{...doc, id: "remote"}] : q ? [] : [doc], has_more: false });
    }
    if (path === "/documents/d") return send(doc);
    if (path === "/documents/d/revisions") return send({ items: [rev] });
    if (path === "/documents/d/revisions/old:parse") {
      parses.push(req.headers()["idempotency-key"]);
      return parses.length === 1 ? send({}, 503) : send({ job_id: "j" });
    }
    if (path === "/documents/d/tree" || path === "/documents/d/chunks") {
      if (url.searchParams.get("revision_id") !== "old") errors.push("edition not fixed");
      if (path.endsWith("/tree")) {
        const more = url.searchParams.get("cursor") === "more";
        return send({ nodes: Array.from({ length: more ? 1 : 100 }, (_, index) => {
          const n = more ? 101 : index + 1;
          return { id: "n" + n, name: "章" + n, kind: "Section", child_count: 0 };
        }), next_cursor: more ? null : "more", truncated: !more });
      }
      const n = url.searchParams.get("node_id")?.slice(1) ?? "1";
      return send({ items: [{ id: "c" + n, text: "章" + n + "の本文", token_count: 12,
        ordinal: 0, locator: { ...locator, section_path: ["章" + n] }, chunk_type: "paragraph" }], has_more: false });
    }
    if (path === project + "/retrieval:query") return send({ stats: { candidates: 1, returned: 1, latency_ms: 1 },
      stages: [], degraded: [], chunks: [{ ...evidence, chunk_id: "c1", score: 1, recall_sources: ["lexical"] }],
      sources: [{ ...doc, revision_id: "old" }] });
    if (path === "/evidence/e") return send(evidence);
    errors.push(req.method() + " " + path);
    return send({}, 404);
  });
  await page.goto(base + target);
  const sso = page.locator(".auth-card a");
  await sso.waitFor();
  assert.equal(new URL(await sso.getAttribute("href"), base).searchParams.get("return_to"), target);
  assert.equal(await page.inputValue("#login-id"), "");
  await page.fill("#login-id", "qa");
  await page.fill("#password", randomUUID());
  await page.locator(".auth-card button[type=submit]").click();
  await page.waitForURL(base + target);
  await page.locator(".evidence-location").waitFor();
  assert.equal(page.url(), base + target);
  await page.locator(".source-actions summary").click();
  await page.locator(".page-head button", { hasText: "再解析" }).click();
  await page.locator(".page-error button", { hasText: "この版の解析を再試行" }).click();
  await page.locator(".job-strip .badge-ok").waitFor();
  assert.equal(parses.length, 2);
  assert.ok(parses[0] && parses[0] === parses[1]);

  await page.locator(".page-head a[href*='/explorer']").click();
  await page.locator(".tree-item").nth(1).click();
  await page.locator(".chunk-text", { hasText: "章2の本文" }).waitFor();
  await page.locator(".more-nodes").click();
  await page.locator(".tree-item").nth(100).click();
  await page.locator(".chunk-text", { hasText: "章101の本文" }).waitFor();
  await page.goto(base + docs);
  await page.locator("a.row-title").waitFor();
  for (const lang of ["ja", "en", "zh-CN"]) {
    await page.selectOption(".topbar-lang", lang);
    for (const width of [375, 641, 768, 900, 1024, 1280]) {
      await page.setViewportSize({ width, height: 812 });
      assert.ok(await page.locator(".project-chip").isVisible());
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), lang + "/" + width);
    }
  }
  await page.selectOption(".topbar-lang", "ja");
  await page.locator(".filters input:not([name])").fill("未登録");
  await page.locator(".filters button").click();
  await page.getByText("条件に一致する文書はありません。").waitFor();
  await page.getByText("絞り込みを解除").click();
  await page.locator(".row-title").waitFor();
  failList = true;
  await page.reload();
  await page.locator("[role=alert]").waitFor();
  assert.equal(await page.locator(".empty").count(), 0);
  failList = false;
  await page.locator("[role=alert] button").click();
  await page.locator(".row-title").waitFor();
  await page.locator(".task-log button[aria-expanded]").first().click();
  await page.locator(".task-log .coverage-note summary").click();
  await page.locator(".task-log .coverage-note li", { hasText: "2" }).waitFor();
  await page.getByText("行別の結果").click();
  await page.locator(".task-log .row", { hasText: "#1" }).getByText("失敗").waitFor();
  await page.getByText("この版の解析を再試行").click();
  await page.locator(".task-log [role=status]", { hasText: "再試行受付済み" }).waitFor();
  assert.equal(retries, 1);
  await page.locator('input[type="file"]').setInputFiles({ name: "rev.docx", mimeType: rev.mime_type, buffer: Buffer.from("fixture") });
  await page.fill("#import-lookup", "remote");
  await page.press("#import-lookup", "Enter");
  await page.selectOption("#import-target", "remote");
  await page.locator('[role=dialog] button[type=submit]').click();
  await page.locator(".page-error [role=alert] button").click();
  await page.locator(".job-strip .badge-ok").waitFor();
  assert.equal(registrations, 2);
  assert.equal(parses.length, 2, "atomic registration must not request parsing twice");
  await page.setViewportSize({ width: 375, height: 812 });
  const search = base + project + "/search?q=test&revision=old";
  await page.goto(search);
  await page.locator(".result-actions button").click();
  await page.locator(".drawer a").waitFor();
  await page.keyboard.press("Shift+Tab");
  assert.ok(await page.locator(".drawer :focus").count());
  await page.locator(".drawer a").click();
  await page.getByText("検索結果に戻る").click();
  await page.locator(".result-actions :focus").waitFor();
  assert.equal(page.url(), search);
  await page.locator(".topbar-logout").click();
  await page.locator("[role=alert]", { hasText: "ログアウトを確認できません" }).waitFor();
  assert.equal(page.url(), search);
  assert.deepEqual(errors, []);
  console.log("UX: login return, idempotency, chapter scope, 18 viewport checks, job recovery, mobile evidence and failed sign-out passed");
} finally {
  await browser.close();
}

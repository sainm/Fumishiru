// Controlled Chromium tests. These assert the browser's contract, not extraction quality.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";
const base = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const page = await browser.newPage();
page.setDefaultTimeout(12000);
const project = "/projects/demo", docs = project + "/documents";
const now = "2026-12-10T11:00:00Z";
const mime = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const doc = { id: "d", title: "支払仕様", project_id: "demo", doc_type: "BASIC_DESIGN", business_domain: "支払" };
const coverage = { needs_review: true, units_total: 4, units_without_text: 0,
  skipped_hidden_sheets: 1, uncached_formula_count: 0, warnings: [{ code: "HIDDEN_SHEET_EXCLUDED", locator: {sheet: "補足"} }] };
function edition(id, status) {
  return { id, status, source_revision: id + "-label", parse_status: status === "PENDING" ? "RUNNING" : "SUCCEEDED",
    acquired_at: now, parsed_at: status === "PENDING" ? null : now, page_count: 1, chunk_count: 1,
    file_size: 123, content_hash: "fixture", mime_type: mime, coverage };
}
const revisions = [edition("old", "SUPERSEDED"), edition("current", "CURRENT"), edition("incoming", "PENDING"),
  ...Array.from({length: 27}, (_, i) => edition("v" + i, "SUPERSEDED"))];
const requests = [], switches = [], errors = [], queries = [], retries = [];
const progress = { files_total: 1, files_done: 1, chunks_done: 1, phase: "DONE" };
let grants = 0;
let role = "OWNER";
let sourceRead = 0;
let conflict = true;
const locator = {kind: "xlsx", sheet: "明細", range: "B2:C3", rows: [2, 3]};
const evidence = { document_id: "d", revision_id: "old", evidence_id: "E", locator,
  quote: "X01\t振込\nX02\t振替" };
page.on("pageerror", (e) => errors.push(e.message));
try {
  await page.route("**/api/v1/**", (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const path = url.pathname.slice("/api/v1".length);
    const send = (json, status = 200) => route.fulfill({json, status});
    if (path === "/auth/me") return send({user_id: "qa", display_name: "QA", memberships: [
      { project_id: "demo", project_code: "QA", project_name: "支払業務", role }]});
    if (path === docs && req.method() === "GET") {
      queries.push(Object.fromEntries(url.searchParams));
      return send({ items: [{ ...doc, parse_status: "SUCCEEDED", updated_at: now, page_count: 1,
        current_revision_id: "current", pending_revision_id: "incoming", pending_source_revision: "incoming-label",
        chunk_count: 1, coverage }], has_more: false });
    }
    if (path === project + "/jobs") return send({items: [
      {job_id: "bulk", kind: "BULK_IMPORT", status: "SUCCEEDED", created_at: now, progress, errors: [] },
    ]});
    if (path === "/jobs/bulk/lines") return send({items: [
      {line: 1, child_status: "FAILED", effective_status: "SUCCEEDED", status: "QUEUED",
        effective_job_id: "J2", effective_error: null, error: {code: "FIRST_ATTEMPT", message: "初回失敗の記録"}, attempt_count: 2, coverage},
      {line: 2, child_status: "FAILED", effective_status: retries.length ? "SUCCEEDED" : "FAILED",
        status: "QUEUED", child_job_id: "J0", retry_job_id: "J1", effective_job_id: retries.length ? "J4" : "J3",
        attempt_count: retries.length ? 4 : 3, can_retry: !retries.length, next_action: retries.length ? null : "RETRY"},
    ]});
    if (path === "/jobs/J3:retry") { retries.push(path); return send({job_id: "J4"}, 202); }
    if (path === docs + ":upload-url") return send({ upload_url: "/api/v1/unit", object_key: "source-" + (++grants) });
    if (path === "/unit") return route.fulfill({status: 204});
    if (path === docs + ":browser-import") {
      const items = req.postDataJSON().items;
      requests.push(items);
      // Deliberately return out of order. A missing receipt must not be
      // mistaken for a success or create a new object on retry.
      return send({items: items.filter((item) => requests.length !== 1 || item.title !== "file2")
        .map((item) => requests.length === 1 && item.title === "file1"
          ? {client_id: item.client_id, error: {status: 422, code: "BAD_TITLE", detail: "分類不明"}}
          : {client_id: item.client_id, document_id: item.target_document_id ?? "d" + item.title,
             revision_id: item.title, job_id: "J" + item.title}).reverse()});
    }
    if (path.startsWith("/jobs/J")) return send({job_id: path.split("/").pop(), status: "SUCCEEDED", progress, errors: []});
    if (path === "/documents/d") return send({...doc, current_revision: revisions.find((item) => item.status === "CURRENT")});
    if (path === "/documents/d/revisions") {
      if (sourceRead && ++sourceRead >= 3) {
        revisions[2] = edition("incoming", "CURRENT");
        revisions[0] = edition("old", "SUPERSEDED");
      }
      return send({items: revisions});
    }
    if (path === "/evidence/E") return send(evidence);
    if (path === "/evidence/EROW") return send({
      ...evidence, evidence_id: "EROW", quote: "X02\t振替",
      locator: {kind: "xlsx", sheet: "明細", range: "B3:C3", row: 3},
    });
    if (path === docs + "/d/revisions/old:activate") {
      switches.push(req.postDataJSON());
      if (conflict) {
        conflict = false;
        revisions[2] = edition("other", "PENDING");
        return send({code: "CONFLICT_REVISION_SUPERSEDED"}, 409);
      }
      revisions[1] = edition("current", "SUPERSEDED");
      revisions[0] = edition("old", "CURRENT");
      return send({items: revisions});
    }
    errors.push(req.method() + " " + path);
    return send({code:"unexpected"}, 404);
  });

  await page.goto(base + docs);
  await page.locator(".row-title").waitFor();
  await page.locator(".document-filters [name=doc_type]").selectOption("BASIC_DESIGN");
  await page.locator(".document-filters [name=status]").selectOption("SUCCEEDED");
  await page.locator(".document-filters [name=business_domain]").fill("支払");
  await page.locator(".document-filters button").click();
  await page.locator(".document-filters button[type=button]").waitFor();
  assert.deepEqual(queries.at(-1), { limit: "50", doc_type: "BASIC_DESIGN", status: "SUCCEEDED", business_domain: "支払" });
  await page.locator(".task-log button[aria-expanded]").first().click();
  await page.getByText("行別の結果").click();
  await page.locator(".line-result").first().locator(".badge-ok").waitFor();
  assert.equal(await page.locator(".line-result").first().getByText("初回失敗の記録").count(), 0);
  await page.locator(".line-result").last().locator("button").click();
  await page.locator(".line-result").last().getByText("J4").waitFor();
  assert.equal(retries.length, 1);

  const input = page.locator('input[type="file"]');
  const files = Array.from({length: 50}, (_, i) => ({name: "file" + i + ".xlsx", mimeType: mime, buffer: Buffer.from("row-" + i)}));
  await input.setInputFiles(files);
  const rows = page.locator(".batch-row");
  await rows.nth(49).waitFor();
  await page.selectOption("#batch-type", "BASIC_DESIGN");
  await page.fill("#batch-domain", "支払");
  await page.locator(".batch-apply").click();
  await rows.first().locator(".batch-target").selectOption("d");
  await rows.nth(5).locator(".batch-target").selectOption("d");
  const submit = page.locator(".batch-submit");
  assert.ok(await submit.isDisabled());
  assert.equal(grants, 0);
  assert.equal(await rows.locator('[role="alert"]').count(), 2);
  await rows.nth(5).locator(".batch-target").selectOption("");
  assert.ok(await submit.isDisabled(), "replacing pending content needs explicit confirmation");
  await rows.first().locator(".confirm-replace").check();
  await submit.click();
  await rows.nth(49).locator("a").waitFor({timeout: 30000});
  assert.equal(requests.length, 10);
  assert.ok(requests.every((group) => group.length === 5));
  assert.equal(requests[0][0].target_document_id, "d");
  assert.equal(requests[0][0].expected_current_revision_id, "current");
  assert.equal(requests[0][0].expected_pending_revision_id, "incoming");
  assert.equal(requests[0][1].expected_current_revision_id, undefined);
  assert.equal(requests[0][1].business_domain, "支払");
  assert.equal(await rows.locator("a").count(), 48);
  await rows.nth(1).getByText(/分類不明/).waitFor();
  await rows.nth(1).locator("input").first().fill("修正版");
  await submit.click();
  await submit.waitFor({state: "detached"});
  assert.equal(requests.at(-1).length, 2);
  assert.deepEqual(requests.at(-1)[1], requests[0][2]);
  assert.equal(requests.at(-1)[0].title, "修正版");
  assert.equal(grants, 51);
  await page.locator(".batch-refresh").click();
  await page.locator(".batch-refresh").waitFor({state: "detached"});
  assert.equal(await rows.locator(".badge-ok").count(), 50);
  await page.keyboard.press("Escape");
  await page.locator(".browser-batch").waitFor({state: "detached"});

  await page.goto(base + docs + "/d");
  const promote = page.locator(".revision-row").first().getByRole("button");
  await promote.click();
  const dialog = page.locator('[role="dialog"]');
  await dialog.getByText("incoming-label", {exact: false}).waitFor();
  assert.equal(switches.length, 0);
  assert.equal(await dialog.locator("[type=checkbox]").isChecked(), false);
  await dialog.locator(".btn-primary").click();
  await dialog.locator("[role=alert]").waitFor();
  assert.equal(switches.length, 1);
  await dialog.getByText("更新", {exact: true}).click();
  await page.locator(".revision-row").nth(2).getByText("other-label").waitFor();
  await promote.click();
  await dialog.locator("[type=checkbox]").check();
  await dialog.locator(".btn-danger").waitFor();
  await dialog.locator("[type=checkbox]").uncheck();
  await dialog.locator(".btn-primary").click();
  await page.locator(".revision-row").first().getByText("CURRENT", {exact:true}).waitFor();
  assert.deepEqual(switches, ["incoming", "other"].map((id) => ({
    expected_current_revision_id: "current", expected_pending_revision_id: id, pending_policy:"preserve",
  })));

  revisions[2] = edition("incoming", "PENDING");
  sourceRead = 1;
  await page.goto(base + docs + "/d?revision=incoming");
  await page.locator(".edition-summary").getByText("現行版", {exact:true}).waitFor();
  assert.ok(sourceRead >= 3, "detail must reload pending edition without requesting parse");
  role = "VIEWER";
  await page.setViewportSize({width:375, height:812});
  await page.goto(base + docs + "/d?revision=old&evidence_id=E");
  await page.locator(".range-preview tbody tr").nth(1).getByText("振替", {exact: true}).waitFor();
  assert.equal(await page.locator(".revision-row").count(), 30);
  assert.equal(await page.locator(".revision-row").first().isVisible(), false);
  await page.locator(".edition-summary").getByText("旧版").waitFor();
  await page.locator(".edition-summary .coverage-note summary").waitFor();
  const fragment = await page.locator(".range-preview").boundingBox();
  assert.ok(fragment.y < 812, "fixed range must precede history and metadata on mobile");
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await page.goto(base + docs + "/d?revision=old&evidence_id=EROW");
  const single = page.locator(".range-preview tbody tr");
  await single.getByText("振替", {exact: true}).waitFor();
  assert.equal(await single.count(), 1);
  assert.equal(await single.locator('th[scope="row"]').innerText(), "3");
  assert.deepEqual(errors, []);
  console.log("Daily UX: filters, effective retries, 50 files, packet boundaries, replay, CAS, edition follow and 375px historical Office source passed");
} finally { await browser.close(); }

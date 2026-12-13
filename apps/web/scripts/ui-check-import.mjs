// Offline browser regression. All application requests are fulfilled locally.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const base = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const page = await browser.newPage({ viewport: { width: 607, height: 740 } });
page.setDefaultTimeout(6000);
const project = "/projects/demo";
const documents = project + "/documents";
const doc = { id: "doc1", title: "住所変更", doc_type: "REQUIREMENT", business_domain: "契約" };
const detail = "/documents/" + doc.id;
const now = "2026-12-10T10:00:00Z";
const mimeType = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
const fixture = { name: "住所変更.docx", mimeType, buffer: Buffer.from("mock upload") };
const revisions = [];
const registrations = [];
const parses = [];
const errors = [];
let uploads = 0;
let role = "OWNER";
const revision = (id, status, parse_status) => ({
  id, status, parse_status, acquired_at: now, parsed_at: status === "PENDING" ? null : now, file_size: 11, page_count: 1, chunk_count: 1,
  mime_type: mimeType, content_hash: "test", source_revision: id,
});
page.on("pageerror", (error) => errors.push(error.message));

try {
  await page.route("**/api/v1/**", (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname.slice("/api/v1".length);
    const send = (json) => route.fulfill({ json });
    const current = revisions.find((item) => item.status === "CURRENT");
    if (path === "/auth/me") {
      return send({ display_name: "QA", user_id: "qa",
        memberships: [
          { project_id: "another", project_code: "A", project_name: "A", role: "ARCHITECT" },
          { project_id: "demo", project_code: "QA", project_name: "KB", role },
        ] });
    }
    if (path === project + "/jobs") return send({ items: parses.length === 2 ? [{
      document_id: doc.id, revision_id: "new", job_id: "job2", status: "FAILED",
      can_retry: true, next_action: "RETRY", kind: "DOCUMENT_PARSE", created_at: now, errors: [],
      progress: { phase: "FAILED", files_total: 1, files_done: 0, chunks_done: 0 },
    }] : [] });
    if (path === "/jobs/job2:retry" && req.method() === "POST") {
      parses.push(path);
      return send({job_id:"job3"});
    }
    if (path.endsWith("/members")) {
      return send({ members: [{ user_id: "u", display_name: path, role: "DEVELOPER", is_active: true }] });
    }
    if (path === documents && req.method() === "GET") {
      return send({ items: current ? [{ ...doc, current_revision_id: current.id, page_count: 1,
        chunk_count: 1, updated_at: now, parse_status: current.parse_status }] : [], has_more: false });
    }
    if (path === documents + ":upload-url") {
      uploads++;
      return send({ upload_url: "/api/v1/upload", object_key: "object-" + uploads });
    }
    if (path === "/upload" && req.method() === "PUT") return route.fulfill({ status: 204 });
    if (path === documents && req.method() === "POST") {
      registrations.push(req.postDataJSON());
      revisions.push(revision("old", "CURRENT", "SUCCEEDED"));
      return send({ document: { ...doc, current_revision: revisions[0] } });
    }
    if (path === project + detail + "/revisions" && req.method() === "POST") {
      registrations.push(req.postDataJSON());
      revisions.unshift(revision("new", "PENDING", "NOT_PARSED"));
      return send({ revision: revisions[0] });
    }
    if (path.endsWith(":parse") && req.method() === "POST") {
      parses.push(path);
      return send({ job_id: "job" + parses.length });
    }
    if (path.startsWith("/jobs/")) {
      if (parses.length === 2) revisions[0].parse_status = "FAILED";
      if (parses.length === 3) {
        revisions[0] = revision("new", "CURRENT", "SUCCEEDED");
        revisions[1] = revision("old", "SUPERSEDED", "SUCCEEDED");
      }
      return send({ job_id: path.split("/").at(-1), status: parses.length === 2 ? "FAILED" : "SUCCEEDED",
        errors: [], progress: { phase: "DONE", files_total: 1, files_done: 1, chunks_done: 1 } });
    }
    if (path === detail) return send({ ...doc, project_id: "demo", current_revision: current });
    if (path === detail + "/revisions") return send({ items: revisions });
    errors.push(req.method() + " " + path);
    return route.fulfill({ status: 500, json: { code: "UNEXPECTED_ROUTE" } });
  });

  await page.goto(base + documents);
  const input = page.locator('input[type="file"]');
  const confirm = page.locator('[role="dialog"] button[type="submit"]');
  await input.waitFor({ state: "attached" });
  assert.deepEqual(await page.locator("nav a").evaluateAll((links) => links.map((link) => link.pathname)),
    ["/", documents, project + "/search", project + "/indexes", project + "/graph"]);
  await page.selectOption(".topbar-lang", "zh-CN");
  await page.locator('html[lang="zh-CN"]').waitFor();
  await page.selectOption(".topbar-lang", "ja");
  await page.locator(".dropzone").evaluate((zone) => {
    const files = new DataTransfer();
    files.items.add(new File(["one"], "one.pdf"));
    files.items.add(new File(["two"], "two.pdf"));
    zone.dispatchEvent(new DragEvent("drop", { dataTransfer: files, bubbles: true }));
  });
  await page.locator(".batch-row").nth(1).waitFor();
  assert.equal(uploads, 0);
  assert.ok(await page.locator(".batch-submit").isDisabled());
  await page.keyboard.press("Escape");
  await page.locator(".browser-batch").waitFor({state: "detached"});
  await input.setInputFiles(fixture);
  assert.ok(await confirm.isDisabled(), "classification is required");
  await page.keyboard.press("Escape");
  await confirm.waitFor({ state: "detached" });
  assert.equal(uploads, 0, "closing the dialog must not upload anything");
  await input.setInputFiles(fixture);
  await page.selectOption("#import-doc-type", "REQUIREMENT");
  await page.fill("#import-domain", "契約");
  await page.fill("#import-source", "R1");
  assert.equal(uploads, 0);
  await confirm.click();
  await page.locator("a.row-title").waitFor();
  assert.deepEqual(registrations[0], {
    title: doc.title, doc_type: doc.doc_type, business_domain: doc.business_domain,
    source_revision: "R1", mime_type: mimeType, object_key: "object-1",
  });

  await input.setInputFiles({ ...fixture, name: "修正.docx" });
  await page.selectOption("#import-target", doc.id);
  assert.equal(await page.locator("#import-doc-type").count(), 0);
  await page.fill("#import-source", "R2");
  await confirm.click();
  await page.locator(".job-strip .badge-danger").waitFor();
  assert.equal(uploads, 2);
  assert.deepEqual(registrations[1], { ...registrations[0], source_revision: "R2", object_key: "object-2",
    expected_current_revision_id: "old", expected_pending_revision_id: null });
  const oldParse = detail + "/revisions/old:parse";
  const newParse = detail + "/revisions/new:parse";
  assert.deepEqual(parses, [oldParse, newParse]);
  await page.locator('a[href$="?revision=new"]').click();
  const pending = page.locator(".revision-row", { hasText: "PENDING" });
  await pending.waitFor();
  assert.equal(await pending.locator('a[href*="/search"]').count(), 0);
  assert.equal(await pending.locator("button").count(), 1);
  await page.locator(".revision-row", { hasText: "CURRENT" }).getByText("old", { exact: true }).first().waitFor();
  await pending.getByRole("button", { name: "この版の解析を再試行" }).click();
  await page.locator(".revision-row", { hasText: "CURRENT" }).locator('a[href*="/search?revision=new&document="]').waitFor();
  assert.deepEqual(parses, [oldParse, newParse, "/jobs/job2:retry"]);
  await page.locator('a[href="/users?project=demo"]').click();
  await page.locator("tbody tr", { hasText: "/projects/demo/members" }).waitFor();
  assert.ok(await page.locator("tbody select").isEnabled());
  await page.locator(".page-head select").selectOption("another");
  await page.locator("tbody tr", { hasText: "/projects/another/members" }).waitFor();
  assert.ok(await page.locator("tbody select").isDisabled());
  role = "VIEWER";
  await page.goto(base + documents);
  await page.locator("a.row-title").waitFor();
  assert.equal(await input.count(), 0, "viewer should not be offered upload controls");
  assert.deepEqual(errors, []);
  console.log("KB navigation, import metadata, pending revision failure/retry and viewer scope passed");
} finally {
  await browser.close();
}

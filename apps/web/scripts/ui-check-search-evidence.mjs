// UI regression with two document revisions and a controlled API response.
import assert from "node:assert/strict";
import { chromium } from "playwright-core";

const base = process.env.WEB_BASE ?? "http://127.0.0.1:15173";
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const pid = "22222222-2222-4222-8222-222222222222";
const did = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
const oldId = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const latestId = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
const oldContent = "/api/v1/documents/" + did + "/revisions/" + oldId + "/content";
const contentRequests = [];
const retrievalRequests = [];
const calls = [];
const page = await browser.newPage();
const now = "2026-12-09T00:00:00Z";
const revision = (id, status) => ({
  id, status, source_revision: status, acquired_at: now, page_count: 1,
  mime_type: "application/pdf", file_size: 12, content_hash: "abc", chunk_count: 1,
  parse_status: "PARSED",
});
const latest = revision(latestId, "CURRENT");
const old = revision(oldId, "SUPERSEDED");
const quote = (id) => id === oldId ? "旧版の根拠" : "新版の根拠";
const locator = { kind: "pdf", page: 1 };

try {
  await page.route("**/api/v1/**", async (route) => {
    const request = route.request();
    const pathname = new URL(request.url()).pathname;
    calls.push(pathname);
    const send = (json) => route.fulfill({ json });
    if (pathname === "/api/v1/auth/me") {
      return send({
        display_name: "Test", user_id: "tester",
        memberships: [{ project_id: pid, project_code: "TEST", project_name: "Test", role: "OWNER" }],
      });
    }
    if (pathname === "/api/v1/projects/" + pid + "/retrieval:query") {
      const body = request.postDataJSON();
      retrievalRequests.push(body);
      const rid = body.filters?.revision_id ?? latestId;
      return send({
        retrieval_id: rid, query: body.query, selected_strategy: "GLOBAL",
        strategy_reason: "fixture", degraded: [],
        chunks: [{ chunk_id: rid, document_id: did, revision_id: rid, quote: quote(rid), locator,
          score: 0.25, recall_sources: ["lexical"], evidence_id: rid }],
        sources: [{ id: did, revision_id: rid, title: "Design", doc_type: "DETAILED_DESIGN" }],
        context: { text: "", tokens: 0, dropped: 0 },
        stages: [{ seq: 1, stage: "lexical", candidates: 1, kept: 1, latency_ms: 0 }],
        stats: { candidates: 1, returned: 1, context_tokens: 0, latency_ms: 1 },
      });
    }
    if (pathname.startsWith("/api/v1/evidence/")) {
      const rid = pathname.split("/").at(-1);
      return send({ evidence_id: rid, revision_id: rid, document_id: did, locator, quote: quote(rid),
        context_before: "", context_after: "", quote_hash: "hash", confidence: 1, resolution: "EXACT" });
    }
    if (pathname === "/api/v1/documents/" + did) {
      return send({ id: did, project_id: pid, current_revision: latest, title: "Design",
        acl_groups: [], created_at: now, updated_at: now, doc_type: "DETAILED_DESIGN" });
    }
    if (pathname === "/api/v1/documents/" + did + "/revisions") {
      return send({ items: [latest, old] });
    }
    if (pathname.endsWith("/content")) {
      contentRequests.push(pathname);
      return route.fulfill({ path: new URL("../../../tests/fixtures/walking_skeleton_100p.pdf", import.meta.url).pathname,
        contentType: "application/pdf" });
    }
    return route.fulfill({ status: 500, json: { code: "UNEXPECTED_TEST_ROUTE", detail: pathname } });
  });

  // Rebranding preserves the user's existing locale and uses the new preference key.
  await page.addInitScript(() => localStorage.setItem("systivra.lang", "en"));
  const search = base + "/projects/" + pid + "/search";
  await page.goto(search + "?q=condition&revision=" + latestId);
  await page.locator(".result-card", { hasText: quote(latestId) }).waitFor();
  assert.equal(await page.title(), "Fumishiru");
  assert.equal(await page.locator(".brand-name").textContent(), "Fumishiru");
  assert.equal(await page.evaluate(() => localStorage.getItem("fumishiru.lang")), "en");

  // Update the search revision on an already-mounted SearchPage.
  await page.evaluate((url) => {
    window.history.pushState({ idx: 1 }, "", url);
    window.dispatchEvent(new PopStateEvent("popstate"));
  }, search + "?q=condition&revision=" + oldId);
  await page.locator(".result-card", { hasText: quote(oldId) }).waitFor();

  // Editing the query must retain the scoped revision.
  await page.locator("input.search-query").fill("changed condition");
  await page.locator("form.search-form button[type=submit]").click();
  await page.waitForFunction(() => new URL(window.location.href).searchParams.get("q") === "changed condition");
  assert.equal(new URL(page.url()).searchParams.get("revision"), oldId);
  await page.locator(".result-card button").first().click();
  const link = page.locator(".search-drawer a");
  await link.waitFor();
  const citation = new URL(await link.getAttribute("href"), base);
  assert.deepEqual(Object.fromEntries(citation.searchParams), { revision: oldId, evidence_id: oldId });
  const oldPdf = page.waitForRequest((request) => new URL(request.url()).pathname === oldContent);
  await link.click();
  await oldPdf;
  assert.ok(contentRequests.every((path) => path === oldContent));

  await page.goto(base + "/projects/" + pid + "/documents/" + did + "?revision=not-found");
  await page.locator(".revision-row").first().waitFor();
  assert.deepEqual(contentRequests, [oldContent], "A missing requested revision must not open latest");
  assert.deepEqual(retrievalRequests.map((body) => body.filters?.revision_id), [latestId, oldId, oldId]);
  assert.ok(!calls.some((path) => path.endsWith("/knowledge/search")));
  console.log("historical evidence UI preserved search scope and exact PDF revision");
} finally {
  await browser.close();
}

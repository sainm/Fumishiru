#!/usr/bin/env python3
"""Loopback-only PG16 + API + worker check for parsed source and publication."""
import argparse
import hashlib
import io
import os
from pathlib import Path
import runpy
import secrets
import time
import urllib.parse
import zipfile

helpers = runpy.run_path(str(Path(__file__).with_name("knowledge-release-smoke.py")))
PPTX = "application/vnd.openxmlformats-officedocument.presentationml.presentation"
XLSM = "application/vnd.ms-excel.sheet.macroEnabled.12"
REL = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"


def office(parts):
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("[Content_Types].xml", '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>')
        for name, body in parts.items():
            z.writestr(name, body)
    return buf.getvalue()


def slides(*pages):
    ids = range(1, len(pages) + 1)
    entries = "".join(f'<p:sldId id="{255+n}" r:id="rId{n}"/>' for n in ids)
    links = "".join(f'<Relationship Id="rId{n}" Type="slide" Target="slides/slide{n}.xml"/>' for n in ids)
    parts = {
        "ppt/presentation.xml": f'<p:presentation xmlns:p="urn:p" xmlns:r="{REL}"><p:sldIdLst>{entries}</p:sldIdLst></p:presentation>',
        "ppt/_rels/presentation.xml.rels": f'<Relationships>{links}</Relationships>',
    }
    for n, body in enumerate(pages, 1):
        parts[f"ppt/slides/slide{n}.xml"] = (
            f'<p:sld xmlns:p="urn:p" xmlns:a="urn:a"><p:cSld><p:spTree>{body}</p:spTree></p:cSld></p:sld>')
    return office(parts)


def workbook():
    return office({
        "xl/workbook.xml": f'<workbook xmlns:r="{REL}"><sheets><sheet name="画面一覧" sheetId="1" r:id="rId1"/></sheets></workbook>',
        "xl/_rels/workbook.xml.rels": '<Relationships><Relationship Id="rId1" Type="worksheet" Target="worksheets/sheet1.xml"/></Relationships>',
        "xl/worksheets/sheet1.xml": """<worksheet><sheetData>
            <row r="1"><c r="A1" t="str"><v>画面ID</v></c><c r="B1" t="str"><v>ABC001</v></c></row>
            <row r="5"><c r="A5" t="str"><v>項目</v></c><c r="B5" t="str"><v>桁数</v></c></row>
            <row r="6"><c r="A6" t="str"><v>住所</v></c><c r="B6"><v>25</v></c></row>
            <row r="9"><c r="C9"><f>SUM(B6:B6)</f></c></row>
            </sheetData></worksheet>""",
    })


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    parser.add_argument("--compose", action="store_true", help="only in an isolated CI Compose project")
    args = parser.parse_args()
    base = args.base
    origin = urllib.parse.urlsplit(base)
    local = {"127.0.0.1", "localhost", "::1"}
    if origin.scheme != "http" or origin.hostname not in local:
        parser.error("Use only a disposable loopback API")
    if args.compose:
        if os.getenv("FUMISHIRU_DISPOSABLE_COMPOSE") != "1":
            parser.error("--compose requires an explicitly marked disposable Compose project")
        seed = ["docker", "compose", "exec", "-T", "db", "psql", "-U", "postgres", "-d", "systivra"]
    else:
        if (os.getenv("PGHOST") not in local or not os.getenv("PGDATABASE", "").startswith("fumi_smoke")
                or os.getenv("PGHOSTADDR") or os.getenv("PGSERVICE")):
            parser.error("Use only a disposable local API/PG16 instance")
        seed = ["psql"]
    password = secrets.token_urlsafe(36)
    login = helpers["seed"](seed, password)
    client = helpers["Client"](base)
    call = client.call
    pid = call("POST", "/api/v1/auth/login", {
        "login_id": login, "password": password})["memberships"][0]["project_id"]
    project = f"/api/v1/projects/{pid}"
    docs = project + "/documents"

    def ingest(name, mime, data, did=None):
        grant = call("POST", docs + ":upload-url", {
            "filename": name, "mime_type": mime, "size_bytes": len(data)})
        call("PUT", grant["upload_url"], data, headers={"Content-Type": "application/octet-stream"}, raw=True)
        metadata = {"object_key": grant["object_key"], "title": name, "doc_type": "BASIC_DESIGN",
                    "source_revision": "v2" if did else "v1", "mime_type": mime}
        registration = docs
        if did:
            registration += f"/{did}/revisions"
            observed = call("GET", f"/api/v1/documents/{did}/revisions")["items"]
            metadata.update(expected_current_revision_id=next(x["id"] for x in observed if x["status"] == "CURRENT"),
                            expected_pending_revision_id=next((x["id"] for x in observed if x["status"] == "PENDING"), None))
        receipt = call("POST", registration + "?parse=true", metadata)
        for _ in range(360):
            job = call("GET", f"/api/v1/jobs/{receipt['job_id']}")
            if job["status"] not in {"QUEUED", "RUNNING", "PENDING"}:
                return receipt, job
            time.sleep(.25)
        raise RuntimeError("document parse timeout")

    def search(word):
        return call("POST", project + "/knowledge/search", {"query": word, "mode": "lexical"})["results"]

    shape = '<p:sp><p:nvSpPr><p:cNvPr id="3"/></p:nvSpPr><p:txBody><a:p><a:r><a:t>oldreceipt</a:t></a:r></a:p></p:txBody></p:sp>'
    blank = '<p:graphicFrame><a:tbl><a:tr><a:tc><a:t>　</a:t></a:tc><a:tc/></a:tr></a:tbl></p:graphicFrame>'
    original = slides(shape, blank)
    created, job = ingest("申請.pptx", PPTX, original)
    assert job["status"] == "SUCCEEDED", job
    assert job["progress"]["coverage"]["warnings"] == [{"code": "TEXT_NOT_EXTRACTED", "locator": {"slide": 2}}], job
    document = created["document"]["id"]
    path = f"/api/v1/documents/{document}"
    before = call("GET", path)["current_revision"]
    assert before["content_hash"] == "sha256:" + hashlib.sha256(original).hexdigest()
    # The public tree API returns children of the implicit DOCUMENT root.
    sections = call("GET", path + "/tree")["nodes"]
    section = next(node["id"] for node in sections if node["locator"].get("slide") == 1)
    children = call("GET", path + "/tree?parent=" + section)["nodes"]
    paragraph = next(node["id"] for node in children if node["locator"].get("shape_id") == "3")
    for node in [section, paragraph]:
        chunks = call("GET", path + "/chunks?node_id=" + node)["items"]
        assert len(chunks) == 1 and chunks[0]["locator"]["slide"] == 1, chunks
    _, failed = ingest("申請.pptx", PPTX, slides(blank), document)
    assert failed["status"] == "FAILED" and failed["errors"][0]["code"] == "NO_SEARCHABLE_TEXT", failed
    assert call("GET", path)["current_revision"]["id"] == before["id"]
    hit = search("oldreceipt")[0]
    assert hit["revision"]["id"] == before["id"]
    source = call("GET", "/api/v1/evidence/" + hit["evidence_id"])
    assert source["quote"] == "oldreceipt" and source["quote_hash"] == "sha256:" + hashlib.sha256(b"oldreceipt").hexdigest()

    _, job = ingest("画面.xlsm", XLSM, workbook())
    assert job["status"] == "SUCCEEDED", job
    coverage = job["progress"]["coverage"]
    assert coverage["needs_review"] and coverage["unmapped_ranges"] == 1, coverage
    assert {"code": "REGION_TEXT_NOT_EXTRACTED", "locator": {"sheet": "画面一覧", "range": "C9:C9"}} in coverage["warnings"]
    hit = search("ABC001")[0]
    assert hit["quote"] == "画面ID\tABC001" and hit["locator"]["range"] == "A1:B1", hit
    assert call("GET", "/api/v1/chunks/" + hit["chunk_id"])["parse_run"]["parser"] == "xlsx-native"
    assert search("住所")[0]["locator"]["range"] == "A6:B6"
    print("PASS: PPTX empty/partial, current revision, hierarchy, original SHA, XLSM ranges, source and provenance")


if __name__ == "__main__":
    main()

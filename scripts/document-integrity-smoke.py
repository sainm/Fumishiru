#!/usr/bin/env python3
"""Loopback-only PG16, API and worker: verify the actual ingestion receipts."""
import argparse
import io
import json
import os
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import runpy
import secrets
import time
import urllib.parse
import uuid
import zipfile

helpers = runpy.run_path(str(Path(__file__).with_name("knowledge-release-smoke.py")))
PDF = "application/pdf"
XLSX = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"


def mixed_pdf():
    # A page without text is not necessarily a scan.
    base = helpers["pdf"]("Searchable first page")
    prefix = base.split(b"xref\n", 1)[0].replace(b"/Kids [3 0 R] /Count 1", b"/Kids [3 0 R 6 0 R] /Count 2")
    prefix += (b"6 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 100] "
               b"/Resources << >> /Contents 7 0 R >>\nendobj\n"
               b"7 0 obj\n<< /Length 4 >>\nstream\nq Q\nendstream\nendobj\n")
    offsets = [prefix.index(f"{i} 0 obj".encode()) for i in range(1, 8)]
    return (prefix + b"xref\n0 8\n0000000000 65535 f \n"
            + b"".join(f"{offset:010d} 00000 n \n".encode() for offset in offsets)
            + f"trailer\n<< /Size 8 /Root 1 0 R >>\nstartxref\n{len(prefix)}\n%%EOF\n".encode())


def workbook():
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as z:
        z.writestr("[Content_Types].xml", '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"/>')
        z.writestr("xl/workbook.xml", '''<workbook xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
            <sheets><sheet name="受付" sheetId="1" r:id="rId1"/></sheets></workbook>''')
        z.writestr("xl/_rels/workbook.xml.rels", '''<Relationships>
            <Relationship Id="rId1" Type="worksheet" Target="worksheets/sheet1.xml"/>
            <Relationship Id="rId2" Type="styles" Target="styles.xml"/></Relationships>''')
        z.writestr("xl/styles.xml", '''<styleSheet><cellXfs count="3">
            <xf numFmtId="0"/><xf numFmtId="20"/><xf numFmtId="46"/></cellXfs></styleSheet>''')
        z.writestr("xl/worksheets/sheet1.xml", '''<worksheet><sheetData>
            <row r="1"><c r="A1" t="str"><v>項目</v></c><c r="B1" t="str"><v>値</v></c></row>
            <row r="2"><c r="A2" t="str"><v>時刻</v></c><c r="B2" s="1"><v>0.5</v></c></row>
            <row r="3"><c r="A3" t="str"><v>経過</v></c><c r="B3" s="2"><v>1.5</v></c></row>
            <row r="4"><c r="A4" t="str"><v>合計</v></c><c r="B4"><f>SUM(B2:B3)</f></c></row>
            </sheetData></worksheet>''')
    return buf.getvalue()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--base", required=True)
    base = parser.parse_args().base
    origin = urllib.parse.urlsplit(base)
    local = {"127.0.0.1", "localhost", "::1"}
    if (origin.scheme != "http" or origin.hostname not in local or os.getenv("PGHOST") not in local
            or not os.getenv("PGDATABASE", "").startswith("fumi_smoke")):
        parser.error("Use local disposable API and PostgreSQL only")
    root = Path(os.environ["FUMISHIRU_DATA_DIR"]).resolve(strict=True)

    def account():
        password = secrets.token_urlsafe(36)
        login = helpers["seed"](["psql"], password)
        client = helpers["Client"](base)
        project = client.call("POST", "/api/v1/auth/login", {
            "login_id": login, "password": password})["memberships"][0]["project_id"]
        return client, uuid.UUID(project)

    c, pid = account()
    docs = f"/api/v1/projects/{pid}/documents"

    def wait(jid, expected="SUCCEEDED"):
        for _ in range(450):
            job = c.call("GET", f"/api/v1/jobs/{jid}")
            if job["status"] == expected:
                return job["progress"]
            assert job["status"] in {"PENDING", "QUEUED", "RUNNING"}, job
            time.sleep(0.2)
        raise RuntimeError(f"timeout {jid}")

    def request(client, path, data, filename, mime):
        grant = client.call("POST", path + ":upload-url", {
            "filename": filename, "size_bytes": len(data), "mime_type": mime})
        client.call("PUT", grant["upload_url"], data, headers={"Content-Type": "application/octet-stream"}, raw=True)
        return {"object_key": grant["object_key"], "doc_type": "BASIC_DESIGN", "title": filename,
                "mime_type": mime, "source_revision": "A"}

    def register(body):
        try:
            return c.call("POST", docs, body, status=201)
        except RuntimeError as error:
            if ": 409:" not in str(error):
                raise
            return None

    contents = mixed_pdf()
    copies = [request(c, docs, contents, "mixed.pdf", PDF) for _ in range(2)]
    with ThreadPoolExecutor(max_workers=2) as pool:
        winners = [r for r in pool.map(register, copies) if r]
    assert len(winners) == 1
    other, other_pid = account()
    other_docs = f"/api/v1/projects/{other_pid}/documents"
    other.call("POST", other_docs, request(other, other_docs, contents, "other.pdf", PDF), status=201)
    pdf_job = c.call("POST", winners[0]["next"]["parse"], b"")
    receipt = wait(pdf_job["job_id"])["coverage"]
    assert receipt["units_total"] == 2 and receipt["units_without_text"] == 1, receipt
    assert receipt["warnings"] == [{"code": "TEXT_NOT_EXTRACTED", "locator": {"page": 2}}], receipt
    book = register(request(c, docs, workbook(), "work.xlsx", XLSX))
    book_job = c.call("POST", book["next"]["parse"], b"")
    receipt = wait(book_job["job_id"])["coverage"]
    assert receipt["uncached_formula_count"] == 1 and receipt["needs_review"], receipt
    assert receipt["warnings"][0]["locator"] == {"sheet": "受付", "cell": "B4"}, receipt
    chunks = c.call("GET", f"/api/v1/documents/{book['document']['id']}/chunks")["items"]
    text = " ".join(row["text"] for row in chunks)
    assert "12:00:00" in text and "36:00:00" in text and "1899-" not in text, text

    def batch(name, version, content):
        folder = root / "imports" / str(pid) / name
        folder.mkdir(parents=True)
        manifest = folder / "manifest.jsonl"
        (folder / "manual.pdf").write_bytes(content)
        manifest.write_text(json.dumps({"source_id": "Manual", "source_revision": version,
                                        "path": "manual.pdf", "doc_type": "BASIC_DESIGN"}) + "\n")
        return c.call("POST", docs + ":bulk-import", {
            "manifest_url": manifest.relative_to(root).as_posix(), "mode": "INCREMENTAL"}, status=202)["job_id"]

    data = helpers["pdf"]("Manual for customer approvals")
    wait(batch("a", "v1", data))
    assert wait(batch("b", "v2", data))["skipped_duplicate"] == 1
    assert wait(batch("c", "v2", helpers["pdf"]("Changed manual")), "FAILED")["files_failed"] == 1
    print("PASS: parallel uploads, project isolation, mixed PDF and Excel coverage, immutable SKIP alias")


if __name__ == "__main__":
    main()

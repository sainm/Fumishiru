"""Isolated restore check: exercise Japanese document ingestion and exact fixed-version retrieval."""
import hashlib
import io
import runpy
import sys
import time
import uuid
import zipfile
from pathlib import Path
from urllib.parse import urlsplit


def docx(word):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("[Content_Types].xml",
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
            '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>')
        archive.writestr("_rels/.rels",
            '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">'
            '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>')
        archive.writestr("word/document.xml",
            '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">'
            f'<w:body><w:p><w:r><w:t>{word} を確認する。</w:t></w:r></w:p></w:body></w:document>')
    return out.getvalue()


def exercise(base, login, project, samples, password):
    url = urlsplit(base)
    if url.hostname != "127.0.0.1" or url.scheme != "http" or not login.startswith("restore-"):
        sys.exit("専用復旧環境だけを使用してください")
    if not __debug__:
        sys.exit("Python assertions must be enabled")
    client = runpy.run_path(str(Path(__file__).with_name("knowledge-release-smoke.py")))["Client"](base)
    client.call("POST", "/api/v1/auth/login", {"login_id": login, "password": password})
    for line in Path(samples).read_text().splitlines():
        document, revision, expected = line.split("\t")
        body = client.call("GET", f"/api/v1/documents/{document}/revisions/{revision}/content", raw=True)
        assert hashlib.sha256(body).hexdigest() == expected, "復元した原本が一致しません"
    prefix = f"/api/v1/projects/{uuid.UUID(project)}"
    docs = prefix + "/documents"
    mime = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
    document = None
    revisions = []
    for number, word in enumerate(("住所確認", "承認手続"), 1):
        content = docx(word + " " + uuid.uuid4().hex)
        url = client.call("POST", docs + ":upload-url", {
            "filename": f"restore-{number}.docx", "mime_type": mime, "size_bytes": len(content)})
        assert url["upload_url"].startswith("/api/v1/uploads/"), "復旧 API の相対 URL が必要です"
        client.call("PUT", url["upload_url"], content, headers={"Content-Type": "application/octet-stream"}, raw=True)
        registered = client.call("POST", docs if document is None else f"{docs}/{document}/revisions", {
            "object_key": url["object_key"], "doc_type": "BASIC_DESIGN", "title": "復旧確認用設計書",
            "source_revision": f"v{number}", "mime_type": mime,
            **({"expected_current_revision_id": revisions[-1][0]} if document else {})})
        if document is None:
            document = registered["document"]["id"]
        job = client.call("POST", registered["next"]["parse"], b"", headers={"idempotency-key": str(uuid.uuid4())})
        deadline = time.monotonic() + 90
        while time.monotonic() < deadline:
            status = client.call("GET", f"/api/v1/jobs/{job['job_id']}")["status"]
            if status == "SUCCEEDED":
                break
            assert status in ("PENDING", "QUEUED", "RUNNING"), status
            time.sleep(0.5)
        else:
            raise TimeoutError("復旧後の解析が完了しません")
        revision = client.call("GET", f"/api/v1/documents/{document}")["current_revision"]["id"]
        revisions.append((revision, word, content))
    assert revisions[0][0] != revisions[1][0]
    for revision, word, content in revisions:
        result = client.call("POST", prefix + "/knowledge/search", {
            "mode": "lexical", "query": word, "filters": {"revision_id": revision}})["results"]
        assert result and all(row["revision"]["id"] == revision for row in result), "版指定検索失敗"
        evidence = client.call("GET", f"/api/v1/evidence/{result[0]['evidence_id']}")
        assert evidence["revision_id"] == revision and word in evidence["quote"], "根拠の引用不一致"
        assert evidence["locator"]["paragraph"] == 1, "原文段落不一致"
        assert client.call("GET", f"/api/v1/documents/{document}/revisions/{revision}/content", raw=True) == content
    print("復旧後の文書登録・改版・日本語検索・旧版と現行版の根拠・原本: OK")


if __name__ == "__main__":
    exercise(*sys.argv[1:], sys.stdin.readline().rstrip("\n"))

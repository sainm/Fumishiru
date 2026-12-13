#!/usr/bin/env python3
"""Integration regression using DOCX uploads and a disposable PostgreSQL/API/worker stack.

Set FUMISHIRU_RETRIEVAL_TEST_DB to the disposable database and FUMISHIRU_BASE_URL
to that database's API. Seed a sample project and supply a test account via
FUMISHIRU_TEST_LOGIN_ID and FUMISHIRU_TEST_PASSWORD. This test
creates documents; discard the test database and API data directory afterwards.
"""

from __future__ import annotations

import io
import json
import os
import pathlib
import runpy
import time
import urllib.request
import uuid
import zipfile

SHARED = runpy.run_path(str(pathlib.Path(__file__).with_name("retrieval-eval.py")))
BASE, PROJECT, OPENER = (SHARED[k] for k in ("BASE", "PROJECT", "OPENER"))
call, psql = (SHARED[k] for k in ("call", "psql"))
MIME = "application/vnd.openxmlformats-officedocument.wordprocessingml.document"


def api(method, path, body=None):
    status, result = call(method, path, body)
    assert 200 <= status < 300, (path, status, result)
    return result


def docx(text):
    xml = (
        '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>'
        '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>同名章</w:t></w:r></w:p>'
        f"<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"
        '<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>同名章</w:t></w:r></w:p>'
        '<w:p><w:r><w:t>別段落の照合データ</w:t></w:r></w:p></w:body></w:document>'
    )
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as archive:
        archive.writestr(
            "[Content_Types].xml",
            '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">'
            '<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>'
            "</Types>",
        )
        archive.writestr("word/document.xml", xml)
    return out.getvalue()


def write_doc(database, text, title, domain, version, existing=None):
    data = docx(text)
    path = f"/projects/{PROJECT}/documents"
    upload = api("POST", path + ":upload-url", {
        "filename": f"{title}-{version}.docx", "size_bytes": len(data), "mime_type": MIME,
    })
    url = upload["upload_url"]
    request = urllib.request.Request(
        BASE + url if url.startswith("/") else url, data=data, method="PUT",
        headers={"Content-Type": "application/octet-stream"},
    )
    with OPENER.open(request, timeout=60):
        pass
    details = {
        "object_key": upload["object_key"], "doc_type": "BASIC_DESIGN", "title": title,
        "business_domain": domain, "mime_type": MIME, "source_revision": version,
    }
    if existing:
        document = existing
        details["expected_current_revision_id"] = api("GET", f"/documents/{document}")["current_revision"]["id"]
        revision = api("POST", f"{path}/{document}/revisions", details)["revision"]["id"]
    else:
        record = api("POST", path, details)["document"]
        document, revision = record["id"], record["current_revision"]["id"]
    request = urllib.request.Request(
        f"{BASE}/api/v1/documents/{document}/revisions/{revision}:parse",
        method="POST", data=b"", headers={"idempotency-key": f"scope-eval-{revision}"},
    )
    with OPENER.open(request, timeout=60):
        pass
    for _ in range(160):
        status = psql(database, f"SELECT status FROM corpus.parse_run WHERE revision_id = '{revision}' ORDER BY started_at DESC LIMIT 1")
        if status == "SUCCEEDED":
            return document, revision
        if status in {"FAILED", "CANCELLED", "TIMEOUT"}:
            raise AssertionError((revision, status))
        time.sleep(0.25)
    raise TimeoutError(f"parse did not finish: {revision}")


def graph_node(database, revision, ordinal):
    node = psql(database, f"SELECT id FROM corpus.doc_node WHERE revision_id = '{revision}' AND node_type = 'SECTION' AND ordinal = {ordinal}")
    uuid.UUID(node)
    entity = psql(database, f"""
        INSERT INTO graph_meta.entity(project_id,entity_type,natural_key,name,ontology_version,
            revision,resolution,first_seen_rev,last_seen_rev)
        VALUES ('{PROJECT}','Section','{node}','同名章','1','{revision}','CONFIRMED','{revision}','{revision}')
        ON CONFLICT (project_id,entity_type,natural_key) DO UPDATE SET deleted_at=NULL
        RETURNING id
    """).splitlines()[0]
    uuid.UUID(entity)
    return entity


def first_chunk(database, revision):
    row = psql(database, f"""
        SELECT id FROM corpus.chunk
        WHERE revision_id = '{revision}' AND locator->'paragraph' = '1'::jsonb
    """)
    uuid.UUID(row)
    return row


def main():
    database = os.environ["FUMISHIRU_RETRIEVAL_TEST_DB"]
    uuid.UUID(PROJECT)
    api("POST", "/auth/login", {
        "login_id": os.environ["FUMISHIRU_TEST_LOGIN_ID"],
        "password": os.environ["FUMISHIRU_TEST_PASSWORD"],
    })
    token = f"ScopeAnchor{uuid.uuid4().hex[:10]}"
    source, rev_old = write_doc(database, token, token, token + "A", "v1")
    _, rev_cur = write_doc(database, f"{token} 改訂後の本文", token, token + "A", "v2", source)
    target, rev_target = write_doc(database, "別資料にある関連要件", token + "Target", token + "B", "v1")
    old_node, current_node = graph_node(database, rev_old, 0), graph_node(database, rev_cur, 0)
    unrelated_node = graph_node(database, rev_cur, 1)
    target_node = graph_node(database, rev_target, 0)
    source_chunk, old_chunk, target_chunk = (first_chunk(database, r) for r in (rev_cur, rev_old, rev_target))
    psql(database, f"""
        INSERT INTO graph_meta.relationship(project_id,src_id,dst_id,rel_type,resolution,confidence,revision)
        VALUES ('{PROJECT}','{old_node}','{target_node}','REFERENCES','CONFIRMED',0.95,'{rev_old}'),
               ('{PROJECT}','{current_node}','{target_node}','REFERENCES','CONFIRMED',0.95,'{rev_cur}'),
               ('{PROJECT}','{target_node}','{unrelated_node}','REFERENCES','CONFIRMED',0.95,'{rev_cur}');
        INSERT INTO corpus.chunk_relation(project_id,src_chunk_id,dst_chunk_id,relation,confidence,evidence_id)
        SELECT '{PROJECT}','{old_chunk}','{target_chunk}','RELATED_TO',0.95,id FROM corpus.evidence
        WHERE project_id = '{PROJECT}' AND chunk_id = '{old_chunk}' LIMIT 1;
        INSERT INTO corpus.chunk_relation(project_id,src_chunk_id,dst_chunk_id,relation,confidence,evidence_id)
        SELECT '{PROJECT}','{source_chunk}','{target_chunk}','RELATED_TO',0.95,id FROM corpus.evidence
        WHERE project_id = '{PROJECT}' AND chunk_id = '{source_chunk}' LIMIT 1;
    """)

    def retrieve(direction="OUT", kinds=None, **scope):
        return api("POST", f"/projects/{PROJECT}/retrieval:query", {
            "query": token, "strategy": "CROSS_DOCUMENT", "top_k": 1, "rerank": False,
            "graph": {"direction": direction, "relationship_types": kinds or ["REFERENCES", "RELATED_TO"]},
            **scope,
        })

    linked = retrieve(kinds=["REFERENCES"])
    assert [c["chunk_id"] for c in linked["chunks"]] == [source_chunk, target_chunk], linked
    assert linked["relationships"][0]["from"] == source_chunk, linked
    assert {d["id"] for d in linked["sources"]} == {source, target}, linked
    assert not retrieve(direction="IN", kinds=["REFERENCES"])["relationships"], "duplicate headings mapped together"
    explicit = retrieve(kinds=["RELATED_TO"])
    assert explicit["relationships"][0]["evidence_id"], explicit
    assert explicit["chunks"][1]["via"] == explicit["relationships"][0], explicit
    for scoped in (
        retrieve(document_ids=[source]),
        retrieve(filters={"business_domain": token + "A"}),
        retrieve(filters={"revision_id": rev_old}),
    ):
        assert not scoped["relationships"], scoped
        assert scoped["chunks"] and all(c["document_id"] == source for c in scoped["chunks"]), scoped
    pinned = retrieve(filters={"revision_id": rev_old})
    assert {c["revision_id"] for c in pinned["chunks"]} == {rev_old}, pinned
    global_other_document = api("POST", f"/projects/{PROJECT}/retrieval:query", {
        "query": token, "strategy": "GLOBAL", "document_ids": [target], "top_k": 5,
    })
    assert global_other_document["chunks"] and all(
        record["document_id"] == target for record in global_other_document["chunks"]
    ), global_other_document
    mcp = api("POST", f"/projects/{PROJECT}/mcp", {
        "jsonrpc": "2.0", "id": 17, "method": "tools/call",
        "params": {"name": "knowledge_search", "arguments": {
            "query": token, "top_k": 3, "document_ids": [source], "revision_id": rev_old,
        }},
    })
    assert not mcp["result"]["isError"], mcp
    mcp_payload = json.loads(mcp["result"]["content"][0]["text"])
    assert mcp_payload["retrieval_id"] and mcp_payload["selected_strategy"], mcp_payload
    assert mcp_payload["results"] and all(
        hit["revision"]["id"] == rev_old and hit["document"]["id"] == source
        for hit in mcp_payload["results"]
    ), mcp_payload
    print(json.dumps({"docx_section": True, "scope": True, "evidence": True, "direction": True, "mcp": True}))


if __name__ == "__main__":
    main()

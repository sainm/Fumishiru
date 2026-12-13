# 詳細設計 04：API 契約（実装直結）

現行の業務契約は [OpenAPI](../../../../contracts/api/openapi.json) が正本。本書は挙動の補足と旧フェーズの設計例である。運用専用 API の境界は [API 一覧](../06-API.md) を参照する。

---

## 0. 共通約定

| 項目 | 約定 |
|---|---|
| バージョン | `/api/v1`。破壊的変更時のみ `/v2` |
| 認証 | `Authorization: Bearer <pat>` またはセッション Cookie |
| 認可 | エンドポイントごとの permission。404 を 403 にしない（存在自体を隠す） |
| 形式 | `application/json; charset=utf-8` |
| 時刻 | ISO 8601 UTC。`2026-11-05T12:00:00Z` |
| ID | 全て UUID v4 / v5。人間可読コード（`TC-2026-0118`）は別列 |
| ページング | **カーソルのみ**。`?limit=50&cursor=<opaque>`。最大 100 |
| 冪等 | 解析開始は `Idempotency-Key`、一括取込は固定した入力と設定で判定 |
| 進捗 | 長い処理は `202 + {job_id}`。完了は SSE かポーリング |
| 追跡 | 全レスポンスに `X-Trace-Id` |
| 速度 | 一覧は `include` で列を絞る。既定はサマリのみ |

### 0.1 エラーエンベロープ

```json
{
  "type": "https://systivra.example/errors/VALIDATION_SCHEMA",
  "title": "Invalid request",
  "status": 400,
  "code": "VALIDATION_SCHEMA",
  "detail": "doc_type が不正です",
  "instance": "/api/v1/projects/8f2c.../documents",
  "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
  "errors": [
    {"field": "doc_type", "code": "UNKNOWN_VALUE", "message": "doc_type は §0.3 の列挙値ではありません"}
  ]
}
```

| コード | status | 再試行 | 用途 |
|---|---|---|---|
| `VALIDATION_SCHEMA` | 400 | 不可 | 入力型・列挙値の誤り |
| `AUTH_TOKEN_EXPIRED` | 401 | 不可 | 再ログイン要求 |
| `AUTH_LOGOUT_UNAVAILABLE` | 503 | 可 | サーバー側の失効未確認。現在の Cookie を保持して再試行 |
| `AUTH_SSO_UNAVAILABLE` | 503 | 可 | OIDC 未設定または IdP 停止（Phase 8） |
| `AUTH_RATE_LIMITED` | 429 | 可（`Retry-After`） | 認証エンドポイントの連続要求（Phase 8） |
| `AUTH_LOGOUT_TOKEN_INVALID` | 400 | 不可 | OIDC logout token の不正・リプレイ（Phase 8） |
| `FORBIDDEN_PROJECT_SCOPE` | 403 | 不可 | プロジェクト範囲外 |
| `NOT_FOUND_*` | 404 | 不可 | リソース不存在 |
| `CONFLICT_REVISION_SUPERSEDED` | 409 | 不可 | 改版の競合 |
| `CONFLICT_ALREADY_IMPORTED` | 409 | 不可 | 同一 content_hash |
| `CONFLICT_JOB_TERMINAL` | 409 | 不可 | 終態ジョブ / Agent run への取消 |
| `CAPABILITY_UNSUPPORTED` | 409 | 不可 | Provider に能力なし |
| `PROVIDER_TIMEOUT` | 503 | 可 | 上流タイムアウト |
| `PROVIDER_RATE_LIMITED` | 429 | 可（Retry-After） | 上流 429 |
| `BUDGET_*` | 422 | 不可 | 予算超過 |
| `JOB_CANCELLED` | 410 | 不可 | ジョブ中止 |
| `EVIDENCE_QUOTE_MISMATCH` | 422 | 不可 | `quote` が原文の部分文字列でない（2.3） |
| `SCHEMA_VIOLATION` | 422 | 不可 | Agent 出力が `output_schema` に適合しない（6.1） |
| `AGENT_CAPABILITY_DENIED` | 403 | 不可 | 実効権限の積集合で能力が落ちた |
| `POLICY_APPROVAL_REQUIRED` | 423 | 不可 | 承認待ち |

> **エラーコードの 2 系列**：HTTP 境界の業務コードは上表（`VALIDATION_SCHEMA` など、接頭辞は `06-API.md` §1.1 の規約に従う）。Excel パーサー内部の `E-XLSX-001〜007`（`detail/01-excel-ingestion.md` §10）は **SSE / ジョブの `errors[]` にだけ現れる内部コード**であり、HTTP レスポンスの `code` には使わない。HTTP に上げる場合は `VALIDATION_SCHEMA` または `JOB_*` にラップし、`detail.code` に `E-XLSX-xxx` を残す。

### 0.2 ID 表記規約（**実装前に必ず読む**）

| 項目 | 規約 |
|---|---|
| リソース ID | **すべて UUID**（`id` / `*_id`）。DB の主キーと 1 対 1。例では `d1a2...` のように UUID を省略表記してよい |
| 表示用コード | `code` 列を持つ表（`core.workspace` / `core.project` / `test.test_plan` / `test.test_scenario` / `test.test_case` / `ai.agent` / `ai.workflow_def`）に限り、レスポンスで `code` を `id` と併記してよい。**API の参照は UUID で行い、`code` を ID として送らない** |
| 疑似 ID の禁止 | `code` 列の無い表（`corpus.document` / `corpus.document_revision` / `corpus.chunk` / `corpus.evidence` / `core.job` / `test.test_run` / `test.test_execution` / `ops.provider` / 影響項目）に `DOC-0012` / `CH-9a1c` / `IMP-2026-0007` のような接頭辞付き ID を使わない（**初期版の本稿がこれに該当していた**） |
| 非リソース ID | `search_id` / `trace_id` / SSE イベント `id` は ULID または単調整数でよい（表の主キーではないため） |
| 環境・Provider 名 | `environment.id`（`test.test_run.environment` 内の jsonb）と `ops.provider.impl_name` は論理名文字列。UUID ではないが、レスポンスの `id` フィールドとは混ぜない |

> **正は本節**。初期版で例示に混在していた接頭辞付き ID は全て UUID 省略表記に置き換えた。前後端ともに UUID を前提に型を生成する（`openapi-typescript`）。

**表示コードとの使い分け（他文書との境界）**：

- `07-UI.md` のワイヤーフレーム、`04-コアエンジン.md` のテストケース YAML、レポート見出しに出る `RUN-2026-0112` / `IMP-2026-0007` / `II-014` / `TC-2026-0118` は **`code`（人間可読の表示キー）** であって、DB 主キーでも API の `id` でもない。
- API レスポンスでは **`id`（UUID）と `code` を併記**する。画面は `code` を表示し、リンク・再取得には `id` を使う。
- DB の `jsonb` に埋め込む相互参照（被覆スナップショット、ImpactReport、Evidence）は **UUID で書く**。`code` を jsonb の参照キーにしない。

### 0.3 `doc_type` 列挙（正は本節）

```
REQUIREMENT / BASIC_DESIGN / DETAILED_DESIGN / UI_SPEC / DB_SPEC /
TEST_SPEC / API_SPEC / MANUAL / OTHER
```

- `corpus.document.doc_type` と `documents:bulk-import` のマニフェスト、検索の `filters.doc_types` はすべてこの列挙を使う。
- `DETAILED_SPEC` は**存在しない**（`06-API.md` の旧例示から削除）。詳細設計書は `DETAILED_DESIGN`、画面項目定義は `UI_SPEC`。
- 未知の値は `VALIDATION_SCHEMA`。DB 側も `CHECK` で弾く（`detail/02-database-ddl.md`）。

---

## 1. Document

> **Phase 1 実装範囲（2026-11-06）**: §1.1 / §1.1.1 / §1.2 / §1.4 / §1.6 / §1.7、§2.1〜§2.3、§3.1〜§3.3。
> §1.3（bulk-import）、§1.5（構造木）、§1.8（文書チャンク一覧）は Phase 2 で実装済み。

### 1.1 アップロード URL 発行

```http
POST /api/v1/projects/{pid}/documents:upload-url
Idempotency-Key: upload:user_edit.xlsx:18422
```

```json
{
  "filename": "user_edit.xlsx",
  "size_bytes": 2412356,
  "mime_type": "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  "source_revision": "svn-18422"
}
```

```json
201
{
  "upload_url": "/api/v1/uploads/{token}",
  "object_key": "raw/8f2c.../9a1b.../user_edit.xlsx",
  "expires_at": "2026-11-05T20:30:00Z",
  "max_size_bytes": 104857600
}
```

**備考**：`object_key` は次の 1.2 で渡す。この API は DB に document を書かない（アップロード未完了を避けるため）。

### 1.1.1 ローカル原本 PUT（Phase 1 追加）

Phase 1 の `upload_url` は S3 presigned URL ではなく、API が発行する署名付きローカル URL になる。
返された URL に PDF / XLSX / XLSM / DOCX / PPTX のバイト列を `PUT` する。

```http
PUT /api/v1/uploads/{token}
Content-Type: application/octet-stream
```

- `token` は 1.1 の署名情報。改竄・期限切れは 401、空・未対応形式は 400、本文上限超過は 413、確定済みの別内容との競合は 409。
- 対応署名は PDF の `%PDF-` と OOXML の ZIP（`PK\x03\x04` / `PK\x05\x06`）。
- 成功は 204。DB には document を書かない。
- 本番は S3 presigned URL に置き換えるが、`upload_url` / `object_key` の契約は変えない。

### 1.2 文書登録

Web は初回登録と改版（`POST /api/v1/projects/{pid}/documents/{did}/revisions`）の両方で `?parse=true` を指定する。201 の `job_id` が解析の受付番号。アプリ終了や通信切断時の再送・照合は [原本と版の公開境界](../../../knowledge-publication-ja.md) を参照する。以下は登録のみの従来例。

```http
POST /api/v1/projects/{pid}/documents
```

```json
{
  "object_key": "raw/8f2c.../9a1b.../user_edit.xlsx",
  "doc_type": "DETAILED_DESIGN",
  "title": "ユーザ管理機能 詳細設計書",
  "business_domain": "user_management",
  "acl_groups": ["grp-dev"],
  "source_revision": "svn-18422"
}
```

```json
201
{
  "document": {
    "id": "d1a2...",
    "project_id": "8f2c...",
    "doc_type": "DETAILED_DESIGN",
    "title": "ユーザ管理機能 詳細設計書",
    "business_domain": "user_management",
    "acl_groups": ["grp-dev"],
    "current_revision": {
      "id": "r9c3...",
      "source_revision": "svn-18422",
      "content_hash": "sha256:...",
      "status": "CURRENT",
      "acquired_at": "2026-11-05T12:00:00Z"
    }
  },
  "next": {"parse": "/api/v1/documents/d1a2.../revisions/r9c3...:parse"}
}
```

**errors**：`CONFLICT_ALREADY_IMPORTED`（同一 `content_hash`）、`VALIDATION_SCHEMA`（`doc_type`）。

### 1.3 一括取込

`POST /api/v1/projects/{pid}/documents:bulk-import`。プロジェクト固有の相対パスを指定する。外部 URL や `file://` は不可。

```json
{"manifest_url":"imports/11111111-1111-4111-8111-111111111111/manual/manifest.jsonl","mode":"INCREMENTAL","on_duplicate":"SKIP"}
```

202 で `job_id`、`status`、`estimated_files`、`links.events` を返す。明細、再送・再起票、親と子の判定は [一括取込の運用手順](../../../operations/bulk-import-ja.md) を参照する。

### 1.4 文書一覧

```http
GET /api/v1/projects/{pid}/documents
  ?doc_type=DETAILED_DESIGN
  &business_domain=user_management
  &status=CURRENT
  &q=住所
  &limit=50
  &cursor=eyJvIjoxMDAwfQ
```

`include` は Phase 2（Phase 1 は常にサマリ）。

```json
200
{
  "items": [
    {
      "id": "d1a2...",
      "title": "ユーザ管理機能 詳細設計書",
      "doc_type": "DETAILED_DESIGN",
      "business_domain": "user_management",
      "current_revision_id": "r9c3...",
      "sheet_count": 8,
      "chunk_count": 200,
      "parse_status": "SUCCEEDED",
      "updated_at": "2026-11-05T12:00:00Z"
    }
  ],
  "next_cursor": "eyJvIjoyMDAwfQ",
  "has_more": true
}
```

**速度**：Phase 1 は常にサマリ（`sheet_count` / `chunk_count` / `parse_status`）を返し、`include=detail` の投影は Phase 2。60,000 件の全フィールドを返さない。

### 1.5 構造木（遅延読み込み、Phase 2 実装済み）

> `GET /api/v1/documents/{did}/tree`。`parent=ROOT` は DOCUMENT ノードの子を返す。未指定も ROOT と同じ。

```http
GET /api/v1/documents/{did}/tree?revision_id=r9c3...&parent=ROOT&limit=100
```

```json
200
{
  "nodes": [
    {"id":"n1","kind":"SHEET","name":"画面項目定義","locator":{"sheet":"画面項目定義"},"child_count":42},
    {"id":"n2","kind":"REGION","name":"R12:C3-F23:C6","locator":{"range":"C12:F23"},"child_count":12}
  ],
  "next_cursor": "eyJvIjoxMDB9",
  "truncated": false
}
```

`ROOT` は最上位。`child_count > 0` のノードのみ次の呼び出しで開く。**全ノードを一度に返さない**。

### 1.6 原本取得（Phase 1 追加）

```http
GET /api/v1/documents/{did}/content
GET /api/v1/documents/{did}/revisions/{rid}/content
```

原本のバイト列を保存時の MIME で返す。認可は `document:read`。
Phase 1 のビューアが `locator.page` を開くために使う。原本の保存先は Provider の実装
（Phase 1 はローカルファイル、本番は S3）であり、この契約は保存方式に依存しない。

### 1.7 解析開始

```http
POST /api/v1/documents/{did}/revisions/{rid}:parse
```

```json
202
{
  "job_id": "j2...",
  "status": "QUEUED",
  "mode": "FULL"
}
```

同一プロジェクト・文書・版・解析世代・内容への `Idempotency-Key` 再送は同じ `job_id`。別対象に再利用すると 409（`CONFLICT_IDEMPOTENCY_KEY`）。省略時は版と世代から生成する。

---

### 1.8 文書チャンク一覧（Phase 2 追加）

```http
GET /api/v1/documents/{did}/chunks?revision_id=r9c3...&limit=50&cursor=eyJvIjo1MH0
```

```json
200
{
  "items": [
    {
      "id": "c4b1...",
      "chunk_type": "SHEET_REGION",
      "ordinal": 0,
      "text": "【画面項目定義 / A1:C14】...",
      "locator": {"kind": "xlsx", "sheet": "画面項目定義", "range": "A3:C14"},
      "token_count": 210
    }
  ],
  "next_cursor": "eyJvIjo1MH0",
  "has_more": true
}
```

`revision_id` 省略時は current revision。Chunk Explorer が使う。

## 2. Knowledge

### 2.1 検索

```http
POST /api/v1/projects/{pid}/knowledge/search
```

```json
{
  "query": "住所チェックの桁数と文字種",
  "mode": "hybrid",
  "filters": {
    "doc_types": ["DETAILED_DESIGN", "UI_SPEC"],
    "business_domain": "user_management",
    "revision_id": null
  },
  "top_k": 12,
  "rerank": true,
  "graph_assist": true,
  "include": ["locator", "quote", "scores"]
}
```

```json
200
{
  "search_id": "SRH-01J9...",
  "lexical_mode": "BOTH",
  "degraded": [],
  "results": [
    {
      "chunk_id": "c4b1...",
      "document": {"id":"d1a2...","title":"ユーザ管理機能 詳細設計書","doc_type":"DETAILED_DESIGN"},
      "revision": {"id":"r9c3...","source_revision":"svn-18422"},
      "locator": {
        "kind":"xlsx","sheet":"画面項目定義","range":"C12:F12",
        "anchor_cell":"C12","merged_span":"C12:F12"
      },
      "quote": "項目名: 住所 / 入力形式: 全角20文字以内 / 必須: 必須",
      "score": 0.0312,
      "rerank_score": 0.87,
      "sources": ["vector","fulltext","graph"]
    }
  ],
  "total_candidates": 143,
  "latency_ms": 412
}
```

**速度**：`include` に `quote` を含めない場合、`quote` は空で返す（呼び出し側で 2.3 に取りに行く）。1,200 万 chunk 規模で `latency_ms` P95 は **受入上限 2.0s / 目標 1.2s**（`detail/03-performance.md` §1）。内部では 32〜64 分区へ並列 fan-out するが、これはクライアントに見せない。

**errors**：`VALIDATION_SCHEMA`（`top_k > 100`、`lexical` モードでの `rerank`）。`rerank=true` はローカル語彙一致による簡易リランクで、`degraded` に `rerank_local_heuristic` を追加する。融合は RRF（`score = Σ 1/(60 + rank_i)`）。

### 2.2 チャンク取得

```http
GET /api/v1/chunks/{cid}?include=neighbors
```

```json
200
{
  "chunk_id": "c4b1...",
  "chunk_type": "SHEET_REGION",
  "text": "【画面項目定義】項目名: 住所 ...",
  "locator": {"kind":"xlsx","sheet":"画面項目定義","range":"C12:F23"},
  "token_count": 210,
  "char_count": 480,
  "neighbors": {
    "prev": ["c4b0..."],
    "next": ["c4b2..."],
    "parent": "c3f0..."
  },
  "parse_run": {"parser":"xlsx-native","parser_version":"0.3.1"}
}
```

### 2.3 証拠取得

```http
GET /api/v1/evidence/{eid}
```

```json
200
{
  "evidence_id": "e7f3...",
  "source_type": "EXCEL_CELL_RANGE",
  "document_id": "d1a2...",
  "revision_id": "r9c3...",
  "locator": {"kind":"xlsx","sheet":"画面項目定義","range":"C12:F12"},
  "quote": "項目名: 住所",
  "quote_hash": "sha256:...",
  "context_before": "【画面項目定義】",
  "context_after": "項目名: 氏名",
  "resolution": "RESOLVED",
  "confidence": 1.0
}
```

**約束**：`quote` は原文の完全な部分文字列。サーバーが検証し、一致しなければ 500 を返さずに `EVIDENCE_QUOTE_MISMATCH`（500 系ではなく 422）を返す。
Phase 1 は chunk 生成時に部分文字列を保証し、外部から `quote` を受け取る API と 422 応答は Phase 2。

**表現規約**：DB の `quote_hash` は `bytea`（`sha256(NFC(quote))`）。JSON では **`sha256:` を付けた lowercase hex 64 文字**で返す。元のバイト列でも、NFKC 正規化後でもない（`05-データモデル.md` J-03）。`locator` の `sheet` / `range` は原文のまま、`quote` は NFC で保持する。

---

### 2.4 索引管理（Phase 2 追加）

```http
GET /api/v1/projects/{pid}/index-builds
```

```json
200
{
  "items": [
    {
      "id": "b1...", "model_id": "m1...", "model_name": "local-hash-1024-v2",
      "revision": "2", "status": "READY", "chunk_count": 109, "target_chunks": 109,
      "job_id": "j1...", "job_status": "SUCCEEDED", "error_message": null,
      "started_at": "2026-11-06T15:35:58Z", "finished_at": "2026-11-06T15:36:00Z",
      "is_active": false
    }
  ]
}
```

```http
POST /api/v1/projects/{pid}/index-builds
{"model": "local-hash-1024-v2"}
```

```json
202
{"build": {"id": "b1...", "status": "BUILDING", "...": "..."},
 "job_id": "j1...", "links": {"events": "/api/v1/jobs/j1.../events"}}
```

```http
POST /api/v1/projects/{pid}/index-builds/{bid}:activate
```

- `status` は `BUILDING` / `READY` / `FAILED`。`READY` の索引だけを有効化できる。
- 有効化しても旧索引は `READY` のまま残り、再切替できる。`is_active` はプロジェクトごとに 1 件。
- 検索は有効な `index_build.model_id` の埋め込みを使う。有効な build が無い場合は `local-hash-1024`（rev 1）へフォールバックする。

### 2.5 Graph 再構築

Web は `POST /api/v1/projects/{pid}/graph/rebuild-jobs` を使う。管理権限のある利用者に 202 と `{job_id,status,created}` を返す。進行中の同一プロジェクトの要求は既存ジョブに集約する。worker が投影先を構築し、件数・正本の更新位置・処理権と取消を再確認してから切り替える。完了はジョブ `SUCCEEDED`、`progress.phase=SWITCHED` を照合し、統計を再取得する。202 は切替済みを意味しない。失敗したらエラーと投影状況を確認する。外部 DB と PostgreSQL は分散トランザクションではなく、切替直後の障害時は実際の件数も点検する。

旧 `POST /api/v1/projects/{pid}/graph/rebuild` は同期 200 の互換用で、長時間処理に使わない。

## 3. Job とイベント

履歴は `GET /api/v1/projects/{pid}/jobs?limit=50&cursor={前ページ末尾のジョブ ID}`。初回は cursor を省略する。新着順、上限 100 件。各行は通常のジョブ情報に登録・終了日時、文書名、文書・版 ID、`can_cancel`、`can_retry`、`retry_job_id` を加えたもの。一括取込の個別結果と再試行は [一括取込の運用手順](../../../operations/bulk-import-ja.md) を参照する。


### 3.1 ジョブ

```http
GET /api/v1/jobs/{jid}
```

```json
200
{
  "job_id": "j1...",
  "kind": "BULK_IMPORT",
  "status": "RUNNING",
  "progress": {
    "phase": "BULK",
    "files_done": 1280, "files_failed": 3, "skipped_duplicate": 11,
    "files_total": 60000,
    "cells_done": 0,
    "cells_total": 0,
    "chunks_done": 0
  },
  "started_at": "2026-11-05T12:00:00Z",
  "eta_seconds": null,
  "errors": [],
  "links": {"events": "/api/v1/jobs/j1.../events"}
}
```

`progress` は 3 指標（ファイル / セル / chunk）を必ず持つ。ファイル数だけでは終盤に止まって見える（`detail/01` §11）。

### 3.2 SSE

```http
GET /api/v1/jobs/{jid}/events
Accept: text/event-stream
Last-Event-ID: 42
```

```text
id: 43
event: progress
data: {"phase":"BULK","files_done":1281,"files_total":60000,"files_failed":3,"skipped_duplicate":11}

id: 44
event: done
data: {"status":"SUCCEEDED","progress":{"phase":"DONE","files_done":1,"files_total":1},"errors":[]}
```

- 上記はイベントごとの形式例。`id` は単調増加。再接続時は `Last-Event-ID` **より後**を再送する。
- 無通信時は 20 秒間隔のコメント。終端まで送った後は接続を閉じる。切断時はジョブ照会で終端状態を確認する。
- 一括取込は判定行数と解析成功数を区別する。索引一覧では `chunk_count / target_chunks` と `job_status` を併記する。旧データで分母が不明な場合は完了を推測しない。

### 3.3 監査照会（Phase 1 追加）

```http
GET /api/v1/projects/{pid}/audit-logs?limit=50
```

```json
200
{
  "items": [
    {
      "id": 101,
      "actor_type": "USER",
      "actor_id": "33333333-3333-4333-8333-333333333333",
      "action": "document.register",
      "target_type": "document",
      "target_id": "d1a2...",
      "result": "SUCCESS",
      "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
      "detail": {"title": "ユーザ管理機能 詳細設計書"},
      "occurred_at": "2026-11-05T12:00:00Z"
    }
  ]
}
```

- 権限は `audit:read`（`06-API.md` §4.1）。
- Phase 1 は `limit` のみ。`actor` / `action` / `from` の絞り込みは Phase 2。
- 監査ログは追記専用で、UPDATE / DELETE は DB 権限でも拒否する。

---

## 現行 API の正本

文書の版追加、版指定の原本、検索・関係、認証や管理を含め、入出力・エラーの最終契約は
[生成 OpenAPI](../../../../contracts/api/openapi.json) とする。

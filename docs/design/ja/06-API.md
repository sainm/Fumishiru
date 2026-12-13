# 第 6 部：API

業務 API（`/api/v1`）の正本は [OpenAPI JSON](../../../contracts/api/openapi.json) とする。

- 認証・認可、プロジェクト／メンバー。
- アップロード、文書と版、原本、解析ジョブと進捗。
- 検索・チャンク・根拠、検索の診断、索引構築と切替。
- 文書構造と保存済み関係の閲覧、Graph の投影状態、オントロジーの管理。文書間リンクの新規登録・編集は公開操作に含めない。

版指定で一致する資料がないときに、別の版を成功レスポンスとして返さない。
利用できない索引や未解析の資料を、検索結果ゼロと同じものとして扱わない。


原本の PUT は `application/octet-stream`、GET は保存時の MIME（PDF / XLSX / XLSM / DOCX / PPTX）のバイナリ。SSE は `text/event-stream`。JSON 配列として変換しない。[一括取込の運用手順](../../operations/bulk-import-ja.md) も参照する。

## 運用専用契約（業務クライアントの生成対象外）

- [ヘルスチェック](../../../crates/api/src/routes/health.rs)：`GET /healthz` はプロセス生存、`GET /readyz` は依存先の準備状態。未準備は 503。
- [SCIM](../../../crates/api/src/routes/scim.rs)：`/scim/v2` 配下の ServiceProviderConfig、Users、Groups、Bulk。アプリのセッションとは別に運用者が連携設定を管理する。

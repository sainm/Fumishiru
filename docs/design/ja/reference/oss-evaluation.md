# 知識庫で使用する OSS

現在の依存は Cargo.lock、apps/web/package-lock.json、開発構成は docker-compose.yml による。

| 領域 | 対象 |
|---|---|
| 永続化・検索 | PostgreSQL 16、pgvector、pg_trgm |
| 関係の投影 | Neo4j |
| Rust の API・DB 接続 | axum、sqlx |
| 解析 | pdf-extract、OOXML の ZIP／XML 読み取り |
| Web | React、TypeScript、Vite、i18next |
| 開発時のブラウザ確認 | Playwright（製品機能としてテストを実行する用途ではない） |

採用更新時は互換性、ライセンス、既知の保守上の問題、固定版根拠と日本語解析の回帰を確認する。

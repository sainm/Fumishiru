# Fumishiru（文標／ふみしる）

日本語の設計書などの原本を登録し、版・索引を管理する知識庫です。
検索の結果から、その結果を支える固定版の文書とページ・シート・セル範囲などを確認できます。

## 対象

- **導入・版管理**：PDF／Excel／Word／PowerPoint の登録、追加版、解析状態と原本の確認。
- **取り込み管理**：解析、チャンク確認、索引構築と切替、ジョブ進捗・失敗の確認。
- **検索と根拠**：日本語検索、固定版の検索・原本参照、根拠の参照、有効な索引の確認。
- **文書構造の確認**：文書・章・範囲の構造、保存済みの関係の表示、型定義、Neo4j への任意投影。文書間リンクの新規登録・編集・承認は提供しません。
- **運用**：プロジェクト、ユーザー・権限、監査、バックアップ、復旧。

変更影響調査、コードリポジトリ解析、テスト計画・実行、汎用 Agent／ワークフローは提供対象外です。
既存 DB の旧機能データをこの変更で自動削除することはありません。
既存環境の更新前に [DB 移行](deployment/postgres/README.md) を読んでください。

## Compose で起動

開発用 Compose は **PostgreSQL 16 + pgvector + pg_trgm**、API、worker、Web を起動します。
認証設定が開発専用のため、本番公開には使用しないでください。
社内運用には [非公開 HTTPS・外部 PG16 の本番候補と受入手順](deployment/production/README.md) を使用してください。

```sh
# 既存の .env と秘密値を上書きしない。
if [ ! -e .env ]; then
  (umask 077; printf 'SESSION_SECRET=%s\nNEO4J_PASSWORD=%s\n' \
    "$(openssl rand -hex 32)" "$(openssl rand -hex 32)" > .env)
fi
docker compose up -d --build --wait
./scripts/doctor.sh
# 空の新規 DB で 1 回だけ実行。パスワードは画面の指示に従って入力する。
./scripts/bootstrap-owner.sh --compose first-owner MAIN KB01
```

http://localhost:3000 で `first-owner` と登録したパスワードを使い、KB01 が表示されることを確認します。
登録は Compose の db・api 内で行い、ホストの別 DB には接続しません。既存環境はこの初回登録を飛ばしてください。
本番では [初回 OWNER 登録](docs/phase8/operations.md#初回-owner-登録) を参照してください。
PG18 など別メジャーのボリュームは PG16 に転用しないでください。

### Neo4j は必要な場合だけ
通常は PostgreSQL の文書構造表示だけで利用できます。投影を使用する場合は、既存の
`.env` に正しい `NEO4J_PASSWORD` があることを確認し、以下の構成を使います。
以前から投影を利用中の場合も同じ 2 ファイルを指定してください。データボリュームは削除しません。

```sh
docker compose -f docker-compose.yml -f docker-compose.graph.yml up -d --build --wait
./scripts/doctor.sh --graph
```

診断は読み取り専用です。API と worker の原本マウント、書込み権限、空き容量（既定 128 MiB）、現行版の原本（最新 3 件まで）のハッシュも確認します。全件の検証は復旧訓練で行います。Web、API、DB、worker のうち、どこで準備が止まったかを表示します。
投影だけの障害なら PG の検索・原本参照は利用できます。既存の Neo4j 認証情報は変更しないでください。

## ローカル開発

PostgreSQL 16（vector と pg_trgm が利用可能）、Rust、Node.js、npm が必要です。
使い捨ての開発 DB で以下を実行します。

```sh
export PGHOST=127.0.0.1 PGPORT=5432 PGUSER=postgres PGDATABASE=systivra
./scripts/verify-pg16.sh postgres
createdb systivra
./scripts/migrate-catchup.sh systivra
./scripts/bootstrap-owner.sh --database first-owner MAIN KB01
```

API と worker は別のロールを使います。以下はローカルの各ロールで接続できる場合です。
パスワード認証の場合は接続先ごとの認証情報を秘密管理から設定してください。
`.env` は cargo から自動では読み込まれません。各コマンドを別端末で、同じリポジトリから実行します。

```sh
SESSION_SECRET="$(openssl rand -hex 32)" SESSION_COOKIE_SECURE=false PORT=18080 \
  PUBLIC_BASE_URL=http://127.0.0.1:15173 DATABASE_URL=postgres://systivra_app@127.0.0.1:5432/systivra \
  cargo run --bin fumishiru-api

NEO4J_DISABLED=1 DATABASE_URL=postgres://systivra_scheduler@127.0.0.1:5432/systivra \
  cargo run --bin fumishiru-worker

cd apps/web && npm ci && npm run dev
```

http://127.0.0.1:15173 を開きます。Neo4j を使用する場合は [.env.example](.env.example) の設定を
API と worker に渡し、worker の `NEO4J_DISABLED=1` を省きます。

## 設計・運用・検証

- [日本語設計書](docs/design/ja/00-全体設計.md)
- [正式公開前の受入チェック](docs/operations/launch-acceptance-ja.md)
- [文書の公開、版と根拠の扱い](docs/knowledge-publication-ja.md)
- [一括取込・増分更新・再試行](docs/operations/bulk-import-ja.md)
- [PostgreSQL 16 の新規・既存環境手順](deployment/postgres/README.md) / [Azure PG16](deployment/azure/README.md)
- [廃止機能がある環境の切替](docs/operations/knowledge-only-upgrade-ja.md)
- [認証・監査・バックアップの運用](docs/phase8/operations.md)
- [OpenAPI](contracts/api/openapi.json)
- [検証方針](docs/design/ja/08-実装計画.md)

旧リリースの性能・機能の実測記録は、現在の範囲を表しません。それらの値は当時の Git 履歴で確認できます。

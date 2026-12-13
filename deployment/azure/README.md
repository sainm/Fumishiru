# Azure Database for PostgreSQL へのデプロイ

Fumishiru の PostgreSQL を **Azure Database for PostgreSQL Flexible Server**（以降
「Azure PG」）で動かすための手引。ローカル / コンテナの PostgreSQL と同じ
マイグレーション（`migrations/*.sql`）をそのまま使う。

> 正本: [`docs/design/ja/detail/02-database-ddl.md`](../../docs/design/ja/detail/02-database-ddl.md) §0.1
> 運用手順: [`docs/phase8/operations.md`](../../docs/phase8/operations.md)

## 0. 何がそのまま動くか

| 設計 | Azure PG |
|---|---|
| RLS 全表 + `current_setting('app.project_id')` | 動く（`SET LOCAL` の独自 GUC も可） |
| `core.project_of()` の `SECURITY DEFINER` | 動く（オブジェクトは admin が所有） |
| `ALTER DEFAULT PRIVILEGES` / `GRANT` / `REVOKE` / `CREATE ROLE` | 動く（`azure_pg_admin` で実行） |
| `CREATE DATABASE` | 動く（ただし検証はローカルで。下記 §6） |
| `vector`（pgvector）+ `pg_trgm` | 動く。**`vector` は許可リストへの登録が要先**（§2） |
| `sha256()` | PG 11+ 組み込み。`pgcrypto` は不要 |
| パーティション / HNSW 索引 | 検索索引・監査ログで使用。拡張と運用権限を確認する |
| `postgresql.conf` の調参 | 設計は依存しない。Azure の「サーバー パラメーター」制約は無影響 |

**主バージョンは PostgreSQL 16 を指定する。** 検証対象外のメジャーへは自動で変更しない。
既存の他メジャーから移行するときは、[DB 移行手順](../postgres/README.md) に従い、別サーバーで検証する。

## 1. ロールは `BYPASSRLS` を使わない

`deployment/postgres/roles.sql` は `systivra_scheduler` を**属性なし**で作り、
横断閲覧を RLS 方針 `scheduler_scope`（`FOR ALL TO systivra_scheduler USING (true)`）
で表現する。対象はジョブ処理とドリフト確認に必要な 2 表:

```
core.job              claim / requeue / heartbeat
core.project          drift 監視のプロジェクト一覧
```

Azure PG では PG16 未満、`azure_pg_admin` が非管理者ロールに `BYPASSRLS` を
付与できない（[公式ドキュメント](https://learn.microsoft.com/ja-jp/azure/postgresql/security/security-access-control)）。
方針方式にしておけば Azure / RDS / Cloud SQL / 自宅サーバーで同じ SQL が動き、
`pg_policies` を見れば「誰が何を横断できるか」が一覧できる。

## 2. 拡張の許可リスト（**マイグレーションの前に**）

Azure PG は `CREATE EXTENSION` できる拡張をサーバー パラメーター
`azure.extensions` で制限する。`migrations/005_corpus_chunk.sql` が
`CREATE EXTENSION IF NOT EXISTS vector` を実行するので、**マイグレーションより先**に
許可リストへ入れる。

```bash
az postgres flexible-server parameter set \
  --resource-group "$RG" --server-name "$SERVER" \
  --name azure.extensions --value vector,pg_trgm
```

確認:

```sql
SHOW azure.extensions;
-- 例: azure_ai,pg_diskann,pg_trgm,vector
```

`vector` という名前は pgvector の拡張名そのもの（バイナリ名も `vector`）。
`IF NOT EXISTS` が付いていても、許可リストに無いとエラーになる。

## 3. 接続文字列

Azure PG は **TLS 必須**。管理者のログイン名は `<admin>@<server>` 形式。

```bash
# .env（抜粋）
DATABASE_URL=postgres://systivra_app@my-pg-server.postgres.database.azure.com:5432/systivra?sslmode=require
```

worker は別ロールを使う（`roles.sql` の 3 ロール構成）:

```bash
DATABASE_URL=postgres://systivra_scheduler@my-pg-server.postgres.database.azure.com:5432/systivra?sslmode=require
```

- `sslmode=require` を**明示**する。未指定だと sqlx は `prefer` で交渉し、
  ある日平文にフォールバックしうる。
- `sslmode=verify-full` を使う場合は root 証明書のパスを `sslrootcert` で渡す。
- 接続プールは API / worker それぞれ最大 16。Azure の SKU 別上限を超えない。
  Azure の上限は SKU に対して自動設定されるため、**サーバー パラメーターの
  `max_connections` は変更しない**（下げると予約接続を圧迫する）。

## 4. バックアップ / PITR（Azure 側の機能を使う）

| 観点 | ローカル構成 | Azure PG |
|---|---|---|
| バックアップ | `scripts/backup.sh`（pg_dump 毎日） | 自動スナップショット（毎日）+ WAL |
| PITR | `scripts/pitr-drill.sh`（自前クラスタで archive_mode） | プラットフォームの PITR |
| 保持期間 | `BACKUP_RETENTION_DAYS` | 7〜35 日（作成時または後から設定） |
| エクスポート | ローカルファイル | **Azure のバックアップは書き出せない** |

### 論理バックアップ（`scripts/backup.sh`）

PG16 のクライアントを使い、原本文書も含む 1 世代をまとめて保存する。
[Azure CLI の Blob 操作](https://learn.microsoft.com/en-us/cli/azure/storage/blob) を使う例:
実行環境の ID で対象コンテナーへの書込み・読取りが可能なことを確認し、
暗号鍵、PG 接続情報、原本ディレクトリは別途安全に設定する。

```bash
export BACKUP_AZURE_ACCOUNT=myaccount BACKUP_AZURE_CONTAINER=backups
export BACKUP_UPLOAD_CMD="$PWD/scripts/upload-azure-backup.sh"
./scripts/backup.sh
```

フックはシェル文字列ではなく、完了したディレクトリを引数に 1 個だけ取る実行ファイル。
暗号化していない世代は拒否する。UTC 世代名を接頭辞にして暗号化ダンプ、暗号化原本、件数表を
転送し、各ファイルを再取得してバイト照合してから manifest を最後に転送・照合する。
照合用の一時容量を 1 世代分確保する。失敗した場合はローカル世代を保全し、部分転送の世代を
復旧候補から外す。CLI 失敗時は Blob ごとに存在確認から再試行する
（`BACKUP_AZURE_RETRIES` は追加 0～5 回、既定 2 回、待機 2 秒から倍増）。
転送を再開するには、再度バックアップを作成せず、同じ世代を指定して実行する。

```bash
./scripts/upload-azure-backup.sh "$BACKUP_ROOT/20261213T040000Z"  # 保全した対象世代を指定
```

同名の Blob は上書きせず、再取得した内容と暗号化済みのローカル世代が完全に一致した場合のみ
次へ進む。異なる場合はその場で停止し、保管先・世代・実行履歴を確認する。
`Azure verified generation=… verified_at=…` の出力を転送確認時刻として記録し、復旧点には
その世代の `captured_at` を用いる。定期的に 1 世代を別環境へ再取得し、
[復旧訓練](../../docs/phase8/operations.md#2-復旧訓練) を実施する。テスト用の転送先での
照合は実際の Azure 認証・ネットワーク・保持設定の検証を代替しない。

### 物理バックアップ / PITR

Azure の自動バックアップを使う。`archive_mode` / `archive_command` は
**Azure では設定できない**（自前クラスタの `pitr-drill.sh` がやっていたこと）。
代わりに:

```bash
# 指定時刻へ復元（**新しいサーバー**ができる。元のサーバーは上書きされない）
az postgres flexible-server restore \
  --resource-group "$RG" --name "$SERVER-restored" \
  --source-server "$SERVER" --restore-time "2026-11-08T14:00:00Z"
```

- 早い復元: Fast Restore（スナップショットから、WAL 再生なし）
- 別リージョン: Geo Restore（geo 冗長バックアップの設定が必要。**作成時のみ設定可**）
- 保持期間: `az postgres flexible-server update --backup-retention <7..35>`

### RPO を分けて書く

| 対象 | RPO |
|---|---|
| Azure プラットフォーム PITR | DB のみ。復元可能時刻と運用実績で判断 |
| `scripts/backup.sh` の論理バックアップ | 正常終了し、原本と照合できた最終世代 |

DB だけが新しい時点へ戻っても、対応する原本がなければ復旧できない。サービス全体の復旧点は
DB・原本・必要な設定がそろい、照合できる時点。未確認のまま受付を再開しない。

## 5. HA と複数プロセス

- Azure PG の **zone-redundant HA** は DB のフェールオーバーのみ。
  API / worker は引き続き単一プロセス（`docs/phase8/operations.md` §10 の
  「マルチノード未実装」は変わらない）。DB が冗長でもアプリは落ちる。
- worker が複数いる構成は **job の `FOR UPDATE SKIP LOCKED` と心拍で二重実行を
  防ぐ**設計になっている（`docs/phase8/operations.md` §9）。Azure でも同じ。

## 6. `verify-db.sh` は Azure で実行しない

`scripts/verify-db.sh` は**一時 DB を作って drop する**。マネージド インスタンスで
実行すると実のデータベースの建銷になり、課金とゴミが残る。空 DDL の検証は
ローカル（またはコンテナ）の PostgreSQL で行う。

```bash
# ローカル / コンテナの PG で実行
PGHOST=localhost PGUSER=postgres ./scripts/verify-db.sh
```

`roles.sql` の**適用だけ**を Azure で行うことは問題ない（マイグレーション後の
権限設定が目的）:

```bash
PGPASSWORD=... psql -h "$SERVER.postgres.database.azure.com" -U "admin@$SERVER" \
  -d systivra -v ON_ERROR_STOP=1 -f deployment/postgres/roles.sql
```

## 7. 組み込み接続プールを使ってはいけない

Azure PG のポータルに「接続プール」があるが、**トランザクション プーリングを
有効にしてはならない**。`SET LOCAL app.project_id` はトランザクション境界で
効く設定で、セッションを別のクライアントに使い回されると**プロジェクト境界が
別セッションに漏れる**。RLS が意味を失う。

プールを使う場合は:
- プールを経由しない**専用の接続**を使う、または
- `pgbouncer` を `session` モードで自前運用する（`transaction` モードは不可）

## 8. デプロイ順序（まとめ）

1. サーバー作成（PostgreSQL 16.x のみ、TLS 有効、保持期間を設定。geo 冗長は**作成時のみ**）
2. `azure.extensions` に `vector,pg_trgm` を追加
3. 新規 DB / 既存 DB とも、接続先と `./scripts/verify-pg16.sh systivra` の結果を確認し、権限のある管理者で `./scripts/migrate-catchup.sh systivra` を実行する（未適用 DDL を順に適用し、最後に `deployment/postgres/roles.sql` を適用）。既存 DB は API / worker を停止し、バックアップを取ってから行う。
4. 旧 DB で適用記録がない場合は、現物とバックアップで適用履歴を照合してから `--adopt-legacy-through=<最後の適用版>` を指定する。スクリプトは未記録を自動適用済みとみなさない。
5. `DATABASE_URL` を `?sslmode=require` 付きで API / worker に設定
6. `scripts/backup.sh` を定期実行（`BACKUP_UPLOAD_CMD` で Blob へ）
7. PITR は Azure の自動バックアップに任せる（`pitr-drill.sh` は手順の訓練用）

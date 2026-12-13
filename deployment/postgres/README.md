# PostgreSQL 16 の初期化・更新

Fumishiru の対象は **PostgreSQL 16 + pgvector + pg_trgm**。開発用 Compose と CI も 16 系で実行する。
Compose のデータパスは /var/lib/postgresql/data、ホスト公開はループバックに限定する。
本番は認証・TLS・バックアップを別途設定する。[Azure の例](../azure/README.md)も参照。

## 新規環境

[README の開発環境手順](../../README.md#compose-で起動)に従い、空の PG16 ボリュームで起動する。
最初の起動だけ、10-apply-migrations.sh が migrations の SQL を順に適用し、最後に roles.sql が権限を設定する。
Compose は API と scheduler の実ロールで [共通 SQL](../../crates/store/src/readiness.sql) を実行する。
PG16、導入済み拡張、解析世代と一時表、Graph のビュー・関数、各ロールの権限を検査する。
API の /healthz は生存確認のみ。/readyz は同じ SQL が API ロールで通るまで 503。
worker は scheduler ロールでの確認に失敗するとジョブを取得せず終了する。更新・権限適用後に再起動する。

## 既存 PostgreSQL 16 のスキーマ更新

1. [切替前の確認](../../docs/operations/knowledge-only-upgrade-ja.md) に従い、受付・API・worker・管理作業を止める。
2. 停止後に DB、原本文書、アプリ設定を保全し、[隔離復旧訓練](../../docs/phase8/operations.md#2-復旧訓練)
   で運用構成に合わせて RESTORE_MODE=pg-only または graph を指定し、元の世代の照合と現行版への移行を確認する。既存ボリュームは削除しない。履歴未記録時は
   実際の適用履歴を確認できた版だけを指定する（例: `RESTORE_MODE=pg-only RESTORE_ADOPT_LEGACY_THROUGH=033`）。
3. 接続先を確認して、管理権限を持つ接続で次を実行する。

```sh
export PGHOST=127.0.0.1 PGPORT=15432 PGUSER=postgres
./scripts/verify-pg16.sh systivra
./scripts/migrate-catchup.sh systivra
# 初回ログインより前に、旧バックアップに無い当月以降の監査領域を追加する。
psql -X -v ON_ERROR_STOP=1 -d systivra -f deployment/postgres/prepare-audit.sql
```

監査領域の準備は、移行と権限更新の成功後に限り実施する。保存期限を指定せず、旧監査を削除しない。
初回は DDL 全体と適用台帳を同一トランザクションで実行する。既存環境では一つの DDL ファイルと適用台帳は同じトランザクションで更新され、失敗時はそのファイルの変更が残らない。
履歴が欠ける旧 DB は自動更新しない。実際に適用済みであることを照合できた場合だけ、たとえば
`--adopt-legacy-through=033` を指定する。適用履歴が不明な場合は、推測して補わない。

## PostgreSQL 18 など別メジャーから移行する場合

**既存の PG18 ボリュームを PG16 にマウントしない。既存ボリュームを削除しない。**
物理データはメジャーをまたいで互換ではない。新しい PG16 インスタンスと別ボリュームを用意し、
移行元のネイティブなバックアップと原本を保全する。新しい PostgreSQL から古い PostgreSQL への
論理復元は保証されない（[PostgreSQL 公式の pg_dump 互換性説明](https://www.postgresql.org/docs/16/app-pgdump.html)）。
実データでは、移行元に合ったツールでエクスポートし、PG16 で初期化した隔離 DB にデータを
検証・調整して取り込む。スキーマ、拡張、件数、原本ハッシュ、旧版証拠、権限、検索、Graph を
照合し、未成功のまま接続先を切り替えない。この手順は自動ダウングレードを提供しない。

## 受入

`scripts/verify-pg16.sh` はサーバーの主バージョンと拡張の利用可否を読み取り専用で確認する。
`scripts/verify-db.sh` と `scripts/verify-db-upgrade.sh` は、専用の使い捨て PG16 のみで実行する。
初回処理・既存更新はいずれも DDL の前に同じ PG16 検査で停止できる。管理用の
`verify-db.sh` / `verify-db-upgrade.sh` では `PGHOST=127.0.0.1` など隔離したローカルの
接続先を明示する。自分で作成したランダム名と OID が一致した DB だけを終了時に片付ける。
作成拒否時や識別子が異なるときは削除しない。既存の業務用クラスタでは実行しない。
空 DB、既存スキーマの更新、再実行、権限、DDL のロールバックを別々に確認する。

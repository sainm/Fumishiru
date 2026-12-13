# Phase 8 運用手順（復旧・SSO・セッション・レート制限）

対象: 単一 API / worker / PostgreSQL / Neo4j の開発・検証環境。  
正本の受入値は [`acceptance.md`](acceptance.md)。

## 初回 OWNER 登録

本番はマイグレーションと権限設定を完了した空の PG16 に管理者が 1 回だけ登録する。
接続先を明示し、TLS と DB 認証は組織の秘密管理設定を使う。API の公開前に実行する。
登録端末には psql と `fumishiru-hash-password`（API イメージ同梱、または
`cargo build --locked --release -p app --example hash_password` の成果物をこの名前で配置）
が必要。開発時のみ未配置なら cargo でビルドする。

```sh
export PGHOST=db.example.internal PGPORT=5432 PGUSER=manager PGDATABASE=systivra
./scripts/bootstrap-owner.sh --database initial-owner MAIN KB01
```

末尾の 3 項目はログイン ID、ワークスペースコード、プロジェクトコード。英数字から始め、
英数字・ピリオド・ハイフン・アンダースコア・@・+ の 96 文字以内で指定する。
パスワードは対話入力（12 文字以上・256 バイト以内）。非対話実行では秘密管理から標準入力で
1 行渡し、コマンド引数やファイルには書き込まない。処理は 1 トランザクションで行い、
利用者・ワークスペース・プロジェクト・所属が既にあれば全体を取り消す。パスワード変更には使えない。
登録後にログインし、対象の所属が OWNER であることを確認する。必要に応じて下記の OIDC 紐付けを行う。

2 人目以降は [ローカル利用者の管理・検索履歴の扱い](local-accounts.md) を参照する。
追加・所属変更・パスワード再設定・停止は管理用 CLI で 1 件ずつ行い、監査の trace_id を確認する。

## 1. バックアップ

```bash
# 接続先と専用ユーザーを設定して実行する。原本は API と同じディレクトリを参照する。
export PGHOST=db.example.internal PGUSER=backup PGDATABASE=systivra
export FUMISHIRU_DATA_DIR=/srv/fumishiru/data BACKUP_ROOT=/srv/backup/fumishiru
./scripts/backup.sh
```

実行条件: PostgreSQL 16 サーバーと同じ 16 系の `pg_dump` / `psql`、Python 3.12 以上、
OpenSSL。専用のバックアップユーザーを使い、全プロジェクトの読み取りを確認する。
`FUMISHIRU_DATA_DIR` は API / worker が実際に使う原本領域を指定する。Compose の
`appdata` はホストの `./data` とは別物である。原本と `BACKUP_ROOT` を重ねない。
PG18 の既存データを PG16 のサーバーで直接起動しない。

出力（`backups/<UTC>/`、manifest v2）:

| ファイル | 内容 |
|---|---|
| `db.pgdump` | `pg_dump --format=custom --no-owner --no-privileges` |
| `originals.tar.gz` | `FUMISHIRU_DATA_DIR` の原本 |
| `counts.tsv` | 保存時点に存在する対象表ごとの件数 |
| `manifest.json` | DB スキーマの確認結果と適用台帳、件数・内容ハッシュ・SHA-256・最終監査/ジョブ時刻・git rev |

ダンプは旧機能の表を含む DB 全体を保存する。件数・主要 9 表の全行ハッシュは
`pg_export_snapshot()` でダンプと同じ時点から取得する。原本の tar は同時点の全版の
object_key / サイズ / SHA-256 と照合する。更新と競合して欠落・不一致がある場合は、
書き込みを止めて再実行する。途中世代は公開しない。旧形式は自動保持整理から除外する。
未完了の一括取込は、同じ DB スナップショットが参照する確定済み一覧 JSON と
登録前の原本もすべてアーカイブから読み直し、プロジェクト・ダイジェストを検証する。
ダンプと同じ時点の参照一覧で原本を選択する。作業中の受付フォルダーや登録されていない
アップロード、設定ファイルは対象外であり、必要なら運用側で別に保存する。
`bulk input not frozen` の場合のみ、古い読取トランザクションを閉じてから新たな時点で再取得する。
既定の待機は 30、60、120 秒。`BACKUP_PREFLIGHT_RETRIES`（追加 0～10 回）と
`BACKUP_PREFLIGHT_DELAY_SEC`（初回 1～300 秒、以後は倍増、上限 300 秒）で変更する。
上限到達時は異常終了する。明細の不備・原本の欠落・ハッシュ不一致は待たずに停止する。
新規世代では、さらに `resume` でジョブ本体・チェックポイント・索引構築と、存在する場合は
取込明細の件数と全行のハッシュを保存し、復元後に照合する。この項目がない旧 v2 世代は
従来の照合範囲のままであり、中断した取込の再開を証明しない。
バックアップ失敗時は前回の正常世代を保全する。旧方式の再開できないジョブは移行手順に従う。
SHA-256 は破損検知用であり、manifest の真正性を保証しない。信頼できる保管先を使用する。

031 以降の旧版は、作成済みの表だけを版別に照合する。例: 033 には検索実行表と
チャンク関係表はまだない。片方だけの検索実行表、台帳に記録された DDL の欠落、
既知の版の飛び越しは成功扱いにしない。`verified_through` は代表オブジェクトを確認した範囲であり、
欠けている適用台帳の自動補完には使わない。050 はディレクトリ削除時刻、051 は文書更新時刻の列まで検査する。

Neo4j は PG からの導出物なので含めない。復旧時に `graph/rebuild` で作り直す。

**RPO**（2 つある。混ぜない）:

| 対象 | RPO | 手段 |
|---|---|---|
| 論理バックアップ | 原本照合済みの最終成功世代 | この `backup.sh` |
| 物理 / PITR | DB 単体の復元可能時刻 | Azure PG の自動バックアップ（WAL アーカイブ） |

`BACKUP_ENCRYPTION_KEY` で AES-256-CBC 暗号化、`BACKUP_RETENTION_DAYS` で保持、
`BACKUP_UPLOAD_CMD` でオフサイトへ渡せる。値は世代ディレクトリを引数に 1 個取る
実行ファイルの絶対パス。従来の引数付きコマンド文字列はラッパーに移す。転送・再取得・
照合の失敗を監視し、ローカル成功だけでオフサイトへの保管完了としない。
DB 単体の PITR が成功しても、原本や設定が欠ける時点はサービスの復旧点にできない。
定期実行は `deployment/systemd/` /
`deployment/launchd/` のテンプレートを使う。

**Azure Database for PostgreSQL を使う場合**（[`deployment/azure/README.md`](../../deployment/azure/README.md)）:

- WAL 常時転送（`archive_mode` / `archive_command`）は **Azure では設定できない**。
  物理バックアップと PITR はプラットフォームの自動バックアップに任せる
  （保持 7〜35 日、`az postgres flexible-server restore` で**新サーバー**に復元）。
- Azure のバックアップ ファイルは**書き出せない**。オフサイト / 論理エクスポートは
  上の `backup.sh` が唯一の手段。`BACKUP_UPLOAD_CMD` の宛先に Azure Blob を指定する。
- `azure.extensions` に `vector,pg_trgm` を入れてからマイグレーションを流す。
- `sslmode=require` を `DATABASE_URL` に明示する。組み込み接続プールの
  トランザクション プーリングは**有効にしない**（`SET LOCAL app.project_id` が
  セッションをまたいで漏れ、RLS が無意味になる）。

## 2. 復旧訓練

CI では 036・現行の暗号化済み世代を PG 単独と Neo4j 併用の両方で復元する。一方が失敗しても他方を検査し、
いずれかが失敗すれば不合格とする。署名付きアップロード URL は相対パスを使用し、
Docker が割り当てた一時ポートと同じオリジンでのみ受け付ける。

中断再開の試験には同じビルドの worker を使う。以下は隔離した一時 PG16 のみを作成する。
実データの復元時に、保留した既存ジョブを試験目的で動かしてはならない。

```sh
FUMISHIRU_DRILL_WORKER="$PWD/target/debug/fumishiru-worker" python3 scripts/test_backup_integrity.py -v
```

現行版の試験では日本語 DOCX 2 件と不備 1 件を固定し、1 行目とチェックポイントの確定後に
worker を強制終了する。暗号化・別 DB への復元後、受付フォルダーなしで同じジョブを再開し、
1 行目の文書 ID・版 ID・子ジョブ ID の不変、2 件の解析完了、不備の保持、二重登録なしを検査する。
環境変数を省略した試験はダンプ・原本の整合性検査であり、worker 再開の検証にはならない。

Docker、curl、Python 3.12 以上、OpenSSL と信頼できる v2 世代を使用する。
暗号化時は `BACKUP_ENCRYPTION_KEY` を秘密管理から渡す。本番アカウントや SSO は使わない。
旧形式の世代は保全して別環境で手動復元する。

```bash
# 実際の世代名を指定し、運用する構成に一致する方を選ぶ。
RESTORE_MODE=pg-only ./scripts/restore-drill.sh "$BACKUP_ROOT/20261213T040000Z"
RESTORE_MODE=graph ./scripts/restore-drill.sh "$BACKUP_ROOT/20261213T040000Z"
# 旧環境が台帳未記録、かつ 033 までの適用記録を別に確認した場合だけ:
RESTORE_ADOPT_LEGACY_THROUGH=033 ./scripts/restore-drill.sh "$BACKUP_ROOT/20261213T040000Z"
```

1. DB ダンプと原本アーカイブのファイル名、バイト数、SHA-256 を復号前に確認する。
2. 新しい Docker ネットワークと PG16、API と worker を使用する。投影有効時のみ Neo4j を作成する。既存の PGHOST、
   NEO4J_URI や稼働中 API は使わない。API はローカルの一時ポートのみ公開する。
   現行ソースをビルドするか、現行の初期登録用ハッシュツールを含む検証済みイメージを
   `RESTORE_API_IMAGE` で指定する。
3. ロールを先に用意し、旧版のまま DB と全原本を復元・照合する。照合後に限り隔離したコピーを
   現行版へ移行し、権限の再適用と API・scheduler の互換性を確認する。台帳未記録時の
   採用可能な版は 031/033/035/036。履歴不明なら止める。全セッションを失効し、
   RLS、文書帰属、FTS、根拠との結合を確認後、訓練先だけに一時 OWNER を作成する。
4. ログイン前に監査の当月以降の分区を補完する（削除なし）。PG 単独では有効な各プロジェクトの PG 構造件数を記録し、投影は disabled、差異率は未測定とする。graph（省略時の既定）では全有効プロジェクトごとに graph/rebuild の切替完了、ノード・関係の件数と
   drift 0 を確認する。失敗時は直ちに停止する。既存の投影を削除する操作はない。
5. 隔離コピーの既存ジョブを一時保留にし、専用プロジェクトだけに worker の動作確認用の
   文書を追加する。復元した現行・旧版の原本を状態別に各 1 件（存在時）API 経由で照合する。
   新規の日本語 DOCX を改版し、両版の検索・引用段落・原本一致を確認する。全原本の照合は
   手順 3 の検査であり、ここで文書全件を再解析するわけではない。
6. 既定では作成物を終了時に破棄する。調査時の `KEEP=1` は API 以外のコンテナ、展開済み
   平文データとネットワークを残すため、表示された識別子を記録し調査後に必ず片付ける。
   成功時の `data/phase8/restore-drill.json` には DB 起動から検証までの秒数を記録する。
   旧方式の 5.20 秒は現行の復旧目標値ではない。drill_elapsed_sec は事前照合・復号・イメージ準備を含む。異地からの取得、運用承認、切替、利用者確認を含むサービス全体の復旧時間は別途記録する。

### 本番の復旧手順

1. 受付・API・worker・管理ジョブを停止し、元環境を保全する。切替前に上記の隔離訓練に合格する。
   本番でも**別の新規 PG16 環境**を用意する。既存 DB への上書き、未確認世代の利用は禁止。
2. 接続先（PGHOST・PGPORT・PGUSER・PGDATABASE）を新しい空 DB に設定し、`BACKUP_DIR` を
   信頼できる 1 世代の絶対パス、`RESTORE_STAGE` を新規で作成する保護領域の絶対パスに指定する。
   暗号鍵は秘密管理から渡す。次の各処理が失敗した場合は作業を止め、対象 DB を切り替えない。

```bash
set -euo pipefail
umask 077
: "${PGHOST:?}" "${PGPORT:?}" "${PGUSER:?}" "${PGDATABASE:?}" "${BACKUP_DIR:?}" "${RESTORE_STAGE:?}"
./scripts/verify-pg16.sh "$PGDATABASE"
mkdir -m 700 "$RESTORE_STAGE"
encrypted="$(python3 scripts/backup_integrity.py preflight "$BACKUP_DIR")"
for part in db.pgdump originals.tar.gz; do
  if [ "$encrypted" = 1 ]; then
    openssl enc -d -aes-256-cbc -pbkdf2 -pass env:BACKUP_ENCRYPTION_KEY \
      -in "$BACKUP_DIR/$part" -out "$RESTORE_STAGE/$part"
  else
    cp "$BACKUP_DIR/$part" "$RESTORE_STAGE/$part"
  fi
done
# scheduler_scope 等の RLS 方針が参照するロールを、復元前に作成する。
psql -X -v ON_ERROR_STOP=1 -1 -f deployment/postgres/roles.sql
pg_restore --exit-on-error --no-owner --no-privileges -d "$PGDATABASE" "$RESTORE_STAGE/db.pgdump"
psql -X -v ON_ERROR_STOP=1 -1 -f deployment/postgres/roles.sql
python3 scripts/backup_integrity.py compare "$BACKUP_DIR" --database "$PGDATABASE" \
  --originals "$RESTORE_STAGE/originals.tar.gz"
# 台帳未記録のときだけ、隔離訓練で確認した --adopt-legacy-through=... を末尾へ加える。
./scripts/migrate-catchup.sh "$PGDATABASE"
# 監査の当月分区がなければ初回ログインも失敗する。保持期限を適用せず補完する。
psql -X -v ON_ERROR_STOP=1 -f deployment/postgres/prepare-audit.sql
psql -X -v ON_ERROR_STOP=1 -c 'UPDATE core.session SET revoked_at=now() WHERE revoked_at IS NULL'
mkdir -m 700 "$RESTORE_STAGE/data"
python3 -m tarfile --filter data -e "$RESTORE_STAGE/originals.tar.gz" "$RESTORE_STAGE/data"
```

3. 復元した原本を API・worker の実行ユーザーだけが必要な範囲で読書きできるように設定し、
   新環境の `FUMISHIRU_DATA_DIR` をその場所に設定する。DB 認証情報と署名鍵を新環境向けに設定し、
   API・scheduler の各接続で `psql -XqAt -v ON_ERROR_STOP=1 -f crates/store/src/readiness.sql` の
   結果がそれぞれ `systivra_app|t`、`systivra_scheduler|t` であることを確認する。
4. 外部受付を閉じたまま API を起動し、正規の管理者が再ログインする。PG 単独では API と worker に GRAPH_PROJECTION_MODE=off を設定し、PG の文書構造を確認する。投影を利用する場合のみ新しい Neo4j を起動し、
   各有効プロジェクトで `POST /api/v1/projects/{pid}/graph/rebuild` の SWITCHED と
   `GET /api/v1/projects/{pid}/graph/stats` のノード数・関係数の一致、drift_rate=0 を確認する。
   **どちらの構成でも**プロジェクト境界、検索、現行版と旧版の根拠・原本を確認し、保留ジョブを点検する。投影有効時の失敗を PG 単独の合格で代替しない。
5. 承認後に worker と受付を再開し、利用者に再ログインを依頼する。復号済みダンプや一時ファイルは
   規程に従い廃棄する。訓練専用の一時 OWNER を本番環境に登録しない。

### 自動検査

専用の非 root 環境で PostgreSQL 16 のサーバー・クライアント、pgvector、pg_trgm、Python、
OpenSSL を用意する。バックアップ検査は 033/036/現行の暗号化取得・転送先の模擬照合・
復元・移行、旧版と現行版の原本、欠損、改変、旧データ保全を確認する。実 Azure 転送とは別の検証。
CI の deployment ではテスト専用 036 と現行版の暗号化世代を生成し、Docker 上の
隔離復旧を両方行う。main への push、PR、または手動実行が対象。実ストレージへの到達性や
本番のデータ量は証明しない。復旧用の API イメージには worker も必要。
PITR は専用クラスタでの DB 検査であり、文書ストレージ込みの復旧時間ではない。

```sh
python3 scripts/test_backup_integrity.py -v
./scripts/pitr-drill.sh
# Docker 対応環境では 036 と現行の両世代で Neo4j・API 連携も実施
FUMISHIRU_DOCKER_DRILL=1 python3 scripts/test_backup_integrity.py -v
```

## 3. SSO（OIDC）

環境変数:

```bash
OIDC_ISSUER=https://idp.example.com
OIDC_CLIENT_ID=fumishiru
OIDC_CLIENT_SECRET=...
OIDC_REDIRECT_URI=https://fumishiru.example.com/api/v1/auth/oidc/callback
OIDC_PROVIDER_LABEL=SSO
OIDC_ROLE_MODE=directory
```

- `OIDC_*` を 1 つも設定しなければパスワードログインのみ。
- 一部だけ設定すると API は起動に失敗する（無効のまま動く事故を防ぐ）。
- **権限の設定元を決める**：既定の `directory` は有効なプロジェクト 1 件でのみ、既存の同期所属をグループにより再評価する。ログイン自体は新規所属を作らない。SCIM の明示的なグループ割当と手動付与を区別する。
- **複数プロジェクトで手動付与する場合**：所属を棚卸しし、手動管理する既存の所属と Owner を確認する。グループ同期を停止し、`OIDC_ROLE_MODE=manual` を設定して API を再起動する。紐付け済みで有効な所属が 1 件以上あり、すべて MANUAL の場合に限りログイン可能。OIDC の groups で付与しない。未所属・混在時は `role_configuration` を確認し、管理者が所属を見直す。同期失敗から手動モードへの自動切替はない。この変数は OIDC ログインの設定であり、別途有効にした SCIM のアカウント停止は引き続き全体に適用される。
- **Entra ID などのグループ連携**：署名検証後の `groups` 配列を、完全一致する `OIDC_ISSUER` とグループの不変 ID（Entra ID の場合はオブジェクト ID）の組で解決する。表示名には依存しない。SCIM グループ作成時、OIDC 設定があり `externalId` を明示した場合にのみ当該 issuer と対応付ける。表示名だけの登録、OIDC 未設定時の登録、旧版の `provider='*'` は明示的な SCIM メンバーだけが対象。全 issuer 共通の権限とは見なさない。
- **切替前の確認**：既存の OIDC 連携グループは管理者が `core.external_group` の `id,provider,external_id,role` と IdP の発行元・不変 ID を照合する。旧マッピングのうち対応を確認したものだけ、同期とログインを止めた保守時間に管理者が同一行の `provider` と `external_id` を更新し、`scim_version` を 1 増やす。ID の重複や不明な対応は解消してから再開する。自動変換は行わない。未移行のままでは OIDC だけで付与されたロールを維持できない。表示名変更後のログインも確認する。
- **一覧不明時**：`directory` で `groups` が欠落、不正、または過剰所属通知（`hasgroups`・`_claim_names.groups`）がある場合は `groups_incomplete` で認証を止め、権限の再計算やセッション発行を行わない。外部 URL から追加取得しない。空配列は「所属なし」として扱う。IdP の発行設定を確認し、必要なら対象グループをアプリ単位に限定する。手動所属だけを使う `manual` ではグループ情報を要求しない。
- **手動管理への移行**：各プロジェクトで有効な Owner が `/users` の「権限の設定元」と同期件数を確認する。「ロールを維持して手動管理へ」を選択し、本人・プロジェクト・権限を確認して確定する。最後の Owner も降格不要。API の `preserve_role=true` は現在のロールが確認時と一致し、設定元が SCIM の場合だけ受け付ける。不一致なら再読込する。対象者のすべてのプロジェクトで確認し、緊急用の管理者を確保してからモードを変更する。一つの画面で他プロジェクトの完了までは判定しない。
- 未知の `sub` は自動登録しない。紐付けは管理 SQL:

```sql
INSERT INTO core.external_identity (user_id, provider, subject, email)
VALUES ('<user uuid>', '<OIDC_ISSUER>', '<IdP の sub>', 'user@example.com');
```

- 監査: `auth.sso.login` の SUCCESS / FAILED。`subject` は SHA-256。
- IdP 停止時: `/auth/oidc/start` は 503。パスワードログインは継続する。
- IdP 側で無効化しても、既存セッションは期限（12 時間）まで残る。
  緊急時は下のセッション失効を行う。

## 4. セッション失効

- 通常のログアウト: `POST /api/v1/auth/logout` は DB で失効を確認後、Cookie を破棄して 204。Cookie なし・期限切れも 204。DB の失効未確認は 503（AUTH_LOGOUT_UNAVAILABLE）。通信障害も含め、完了を確認するまで端末を離れず再試行する。
- 全員ログアウト（Cookie 盗難・退職・IdP 侵害時）:

```sql
UPDATE core.session SET revoked_at = now() WHERE revoked_at IS NULL;
```

- 署名鍵のローテーション（`SESSION_SECRET` 変更）はさらに強力で、全 Cookie が無効になる。
  12 時間の期限より先に効かせたいときに使う。
- セッションの期限は 12 時間（絶対）。`SESSION_IDLE_MINUTES` でアイドル期限を追加できる。
  0 または未設定で無効、1〜720 分で有効。それ以外は起動時にエラー。アイドル期限ありの場合、通常要求ごとに最終操作時刻を更新する（SSE の受信のみでは延長しない）。一覧の期限はアイドル期限と絶対期限の早い方であり、既に期限切れの端末は表示・他端末失効件数から除外する。
  worker が期限切れ・失効済みを 7 日後に削除する。
- 利用者は `/security` で自分のセッションを一覧・個別失効・他端末一括失効できる。
- IdP 主導ログアウトは `POST /api/v1/auth/oidc/backchannel-logout`（logout token）。
  052 以降は発行者と `jti` のダイジェストを保存し、セッション失効と同時に確定する。
  503 で DB 更新が未確定なら有効期限内に同じ通知を再送する。既に確定済みの通知は API の
  再起動後も 400 となる。400 には検証失敗もあるため、処理済みか監査・API ログで確認する。
  worker がトークン期限の 1 日後以降に受付記録を掃除する。
- 古い形式の Cookie（session id なし）は 401。アップグレード後は再ログインが必要。

## 5. 認証レート制限

| 環境変数 | 既定 | 意味 |
|---|---|---|
| `AUTH_RATE_LIMIT_CAPACITY` | 10 | バースト許容量 |
| `AUTH_RATE_LIMIT_REFILL_PER_MIN` | 10 | 毎分の補充数 |
| `TRUST_PROXY` | 未設定 | `1` のときだけ `X-Forwarded-For` 先頭を使う |

- 対象: `/auth/login`、`/auth/oidc/start`、`/auth/oidc/callback`。
- 超過: `429 AUTH_RATE_LIMITED` + `Retry-After`（秒）。
- 単一プロセス内のメモリ保持。API を水平分割するとノードごとに別カウント。
- `TRUST_PROXY=1` は、前段のリバースプロキシが `X-Forwarded-For` を
  上書きする構成でのみ使う。直接公開時に有効化すると偽装で回避される。

## 6. セキュリティヘッダ

全 API 応答:

- `X-Content-Type-Options: nosniff`
- `Referrer-Policy: no-referrer`
- `X-Frame-Options: DENY`
- `Permissions-Policy: geolocation=(), microphone=(), camera=()`
- `Strict-Transport-Security` は `SESSION_COOKIE_SECURE=true` のときだけ。

## 7. 監査

| action | 内容 |
|---|---|
| `auth.password.login` | パスワードログインの SUCCESS / FAILED。login_id は SHA-256 |
| `auth.sso.login` | OIDC の SUCCESS / FAILED。subject は SHA-256、reason 付き |
| `auth.logout`・`auth.session.revoked`・`auth.session.others_revoked` | 本人が現在・指定・他の端末を失効。実際の失効件数と照合用ハッシュ |
| `auth.sso.logout`・`auth.sso.frontchannel_logout` | IdP による失効。生の sid は監査に記録しない |
| `local_user.*` | ローカル管理の実行 DB ロール、対象 UUID、権限、失効件数 |
| `knowledge.retrieval_history.read` | プロジェクト全体の検索履歴を閲覧した利用者と返却件数 |
| `project.member.role_changed` | 対象プロジェクトと変更前後の権限・設定元。同一ロールでの手動化を含む |

```sql
SELECT occurred_at, action, result, detail->>'reason'
  FROM core.audit_log
 WHERE action LIKE 'auth.%'
 ORDER BY id DESC LIMIT 50;
```

ログインの成功・失敗とセッション失効はアカウント操作のため `project_id` は NULL。
先頭の所属へ割り当てず、DB / 運用ツールで参照する。プロジェクト操作は対象の ID に記録する。
成功監査とセッションは同時確定し、発行時の `session_sha256` と失効時の
`revoked_sha256` を照合する（UUID の 16 バイト列を SHA-256 化）。監査書き込みだけが
失敗した場合はセーブポイントへ戻して失効を優先する。`session revocation audit unavailable`
を運用ログで検知し、trace_id・実行者・失効件数と DB を照合する。自動再送ではない。
監査は追記専用。SIEM 転送は `scripts/audit-forward.py`（NDJSON）を
`deployment/systemd/fumishiru-audit-forward.timer` などで定期実行する。
送信には HTTPS と `AUDIT_WEBHOOK_SECRET`（本文の HMAC-SHA256）が必要。
HTTP はローカル試験用の 127.0.0.1 / ::1 のみ。リダイレクトには追従しない。
受信側で `X-Systivra-Signature` を検証し、永続化後に 2xx を返す。

**転送状況の確認**：送信先 URL と DB 接続設定を指定し、
`python3 scripts/audit-forward.py --status` を実行する。送信・配信確認の
書き込みなしで、送信先別の `pending`（保有ログの未確認件数）、
`oldest_pending_at`（最古の発生日時）、`oldest_pending_seconds`（経過秒）を返す。
未確認がなければ後二者は null。これは DB に残る行だけの集計で、削除後の
ログは確認できない。転送実行時も終了時点の同じ指標と `forwarded`、`batches`、
`cursor` を返す。失敗時は終了コードと標準エラーを確認する。

systemd / launchd の例は 5 分ごとに `--max-batches 10` を実行する。
`AUDIT_BATCH_SIZE` の既定は 100 件なので、1 回の上限は 1,000 件。
`--once` は 1 バッチ、上限を省略すると空になるまで実行する。最古の経過秒が
連続して増える場合は送信先の処理能力を確認し、転送頻度・上限を調整する。
月次削除は配信状態を自動判定しない。すべての送信先で転送が完了するまでは
`AUDIT_RETENTION_MONTHS=0`（既定、削除しない）のまま運用する。

**037 への更新手順**：タイマーを停止し、`037_identity_delivery.sql` と
`deployment/postgres/roles.sql` を適用する。転送用ロールにはログの SELECT と
`core.audit_delivery_receipt` の SELECT / INSERT、一時表の作成権限が必要。
配信先は URL の SHA-256 で区別する。**受信側で (id, occurred_at) の重複排除**
を有効にする。旧カーソルがある場合は送信先と再送範囲を確認し、最初の 1 回のみ
`python3 scripts/audit-forward.py --once --replay-existing` を実行してから
タイマーを再開する。旧カーソルだけでは取りこぼしを証明できないため、
DB に残る未確認の履歴も送信対象となる。配信確認がある DB で新しい URL を
使う場合、カーソルがなくても明示的な再送指定が必要。確認もカーソルもない
新規構築時は、最初の転送先へ保有ログを送る。別の受信先に履歴を
送れない場合はタイマーを再開せず、保持範囲を管理者と調整する。

正常受信後に (送信先, id, occurred_at) ごとに配信確認を記録する。採番順と
コミット順が異なる場合も未確認行を取得し、カーソルファイルは表示にのみ使う。
受信直後の停止や並列実行では再送がありうる（少なくとも 1 回の配信を目指す方式）。
転送の遅延を監視し、未確認行が残る月は保持期限前に保全する。配信確認の
自動削除はないため、元ログの削除後に管理者が保存方針に従い整理する。

### SCIM（ユーザー / グループ）

`SCIM_BEARER_TOKEN` を設定すると `/scim/v2/Users` と `/scim/v2/Groups` が有効になる。
未設定なら 404。Groups は次の拡張でロールを指定する。

```json
{
  "displayName": "systivra-admins",
  "externalId": "systivra-admins",
  "urn:systivra:params:scim:schemas:extension:role": {"role": "ARCHITECT"},
  "members": [{"value": "<user uuid>"}]
}
```

**一覧の契約**：Users は `userName eq "名前"`、Groups は `displayName eq "名前"` をサポートする。値は JSON 文字列、照合は DB の lower による。未対応の条件は 400（invalidFilter）。`startIndex` は 1 起点、`count` は既定・上限 200、0 は総数のみ。表示名またはログイン ID、次に ID 順で、1 要求内では総数・ページ・所属を同一スナップショットで返す。複数要求間の更新を固定するものではない。

**監査**：`scim.user.created/updated/deleted`、`scim.group.created/updated/deleted` と、実際に権限が変わった場合の `scim.member.role_changed` / `oidc.member.role_changed` は変更と同じトランザクションで確定する。対象 ID・実行元・trace_id、変更の種別に応じて有効状態・権限の前後や人数を記録し、メールアドレス・トークン・リクエスト本文は含めない。権限元はメンバー一覧で確認し、手動変更後はディレクトリの上書き対象外となる。失敗時は trace_id で API ログと照合する。全 SCIM 失敗の監査台帳ではない。

**044 への更新**：ディレクトリ同期を停止し、`044_directory_guard.sql` 適用後に
新 API へ切り替える。Users / Groups とも旧 ETag は引き継がない。GET で最新版を
読み直し、更新・削除には `If-Match`、Bulk の各操作には `version` を渡す。
先行更新があれば 412。内容を再取得して変更を照合し、再送する。条件指定がなくても
サーバーが読み取った版と保存時の版を比較するが、利用者が読む前後の変更までは
検出できない。Bulk は操作単位で確定し、一括ロールバックはしない。

ユーザーの `userName`、グループの `externalId` は更新時に変更しない。
グループを改称する場合は既存の ID に対し `displayName` を更新する。作成済みの
グループへの重複 POST は 409。対象プロジェクトを自動で決められるのは、
削除されていないプロジェクトが全体で 1 件の場合のみ。0 件・複数件の場合は
グループ更新（作成・削除を含む）を 409 で止め、OIDC のロール同期も停止する。
グループごとの複数プロジェクト割り当ては未対応。アカウント停止は全体に適用する。

**050 への更新**：旧 API の同期を停止し、通常のマイグレーションで
`050_directory_tombstone.sql` を適用してから新 API と Web を起動する。
旧版で停止した利用者を削除済みと推測しない。旧版の DELETE も停止として残るため棚卸しする。

- `active=false` は一時停止。所属やユーザー ID を保持し、再有効化できる。セッションと個人アクセストークン（PAT）は失効し、再有効化しても復活しない。
- ユーザー DELETE はディレクトリからの削除。資格情報の失効、パスワードハッシュ・外部 ID 連携の解除、ログイン名の解放、氏名・メールの除去、グループ所属の解除、該当グループの版更新、監査を同時確定する。旧 ID の照会は 404、検索・所属一覧から除外。監査用の旧 UUID と過去の所属行は残すが、権限として利用できない。再登録時は新 UUID になり、連携と所属を新規に設定する。監査・バックアップを含む個人情報の完全消去機能ではない。
- グループの PATCH は `members` の追加（path 省略可・重複排除）、`members[value eq "UUID"]` での個別解除、一覧指定での解除、値なしの `remove` + `path=members` による全解除、`replace` による全置換を区別する。複数操作は指定順。該当する所属の差分と権限を同時確定し、無関係な利用者を再計算しない。


PAT は空の `scopes` のみ従来のユーザー権限で利用できる。限定スコープは
未対応なので、指定済み PAT の利用は拒否する。限定利用が必要な場合、空の
スコープに置き換えず、必要なロールだけを持つアカウントを用意する。
ジョブの SSE は配信バッチごとに所属と認証状態を再確認し、失効時に終了する。
受信だけではセッションのアイドル期限を延長しない。送信開始済みのバッチを
取り消すことはできない。

グループ更新と削除時は、残る SCIM 所属からロールを同一トランザクションで
再計算する。最後のグループが消えても、SCIM 由来の一般メンバーは VIEWER
に戻る（閲覧権限は残る。完全停止にはアカウントの無効化が必要）。
`directory` モードでのログイン時は OIDC の `groups` と明示的な SCIM 所属を合わせて再評価し、
同期に失敗した場合はセッションを発行しない。OIDC のみに由来する権限は
次回ログインで再評価する。自動同期は手動付与と既存 OWNER を上書きしない。
OWNER の異動は事前に別の有効な OWNER を確保してから明示的に行う。

管理画面 `/users` からの手動変更は有効な OWNER のみ。052 以降は更新要求に
`expected_role` と `expected_role_source` が必要。確認後に内容が変わった場合は
409 で保存を中止し、最新の一覧を確認し直す。最後の有効な OWNER を
降格する操作は拒否する。変更と同時に `project.member.role_changed` として
実行者・対象・変更前後のロール・trace_id を記録する。IdP 側でのアカウント
無効化はこの手動変更の保護と別のため、緊急用の管理者を確保しておく。

### IAM の再確認（検証専用）

- `cargo build -p api --bin fumishiru-api` の後、PG16（vector・pg_trgm を導入済み）の bin を PATH に追加し、一般ユーザーで `python3 scripts/check-iam-local.py` を実行する。別のビルド先は `IAM_API_BIN` に指定する。OpenSSL が必要。既存 DB ではなく都度作成する一時クラスタとローカル模擬 IdP で、201 件のページング、グループ増減・再送、停止と再雇用、グループ改称・所属不明、最後の Owner の手動化、2 プロジェクトでのログイン、端末別の失効と監査の帰属を検証する。加えて、ロール変更の競合、検索履歴の本人限定、ログアウト受領のロールバック・再送と再起動、ローカル利用者の作成・所属変更・再設定・停止を確認する。実際の企業 IdP 接続試験は別途行う。
- Web 起動後に `apps/web` で `WEB_BASE=http://127.0.0.1:15173 CHROME_BIN=/path/to/chrome node scripts/ui-check-iam.mjs` を実行する。API はブラウザー内で置き換え、一覧の再試行、手動変更の事前確認と取消、他端末の失効を確認する。

### PITR

```bash
./scripts/pitr-drill.sh
```

専用の一時クラスタで `archive_mode` + WAL アーカイブを作り、ベースバックアップ後の
変更を「指定時刻より前」と「最新 LSN」の両方へ復元する。システムの PostgreSQL には
触れない。**復旧手順そのものの訓練**として価値がある（RTO の実測を含む）。

自前クラスタと同じ設定（`wal_level=replica`、`archive_mode=on`、`archive_command`、
`restore_command`）を本番 PG に適用できるのは**自宅 / コンテナの PostgreSQL だけ**。
マネージド PG では設定権限が無い:

| 環境 | 物理バックアップ / PITR |
|---|---|
| 自前 PostgreSQL | `pitr-drill.sh` の構成をそのまま適用 |
| Azure Database for PostgreSQL | プラットフォームの自動バックアップ + `az postgres flexible-server restore`（Fast Restore / Geo Restore） |
| Amazon RDS | 自動バックアップ + `aws rds restore-db-instance-to-point-in-time` |

Azure / RDS では、**プラットフォーム側の PITR を使う復旧手順**を別途訓練する
（復元先は新サーバーになる点が自前クラスタと違う）。

### 監査ログの保持期間

`core.audit_log` は**月次パーティション**で、保持期間は `DELETE` ではなく
**分区の DROP** で実現する。追記専用（app / worker から UPDATE / DELETE を剥がす）
という約束を崩さずに済み、VACUUM も要らない。

```bash
# 0 は「消さない」（既定）。過去を消し始めるのは明示的に選ばせる。
AUDIT_RETENTION_MONTHS=60
AUDIT_PARTITION_AHEAD_MONTHS=12
```

worker が起動時 + 24 時間ごとに `core.maintain_audit_partitions(retention, ahead)` を
呼ぶ。関数は `SECURITY DEFINER` で、対象を `audit_log_YYYYMM` に限定し、
`systivra_scheduler` にだけ EXECUTE を渡す（app からは呼べない）。

- 落とすのは**丸ごと期限切れの月**だけ。当月・先月には触れない。
- 同時に**先の月を補う**。002 のコメントが「運用ジョブが毎月追加する」と
  書いていた部分の実装で、24 か月後に INSERT が失敗する穴を塞ぐ。
- 実測（`scripts/verify-db.sh`）: 期限切れ分区の DROP / 実削除 /
  `retention=0` で何も消えない / app から呼べない、の 4 点。

## 8. インシデント時の最小手順

1. Cookie 盗難の疑い: `UPDATE core.session SET revoked_at=now()` → 全員再ログイン。
2. 総当たり: 429 の `Retry-After` と監査の FAILED を確認。必要なら
   `AUTH_RATE_LIMIT_CAPACITY` を下げて再起動。
3. IdP 侵害: `OIDC_*` を外して再起動（パスワードログインのみ）→ 紐付けと監査を確認。
4. DB 破損: 上の復旧手順。復元後は全セッション失効済み。

## 9. ジョブの異常終了と回収

開発用 Compose の診断は `./scripts/doctor.sh`（Neo4j 投影時は `--graph`）。
worker のヘルスチェックは 10 秒間隔で scheduler の接続と権限を確認する。個々のジョブの
完了保証ではないため、失敗件数・待ち時間も確認する。Neo4j の日次ドリフト点検は別タスクで
1 プロジェクトずつ実行し、1 件 15 秒で打ち切る。点検失敗だけでは取込を止めない。

worker が落ちると `core.job` の行は `RUNNING` のまま残る。worker は起動直後と
毎ティックの先頭で心拍切れを回収するので、通常は**手で触らない**。

```bash
# 心拍が古い RUNNING を確認（WORKER_STALE_SEC 既定 15 秒）
SELECT id, kind, attempt, max_attempts, heartbeat_at
  FROM core.job WHERE status = 'RUNNING'
 ORDER BY heartbeat_at NULLS FIRST;
```

回収の規則:

| 状態 | 動作 |
|---|---|
| 心拍切れ + 取消要求あり | 残り回数によらず `CANCELLED`。再実行しない |
| 心拍切れ + `attempt < max_attempts` | `QUEUED` に戻して再実行（`attempt` はクレーム時に +1） |
| 心拍切れ + `attempt >= max_attempts` | `FAILED` / `error.code = WORKER_HEARTBEAT_LOST` で**止める** |
| 心拍が新しい | 触らない（生きている job を奪わない） |

回収は `core.job_event` にも残る。`/api/v1/jobs/{id}/events` を見れば、状態だけが
変わった理由まで追える（静かな状態書換えにしない）:

| 回収種別 | イベント |
|---|---|
| `QUEUED` に戻す | `progress` / `status=QUEUED`, `phase=RECOVERED`, `reason=stalled_heartbeat` |
| `FAILED` で止める | `error` / `status=FAILED`, `code=WORKER_HEARTBEAT_LOST`, `attempt` / `max_attempts` |

回収の対象は `DOCUMENT_PARSE`、`BULK_IMPORT`、`INDEX_BUILD`、`GRAPH_REBUILD` に限定する。旧機能のジョブは再取得・再キューしない。
隔離した評価用 DB でのみ `PGDATABASE=<db> python3 scripts/job-recovery-eval.py` を実行する。空入力の解析ジョブは再取得後に失敗するため、回収の成否は試行回数とイベントで判定する。実データを使った手動での状態変更はしない。
一括取込の再開点と旧受付の移行は [運用手順](../operations/bulk-import-ja.md) を参照する。

処理中は worker が `WORKER_STALE_SEC / 3` 間隔で心拍を打つ。これが無いと、
`WORKER_STALE_SEC` を超える長い job を別 worker が「落ちた」と見なして
**同じ job を二重に実行**する。

監視対象は、知識庫の取り込み・解析・索引ジョブ。旧機能のジョブは新 worker で実行しない。
既存データを維持する更新方法は [PG16 の運用手順](../../deployment/postgres/README.md) を参照する。

## 10. 既知の制約

- マルチノード / HA は未実装。レート制限・セッション失効は単一 API 前提。
- PITR は訓練スクリプトで実測済み。自前 PG では同じ設定を本番に適用できるが、
  マネージド PG（Azure / RDS）では設定権限が無く、プラットフォームの PITR を使う
  （[`deployment/azure/README.md`](../../deployment/azure/README.md) §4）。
- Neo4j Community はオンラインバックアップを持たない。復旧は PG からの再構築。
  新しい隔離環境での全件グラフ再構築は、現行版の訓練結果で判定する。
- SAML は未実装。SCIM の Bulk / PATCH は実装済みの操作・属性の範囲で利用する。
- パスワードログインの無効化（OIDC 専用強制）は未実装。

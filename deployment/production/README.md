# 社内向け本番候補の構築と切替判定

この構成の対象は **非公開の単一ホスト、既設の PostgreSQL 16、永続原本領域** です。
PostgreSQL の文書構造を使い、Neo4j への投影は行いません。高可用化、公開インターネット、
外部ロードバランサー経由の接続は未検証です。以下は受入用の手順で、導入済みの証明ではありません。
**開発用 docker-compose.yml と重ねないでください。** 本書のコマンドはリポジトリ直下で実行します。

## 1. 先に用意するもの

- 対象コミットから API/worker 共通イメージ（deployment/docker/Dockerfile）と Web イメージ
  （apps/web/Dockerfile）を作成し、承認済みダイジェストに固定します。runtime ディレクトリも同じ版に固定し、管理者だけが変更可能にします。
- 社内 DNS、社内 CA の Web 証明書と PostgreSQL サーバー証明書、アクセス元を限定した防火壁が必要です。
  利用者が接続するのは Web の HTTPS/443 のみです。独立した専用ホスト・専用 Docker ネットワークにし、API/8080 と worker を公開しません。
  Docker が転送する通信にも接続制限を適用します。プライベート IP にバインドするだけではアクセス制御になりません。
- PostgreSQL 16（pgvector、pg_trgm）の DB 名は systivra、ポートは 5432。接続元を限定して
  TLS、SCRAM 認証を必須にし、trust 認証は使用しません。サーバー名と CA の両方を検証します。
  所有者・バックアップ担当・アプリ・scheduler の権限と認証情報を分けます。
- API と worker が使う原本領域は同じファイルシステム。自動作成せず、マウント先、期待する永続領域 ID、
  UID/GID 10001 の読み書きと空き容量を確認します。空の新規領域だけ、管理者が発行した ID 一行を
  ルートの .fumishiru-volume-id に保存し、台帳に別途記録してください。既設・復旧時は DB と原本を先に照合し、
  正しい領域であることを確認した上で台帳と照合します。誤接続を隠すための ID 上書きは禁止です。

### 設定値と秘密ファイル

次の値は環境ごとに承認した設定からシェルに export します。暗黙の .env を読まないようにします。
変数には鍵・パスワードそのものを入れません。

| 変数 | 内容 |
|---|---|
| FUMISHIRU_APP_IMAGE / FUMISHIRU_WEB_IMAGE | 承認済みのイメージ識別子（それぞれ @sha256:… まで固定） |
| FUMISHIRU_FQDN / FUMISHIRU_BIND_IP | 社内の小文字 DNS 名（ポートなし）と割当済み RFC1918 IPv4。隔離試験のみ 127.0.0.1 も可 |
| FUMISHIRU_PG_HOST | 既設 PG16 の証明書と一致する DNS 名 |
| FUMISHIRU_ORIGINALS / FUMISHIRU_VOLUME_ID | 永続原本領域の絶対パスと台帳の領域 ID |
| FUMISHIRU_MIN_FREE_MIB | 既定 1024。取り込み量・同時処理数・運用余裕に合わせる |
| FUMISHIRU_SECRETS_DIR | ソースツリー・原本領域の外にある、秘密管理基盤から配布した絶対パス |
| SESSION_IDLE_MINUTES | 1～720 分。既定 60。無効化不可 |

秘密ファイルはホスト上のアクセスを制限し、コンテナ側は UID 10001 で読み取り可能にします。
Compose のローカルファイル方式は秘密の暗号化保管や自動更新を提供しません。
秘密の値は空白だけの行・改行・制御文字を含まない一行で、秘密管理基盤で生成します。

| ファイル名 | 用途 |
|---|---|
| api_password / worker_password | 順に systivra_app / systivra_scheduler の異なる高強度パスワード、各 16 バイト以上 |
| session_key | セッション用の独立した乱数 32 バイト以上 |
| pg_ca.pem | PG16 サーバー検証用の信頼済み CA |
| web_certificate.pem / web_key.pem | Web の証明書チェーンと対応する専用秘密鍵。無人起動用のため鍵へのアクセスを厳格に制限 |

秘密値は起動時にコンテナ内で読み込みます。プロセス環境や診断ダンプへのアクセスも制限してください。
更新後は対象コンテナを再作成し、証明書の期限とサインインを再確認します。

## 2. 投入前の DB と認証の準備

既存環境は先に[切替前の確認](../../docs/operations/knowledge-only-upgrade-ja.md)を実施し、
書き込みを止めて DB・原本・設定を同一時点で保全します。別ホストの隔離環境で
[暗号化バックアップの復旧](../../docs/phase8/operations.md#2-復旧訓練)を実施し、照合成功まで切り替えません。

~~~bash
# PGUSER、PGSSLROOTCERT、PGPASSFILE は管理者用の安全な設定から取得する。
unset PGHOSTADDR PGSERVICE PGSERVICEFILE PGOPTIONS
export PGHOST="$FUMISHIRU_PG_HOST" PGPORT=5432 PGDATABASE=systivra PGSSLMODE=verify-full
./scripts/verify-pg16.sh systivra
./scripts/migrate-catchup.sh systivra
psql -X -v ON_ERROR_STOP=1 -f deployment/postgres/prepare-audit.sql
~~~

旧台帳の欠落時には自動採用しません。[DB 移行](../postgres/README.md)を確認してください。
移行で作成された各稼働ロールのパスワードは DBA が安全な経路で設定し、上記各ファイルとの一致を確認します。
DB 所有者の認証情報はコンテナには渡しません。監査パーティションは初回ログイン前に今月・先の月まで用意します。
既存監査は削除しません。継続運用では月次で残存期間を確認して同 SQL を再実行します。

新規の空 DB のみ、[初回 OWNER 登録](../../docs/phase8/operations.md#初回-owner-登録)の
--database 方式を一回実施します。復旧環境に初回登録を再実行しません。
保留中のジョブの再開可否と対象プロジェクトを確認してから worker を起動します。

## 3. 隔離した受入環境で起動

~~~bash
# Bash。使用する追加ファイルを選び、以後すべてのコマンドで同じ配列を使う。
cfg=(--env-file /dev/null -f deployment/production/compose.yml)
# cfg+=(-f deployment/production/compose.oidc.yml)
# cfg+=(-f deployment/production/compose.scim.yml)
docker compose "${cfg[@]}" config --quiet
docker compose "${cfg[@]}" up -d --wait --wait-timeout 120 api
docker compose "${cfg[@]}" up -d --wait --wait-timeout 120 worker
# 全プロジェクトの原本一覧を照合できる、運用担当の PGUSER・PGPASSFILE で実行。
./scripts/doctor-storage.sh production "${cfg[@]}"
docker compose "${cfg[@]}" up -d --wait --wait-timeout 120 web
docker compose "${cfg[@]}" ps
# WEB_CA は検証端末の社内 Web CA ファイル。証明書検証を無効にしない。
for route in / /api/v1/auth/config; do
  curl --noproxy '*' --cacert "$WEB_CA" --fail --silent --show-error \
    --max-time 10 --resolve "$FUMISHIRU_FQDN:443:$FUMISHIRU_BIND_IP" \
    "https://$FUMISHIRU_FQDN$route" >/dev/null || exit 1
done
~~~

API の /readyz は DB と権限を、コンテナの健康判定はさらに原本の参照可否を検査します。
worker は領域 ID・権限・空き容量と処理継続のハートビートを確認します。容量不足では登録を止めて調査し、
既存資料の検索・閲覧は可能な限り維持します。健康判定だけでは投入停止や自動復旧にはなりません。
doctor-storage は同一のマウント元、実行権限、空き容量、直近の現行版最大 3 件のサイズと SHA-256 を両側で
読み取り専用で確認します。現行版 0 件は原本未確認です。全件照合の代用にはなりません。
書き込み用の verify-shared-storage.sh は使い捨ての開発 CI 限定です。

### 追加の認証機能

- 標準はローカル認証。OIDC は compose.oidc.yml を追加し、OIDC_ISSUER（HTTPS）、OIDC_CLIENT_ID、
  OIDC_ROLE_MODE（manual または directory）と oidc_client_secret ファイルを指定します。
  戻り先は https://〈社内 DNS 名〉/api/v1/auth/oidc/callback。パスワード認証も残るため
  SSO 限定が要件なら本構成をそのまま採用しないでください。
- SCIM は標準では Web 入口で 404。利用時だけ compose.scim.yml を追加し、FUMISHIRU_SCIM_SOURCE
  にディレクトリゲートウェイの固定プライベート IPv4 一つ、scim_token に専用の 32 バイト以上の乱数を設定します。
  対象は /scim/v2/ 配下のみ。許可した送信元でも Bearer 認証を必須にします。
- 転送元ヘッダーは Web が実際の接続元で置換し、API はこの一段だけを信頼します。共有 NAT、追加プロキシ、
  送信元が保存されない環境では、ログイン制限や SCIM の送信元判定に影響します。
  許可範囲を広げて回避せず、通信経路を見直して再受入してください。

## 4. 同じ領域から暗号化バックアップを取得する

管理端末で PG16 の接続・証明書設定を再確認し、全プロジェクトを照合できるバックアップ担当の PGUSER、
PGPASSFILE、独立の BACKUP_ROOT、秘密管理基盤から取得した BACKUP_ENCRYPTION_KEY を使います。
原本領域とバックアップ領域は重ねません。取得中の一時ファイルとマニフェストは平文のため、保管先も暗号化し、
アクセスを制限します。標準の秘密ファイル一式、証明書、設定、領域 ID 台帳はダンプと別に保全してください。

~~~bash
# ホスト上の実際の原本領域を指定する。コンテナ内の /data やリポジトリ内の data ではない。
(
  set -eu
  : "${FUMISHIRU_ORIGINALS:?}" "${FUMISHIRU_VOLUME_ID:?}" "${BACKUP_ROOT:?}" "${BACKUP_ENCRYPTION_KEY:?}"
  test "$PGHOST" = "$FUMISHIRU_PG_HOST" && test "$PGPORT" = 5432 || exit 1
  test "$PGDATABASE" = systivra && test "$PGSSLMODE" = verify-full || exit 1
  unset PGHOSTADDR PGSERVICE PGSERVICEFILE PGOPTIONS BACKUP_UPLOAD_CMD
  export FUMISHIRU_DATA_DIR="$FUMISHIRU_ORIGINALS" BACKUP_RETENTION_DAYS=0
  deployment/docker/check-originals.sh --readable
  ./scripts/backup.sh
)
~~~

マニフェストと同じ世代のファイル一式を、承認済みの別保管先に移し、別途保全した鍵で
[隔離復旧](../../docs/phase8/operations.md#2-復旧訓練)を実施します。原本アーカイブは DB が参照する
ファイルが対象で、領域 ID ファイルや未受理の投入フォルダーは含みません。復旧時は検証済みの新領域に
管理者が ID を付与し、台帳を更新してから受入を再開します。

## 5. 切替可否の記録

次の各項目を対象環境で記録し、未確認は合格にしません。CI は実際の社内 DNS、PG サーバー証明書、
IdP、実資料、保管先、RPO・RTO を証明しません。

1. 対象コミット・イメージ・環境名・担当者・日時を記録。許可端末から正規 DNS で接続し、TLS、Secure Cookie、
   手動ログイン、別権限ユーザーでの隔離、ログアウト、複数端末の制限が混同されないことを確認。
2. OIDC 採用時は実 IdP で初回・再ログイン、権限変更、失効、再認証を確認。SCIM 採用時は承認済みの検証アカウントで
   有効化・更新・無効化、監査記録を確認。送信元の異なる検証端末では許可されないことを確認。
3. 代表資料で登録、解析、検索、版更新、旧版の根拠・原本確認、再起動後の再参照を実施。照合結果と所要時間を保存。
4. 実物量相当の別保管バックアップから RESTORE_MODE=pg-only で隔離復旧。全件照合と人による利用再開までの
   所要時間、最後に復旧できた時点を記録し、合意した RTO・RPO と比較。Graph 採用時は別途 graph モードも必須。
5. 不一致・権限異常・資料欠落なら受付を止め、証跡を保全。旧イメージだけを新スキーマに戻さず、
   保全済み DB・原本・設定・稼働版を一組として別領域で復旧します。切替後の新規登録は別途照合し再投入を承認するまで
   旧環境・新環境とも破棄しません。

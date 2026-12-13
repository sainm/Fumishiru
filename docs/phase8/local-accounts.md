# ローカルアカウントの追加・変更と検索履歴の扱い（052）

対象は PostgreSQL 16 のローカル認証。初回 OWNER は [初期登録](operations.md#初回-owner-登録) を使う。
ここでは既存のワークスペース・プロジェクトに、ディレクトリと連携しない利用者を追加する。
外部 ID、外部グループ、SCIM 管理の所属のいずれかがある場合はこの手順を使わない。

## 1. 運用前の確認

1. データベースのバックアップを取得し、通常の手順で `052_iam_history.sql` 以降の移行と
   `deployment/postgres/roles.sql` の再適用を完了する。Web と API は同じ版にそろえる。
2. 個人を特定できる管理用 DB アカウントで接続する。DB 所有者向けの処理であり、
   API・worker・scheduler 用のロールには実行権限を与えない。`SECURITY INVOKER` のため、
   全所属を正しく検査できない接続では失敗する。通常のアプリに DB 管理資格情報を渡さない。
3. 登録端末で `PGHOST`、`PGPORT`、`PGUSER`、`PGDATABASE` と、組織の TLS・認証設定を確認する。
   `psql` と初期登録と同じ `fumishiru-hash-password` が必要。開発用 Compose の場合のみ
   `--database` を `--compose` に替えられる。この場合 DB 監査の実行者はコンテナ内の共有ロール
   になるため、個人別の本番運用には使わない。

## 2. 操作別の手順

以下は操作ごとの例。確認した 1 件だけを実行する。引数順は **操作、ログイン ID、
ワークスペースコード、プロジェクトコード、初期ロール（任意）**。

```sh
# 新規利用者を MAIN/KB01 に登録する。ロール省略時は VIEWER。
./scripts/manage-local-user.sh --database create reader01 MAIN KB01

# 既存利用者に別プロジェクトの所属を追加する。
./scripts/manage-local-user.sh --database add reader01 MAIN KB02 DEVELOPER

# KB02 の所属を外す。他のプロジェクトとアカウントは残る。
./scripts/manage-local-user.sh --database remove reader01 MAIN KB02

# KB01 だけに所属する利用者のパスワードを再設定する。
./scripts/manage-local-user.sh --database reset reader01 MAIN KB01

# 利用終了時、単一所属のローカルアカウントを停止する。
./scripts/manage-local-user.sh --database deactivate reader01 MAIN KB01
```

- コードと ID は英数字で始まる 96 文字以内。英数字と `. _ @ + -` を使える。新規作成時は
  ログイン ID が表示名になる。新規作成・所属追加に使えるロールは `VIEWER`、`TESTER`、
  `DEVELOPER`、`ARCHITECT`。追加で既存の所属を上書きしない。OWNER への変更は後述の Web 画面で行う。
- `create` と `reset` では 12 文字以上・256 バイト以内のパスワードを端末で 2 回入力する。
  非対話では秘密管理から標準入力へ 1 行だけ渡す。引数・環境変数・テスト記録に平文を書かない。
- `remove` は OWNER と最後の所属には使えない。OWNER は別の有効な OWNER に引き継いでから
  権限を変更する。最後の所属を含めて利用を終了する場合は `deactivate` を使う。
- `reset` と `deactivate` はログイン資格情報と全セッション・個人アクセストークン（PAT）に影響する。
  複数所属時には処理しない。全関係者の承認なく所属を減らさない。多プロジェクト横断の
  パスワード運用が必要な環境では、事前にディレクトリ連携を設計する。
- `deactivate` は最後の有効な OWNER を停止しない。成功時は無効化してパスワードハッシュを破棄する。
  ID・所属・過去の監査記録は残る。削除・復帰・再雇用を自動化するコマンドではない。

**完了確認**：成功時は `完了 trace_id=…` が表示される。`core.audit_log` の
`local_user.create/add/remove/reset/deactivate` のうち該当する記録と照合し、対象 UUID、
実行 DB ロール、プロジェクト、前後の権限、失効件数を確認する。書込みと監査は同時確定。
失敗時は部分更新しない。通信断で結果が不明なときは、監査と利用者一覧を確認してから再実行する。

## 3. Web のロール変更とディレクトリ同期

- `/users` で所属・現在のロール・設定元を確認し、変更内容を確定する。画面を開いた後に
  別の管理者やディレクトリがロールまたは設定元を変更した場合、一覧を読み直す。内容を確認し直し、
  必要なら改めて確定する。古い要求をそのまま再送しない。
- `PATCH /api/v1/projects/{pid}/members/{uid}` は `role` に加え、直前の一覧の
  `expected_role` と `expected_role_source`（`MANUAL` / `SCIM`）を必須とする。
  未指定は 400、保存時に一致しない場合は 409 `CONFLICT_MEMBER_CHANGED`。
  `preserve_role=true` は設定元だけを SCIM から手動にする操作で、同じロールを指定する。
- OIDC の `directory` は有効プロジェクトが 1 件の場合だけ自動同期する。
  0 件・複数件では最初のプロジェクトを推測しない。複数プロジェクトの事前設定済み手動所属は
  [OIDC 手順](operations.md) の `manual` の条件を確認する。
- 最後の同期グループを外すと、SCIM 管理の一般利用者は **VIEWER として閲覧を継続**する。
  手動設定と既存 OWNER は自動変更しない。グループ解除はアクセス停止ではない。
  本人の全プロジェクトでの停止は、ディレクトリで `active=false` を明示する。

## 4. 検索履歴

`GET /api/v1/projects/{pid}/retrieval-runs` の既定（`scope=mine`）は、管理者でも
**現在の本人が作成した履歴のみ**。作成者不明の旧履歴や他の利用者の検索文は含めない。
プロジェクト全体の確認が必要かつ許可されたときだけ、OWNER または ARCHITECT が
`scope=project` を明示する。成功時は `knowledge.retrieval_history.read` に
閲覧者・プロジェクト・件数・trace_id を残し、検索文は監査に複製しない。監査保存失敗時は履歴を返さない。
DB は実行・処理段階・チャンク間の関係をプロジェクト別に分離し、本人への限定は API が担う。
履歴そのものやバックアップから検索文を消去する機能ではない。保管期限と DB 直接参照者は別途管理する。

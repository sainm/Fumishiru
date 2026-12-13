# Changelog

## 知識庫専用構成（PostgreSQL 16）

- 新規導入、Compose、CI の基準を PostgreSQL 16 とし、既存の別メジャーを同じボリュームで起動しない手順を追加。
- 文書、版、索引、検索、原本根拠、文書関係、権限管理を維持。変更影響調査、コード解析、テスト実行、汎用 Agent とワークフローの運用を廃止。既存データの削除は行わない。
- 改版を解析成功後に公開し、失敗時に現行版を維持。原本・根拠照合、監査、復旧を見直し、日本語手順を更新。

## Unreleased

- 製品名を Fumishiru（文標）に統一。Web・API／MCP の表示名、実行ファイル、設定例、運用テンプレートを更新した。
- 既存環境の DB・Cookie・外部連携の識別子は維持。旧データ／フォント設定の互換経路と [アップグレード手順](deployment/rename-fumishiru-ja.md) を追加。


## 2026-11-20 — Retrieval Engine Phase 3（跨文档检索）

### Added

- `corpus.chunk_relation`（migration 036）: Chunk 間の関係。粒度の約束は
  「段落↔段落はここ、章↔章・章↔コードは graph_meta.relationship、文書内の階層は doc_node」。
- `engine-retrieval`: `merge_expanded`（重複除去・スコア減衰・上限）。
  落とした理由（重複 / 上限）を**数えて返す**。単体 4 件。
- `app::retrieval`: `CROSS_DOCUMENT` を実装。2 経路を併用する:
  1. `chunk_relation` の直結（人手・精密）
  2. `chunk → SECTION → 実体 → 近傍 → 相手 SECTION の chunk`（既存の投影を利用）
- `chunks_by_ids` / `chunk_sections` / `chunks_for_nodes`（store）。

### 実装で分かったこと

- **`chunk` は分割テーブルで主キーが `(id, project_id)`**。`REFERENCES chunk(id)` は
  「一意制約が無い」で落ちる。FK は `(src_chunk_id, project_id)` の組で張る。
- **chunk から doc_node への外部キーは存在しない**。`node_path` の末尾は
  `SECTION:<ordinal>` という**表示ラベル**で、id ではない。解決は 2 経路:
  `ordinal` の一致と `locator.page` の一致（PDF）。両方当たれば同じ節を指す。
- 章レベルの図拡張は `Section.natural_key == doc_node.id` を利用（設計時に確認済み）。
  コード・テストの実体は chunk を持たないので今回は辿らない（degraded にも出さない）。

### Verification（`scripts/retrieval-eval.py`）

```
strict (min_confidence=0.5): relations=[IMPLEMENTS]        RELATED_TO(0.3) は除外
loose  (0.2)               : relations=[IMPLEMENTS, RELATED_TO]
max_related=1              : graph candidates=2 / kept=1 / degraded=[graph_truncated:1]
未実装の HIERARCHICAL      : GLOBAL で実行 + strategy_not_implemented + 理由に注記
```

`clippy -D warnings` / `cargo test` / `openapi --check` / `verify-db.sh`（036 込み）全通過。

### 未対応（意図的）

- `chunk_relation` を作る API は無い（今は SQL 直接）。手動キュレーションの UI は Phase 5 以降。
- 関係の自動抽出はしない（誤検出が「查不到」を「查错」に変えるため）。

## 2026-11-20 — Retrieval Engine Phase 2（統一入口・戦略・trace）

設計は `docs/retrieval-engine/design.md`。Phase 2 の最小切片だけを実装した。

### Added

- `POST /projects/{pid}/retrieval:query` と `GET …/retrieval-runs`。
- `crates/engine-retrieval`（純ロジック・IO なし）: 戦略選択（規則）、
  文書種別の語→`DocType`、トークン概算、コンテキスト詰め。単体 9 件。
- `corpus.retrieval_run` / `corpus.retrieval_stage`（migration 035）。
  既存の `retrieval_log` は `/search` 用にそのまま残す（用途が違う）。
- `scripts/retrieval-eval.py`。

### 設計上の判断（実装で確定したもの）

- **検索は既存 `knowledge::search` に委譲**。並びが変わらないことを受入で固定した
  （`same_order`）。新しい入口が検索の意味論を変えないための唯一の担保。
- 未実装の戦略（CROSS_DOCUMENT 等）は**別物を返さない**。GLOBAL で実行し、
  `degraded` に `strategy_not_implemented:*`、`strategy_reason` にも注記する。
- 類似度下限は `/search` が持っていないので入口で落とし、
  落とした件数を `below_similarity_threshold:N` として残す（黙って減らさない）。
- `raw_scores` は融合後の値のみ。**経路ごとの生スコアは `/search` が外に出していない**
  ため、偽の内訳を作らない（Phase 5 で `fuse` から返すよう改める）。

### Verification

- `scripts/retrieval-eval.py`:
  `same_order=true` / 自動選択 GLOBAL / 未実装は明示 / DOCUMENT_LEVEL は実際に絞る
  （この DB は BASIC_DESIGN のみなので 0 件）/ trace 2 段。
- `cargo test`（engine-retrieval 9 件含む）/ `clippy -D warnings` / `openapi --check` /
  `verify-db.sh`（035 込みで全通過）。

## 2026-11-19 — 全 UI 受入を通して状態を棚卸し

`npm run check:ui:all` を追加。15 本を順に走らせ、**「落ちた」と「前提が無い」を
分けて**表示する（前提は各チェックの説明として出す）。

### 結果（この検証 DB）

```
PASS  phase2-revisions / phase3 / phase4 / phase5-inquiry / workflow / ontology   (6)
FAIL  phase2 / phase3-ops / phase5 / phase6 / phase7 / phase7-inquiry /
      phase7-mcp / phase8                                                        (8)
SKIP  cancel（DOC_TITLE 未設定）                                                  (1)
```

失敗 8 件はすべて**フィクスチャ不足**で、UI の回帰ではない。内訳:

| チェック | 足りないもの |
|---|---|
| phase2 | XLSX 設計書（Phase 2 受入で取り込む） |
| phase3-ops | 終了状態のグラフ再構築 |
| phase5 | 設計書がコードに言及している状態 |
| phase6 | ルール抽出できる解析済み文書 |
| phase7 / phase7-mcp | MCP サーバー登録 |
| phase7-inquiry | 見出しを持つ完了済みの問い合わせ |
| phase8 | ローカル IdP 設定 |

### 副産物

- `graph_meta.projection_build` に **BUILDING のまま止まった行**が 1 件あった
  （作業中に worker を落としたため）。再構築が中断されると状態が残り続けるので、
  タイムアウトで ABORTED に落とす仕組みが要る（未対応）。
- `curl` が突然 PATH から消える現象があった（同じシェルで直前に動いていた）。
  以降の疎通確認は python で行った。

## 2026-11-19 — Workflow エディタの検証をサーバーと揃える

### Fixed

- エディタで「承認」ノードを足しただけの状態でも**保存ボタンが押せて**、
  サーバーが 400 を返していた。到達性と自己ループの判定を画面側にも入れ、
  押せない理由をその場に出す（`workflow.unreachable` / `workflow.selfLoop`）。
  サーバーの検証（`detail/06`）と対になる。

### Changed (テスト)

- `ui-check-workflow-editor.mjs`: ノードを足した直後に
  「到達できないノードがあります」が出て**保存が無効**であることを確認し、
  前ノードから繋いでから保存する流れに変えた。結果 `approved-exec v2` を保存。
- `ui-check-phase5.mjs`: 先頭の種子が証跡を持たない実体だと evidence が 0 になり
  落ちていた。**証跡が出る種子を数件試す**ようにして、DB の状態への依存を外した。
  ただし後半（「影響する設計書」「変更行」）は Phase 5 のフィクスチャが前提なので、
  その旨をスクリプト冒頭に明記した（隠さない）。

### 気付いたこと（未対応）

- 影響分析のシード選択に、**本文まるごとが名前になっている Section 実体**が並ぶ。
  100 ページ分の長文がそのまま選択肢に出るので、実質選べない。
  表示名を切り詰めるか、文書系を既定で畳む必要がある。

## 2026-11-19 — 「成功したのに 0 件」を可視化する

今夜見つけた不具合はどれも**例外を投げずに間違える**ものだった（FK 違反で落ちた
1 件を除く）。空の結果は失敗と違って何も起きないので、放置すると誰も気付かない。
主要 2 経路に検出を入れた。

### Added

- コード解析（`zero_result_reasons`）:
  - 対象ファイル 0 → `no_source_files`（失敗ではなく対象外）
  - 対象ファイルあり・解析 0 → `no_files_analyzed` + **status を PARTIAL に落とす**
  - 解析したがシンボル 0 → `no_symbols`
  いずれも `stats.degraded_reasons` に載り、`warn` が出る。
- 影響評価: シードは解決できたのに項目 0 → `no_impact_items` を `degraded` に追加し `warn`。
  空レポートを「影響なし」と読ませない。

### Verification

- 単体: `zero_result_tests` 4 件（空リポジトリ / 12 ファイル 0 解析 / シンボル 0 / 正常）。
- 実測:
  - コードを含まないリポジトリ → `no_source_files`
  - Document 実体をシードにした影響評価 → `items 0` かつ
    `degraded` に `no_impact_items: シードは解決できたが影響項目が 0 件`
- `warn` ログも併せて出る（気付く経路を 2 つ持たせる）。

### Note

`no_files_analyzed` は今夜直した増分の不具合が再発したときの警報でもある。
修正前の挙動（0 シンボルで SUCCEEDED）を二度と静かに通さない。

## 2026-11-19 — Dockerfile / nginx の静的検査

### Added

- `scripts/check-dockerfile.sh`（デーモン不要）:
  - `crates/*` が Dockerfile の `COPY` と stub 生成の両方に載っているか
    （載っていないと、crate を足した瞬間に**依存キャッシュ層でビルドが落ちる**）
  - `systivra-api` / `systivra-worker` が実際の crate にあり、最終イメージへ
    コピーされているか
  - nginx の `proxy_pass` 先が compose のサービス名・`PORT` と一致するか
  - SPA のフォールバック（`try_files $uri /index.html`）があるか
- 検査が**実際に落ちること**を確認:
  - `crates/zzprobe` を足す → COPY と stub の 2 件が FAIL
  - compose の `PORT` を 9090 に変える → proxy_pass との不一致で FAIL

### Note

Docker デーモンが無いため `docker build` / `compose up` 自体は未検証。
この検査が見るのは「構成の整合」であって、ビルドが通る保証ではない。

## 2026-11-19 — docker compose の DB 初期化を「列挙」から「走査」へ

### Fixed

`docker-compose.yml` が `docker-entrypoint-initdb.d` へマイグレーションを
**1 ファイルずつ列挙**していた。列挙は 030 で止まっており、**031 / 032 / 033 が
抜けていた** — `docker compose up` した DB だけ `cancel_requested_at` も
`schema_migration` も `based_on` も無い状態になる（手元の検証 DB では
気付けない種類の事故）。

- `./migrations:/migrations:ro` をマウントし、`deployment/postgres/init/10-apply-migrations.sh`
  が `*.sql` をファイル名順に全部当てる。追加時に compose を編集しなくてよい。
- `roles.sql` は従来どおり最後（`90_roles.sql`）。

### Added

- `scripts/check-compose.sh`: デーモン不要の静的検査。
  - バインドマウントの元パスが存在するか
  - **マイグレーションを列挙していないか**（再発防止の本体）
  - init スクリプトが `*.sql` を走査しているか／実行可能か
  - `dockerfile:` のパス、必須の環境変数
- 検査が**実際に落ちること**も確認（列挙を 1 行足すと FAIL になる）。

### Verification

- `MIGRATIONS_DIR=<repo>/migrations PGDATABASE=<temp> 10-apply-migrations.sh`
  → 32 件適用。`cancel_requested_at` / `core.schema_migration` / `based_on` の
  存在を SQL で確認。`roles.sql` 適用後に `scheduler_scope` ポリシー 4 件。
- `scripts/check-compose.sh` → 全て通過。

### Note

Docker デーモンが無い環境だったため、**イメージのビルドと `compose up` 自体は
未検証**。今回潰したのは「起動時に必ず踏む DB 初期化」の経路。

## 2026-11-19 — 既存の縦断受入を通し、実際に 2 件のバグを直した

Phase 5（問詢）/ 6（テスト）/ 7（Agent・MCP・Workflow）を通しで実行した。
3 本とも通過したが、その過程で**実装のバグ 2 件**が出た。

### Fixed 1: 関係の外部キー違反（コード解析が丸ごと落ちる）

`project_code_facts_to_graph` は関係の端点 id を `code_entity_id(...)`（v5）で
計算していたが、**記号投影は `gen_random_uuid()`** で実体を作る。同じ
`(entity_type, natural_key)` が既にあると upsert は既存行を更新するだけで、
計算した id の行は生まれない → `relationship_dst_id_fkey` 違反で解析全体が失敗。

- 実体 upsert 後に `(entity_type, natural_key)` で id を引き直し、その id で関係を張る。
- 発端は JSP scriptlet の CALLS 事実（`Method:...` が記号投影側と衝突）。

### Fixed 2: 解析が失敗していても「成功・0 シンボル」になる

増分解析の基準に**解析に失敗した revision**を使っていたため、全ファイルが
「変更なし」と判定され、写すものが無いまま `SUCCEEDED / symbols 0` で終わっていた
（後続の同内容 revision も連鎖して 0 になる）。

- 基準は「解析に成功した最新 revision」を優先。
- さらに、写したシンボルも事実も 0 件なら**全量として解析し直す**（警告ログ付き）。
  失敗した revision が残っていても自己回復する。
- 実測: 12 ファイル / 45 シンボル / 91 事実まで回復。

### 受入結果

- `phase5-inquiry-eval`: `entity` 21 コード / 22 テスト（`test_coverage_partial:19`）、
  `NOT_FOUND_SEED` 維持、冪等 OK、`diff` 20 件。
- `phase7-eval`: Workflow 承認 → 実行、孤立 node 400、書き出し json/yaml 200、監査 32 行。
- `phase6-test-eval`: 通過。
- テスト側の不具合も 1 件修正: HTTP ヘッダは小文字で返るため、`Content-Type` で
  引くと None になる（`raw()` で小文字化）。

## 2026-11-19 — Ontology 画面の受入をスクリプト化

### Added

- `DELETE /graph/ontology/draft`: 編集中の版を破棄する（型・関係型ごと削除、公開版は不変）。
  途中まで作った型が次の DRAFT に混ざらないようにするため。
- `apps/web/scripts/ui-check-ontology.mjs`（`npm run check:ui:ontology`）。
  DRAFT 作成 → 実体型の追加・編集・削除 → 関係型の追加 → マトリクスの絞り込みと
  セル押下 → 破棄までを 1 本で検証し、**失敗しても DRAFT を残さない**。

### Verification

- 2 回連続で成功（2 回目は前回の後始末が効いていることの確認になる）:
  `{publishedRows: 56, filteredHeads: ["Screen"], afterRows: 56, errors: 0}`。
- 実行後の DB: `DRAFT 0 / PUBLISHED 1`。

### 直したこと（テスト側のバグ 2 件）

- クリック直後に `fill` すると、行の値がフォームへ反映される前の入力が上書きされる。
  「編集中は名前が disabled」を確定信号として待つようにした。
- 更新後に `waitFor` で行の存在だけを見ると、再描画前の DOM を読む。
  **新しい表示名が出るまで**待つようにした。どちらも実装ではなくテストの競合。

## 2026-11-19 — Ontology の関係マトリクス

### Added

- 実体型 × 実体型のマトリクス表示（`components/OntologyMatrix.tsx`）。
  セルは「その (始点, 終点) を結べる関係型の数」、ホバーで名前が出る。
- `*`（任意の型）を含む関係型は**セルに展開しない**。展開すると全セルが埋まって
  読めなくなるため、別行に「任意の型に効く関係型」としてまとめる。
- 編集中の版ではセルを押すと関係型フォームの始点・終点に入る。
- 型の絞り込みと、40 件での打ち切り（超えたら絞るよう促す）。

### Verification

- ブラウザ実測（1600px、pageerror 0）:
  - 既定は 40 列に打ち切り。絞り込み `Screen` → 見出し 1 件、`zzz` → セル 0 件。
  - 既存 27 関係型はすべて `*` なので初期状態では点灯セル 0・ワイルドカード行あり。
  - 明示的な端点を持つ `MATRIX_PROBE`（Screen → Field）を作るとセルが点灯し、
    title が `Screen → Field: MATRIX_PROBE`、押すとフォームへ `Screen` / `Field` が入る。
- 検証で作った DRAFT は削除し、公開版は v1（56 型 / 27 関係型）。

## 2026-11-19 — Ontology の草稿を任意の版から作れるようにした

### Added

- `POST /graph/ontology/drafts` に `base_version_id`（任意）。**DEPRECATED も基底にできる。**
  省略時は従来どおり現在の公開版。
- `GET /graph/ontology/versions`: 版の一覧（DRAFT を除く）。UI の基底選択に使う。
- `migrations/033_ontology_based_on.sql`: `ontology_version.based_on`。
  草稿が「何を元にしたか」を残す（記録が無いと後から説明できない）。
- `OntologyResponse.based_on`。UI は編集中の版に「複製元: v1」を出す。

### Verification

- v1 を基底に草稿作成 → `based_on = v1`、56 型。
- 草稿に `ExtraType` を足して公開（57 型・v1 は DEPRECATED）。
  **その状態で v1 を基底に作り直すと 56 型で `ExtraType` を含まない**
  （現在の公開版ではなく、指定した版のスナップショットから複製できている）。
- 存在しない版を指定 → 400。
- ブラウザ実測（1440px、pageerror 0）: 基底セレクトに `v1 (PUBLISHED)` が出て、
  選ぶとチップに「複製元: v1」、行数 56。
- 検証で作った版は削除し、公開版は v1 に戻した。

## 2026-11-19 — Ontology の行内編集

### Added

- 編集中の版で、実体型・関係型の行を**そのまま編集**できるようにした。
  `PUT` は元々 upsert なので、既存の行をフォームへ読み込んで更新する形にした。
- 名前はキーなので編集中は固定する（変えたいときは「追加 → 削除」）。
- 関係型の基数を `N:M / 1:N / N:1 / 1:1` から選べるようにした（従来は N:M 固定）。
- 「取消」でフォームを空に戻す。

### Verification

- ブラウザ実測（1440px、pageerror 0）:
  - 実体型: 表示名 `分析セッション` → 編集でフォームに読み込まれる → `表示A` → `表示B`。
    名前列は不変、編集中は名前入力が `disabled`。
  - 関係型: `影響する` → `関係編集後`。編集中は名前入力が `disabled`。
  - 「取消」でフォームが空になり、名前入力が再び編集可能になる。
- 検証で作った DRAFT は削除し、公開版は v1 のまま（DB を汚さない）。

## 2026-11-19 — シード閾値を設定可能にし、近づいたら警告する

### Changed

- `SEED_MIN_RANK`（既定 3.0）で RAG シードの取得スコア下限を差し替えられるようにした。
  取得スコアが閾値の 0.7〜1.3 倍に入ると `warn` を出す — コーパスが変わって
  「どちらに転んでもおかしくない」状態を黙って見逃さないため。

### Why not adaptive

「語の一致数」で適応化しようとしたが、実測で破綻した:

| 質問 | ts_rank | 一致語数 |
|---|---|---|
| 住所の入力桁数を30文字に変えたい | 6.2 | 3 |
| 存在しない画面Zzzを変更したい | 1.6 | **2** |

汎用語「画面」だけで 2 語一致するため、一致語数では無関係な質問を落とせない。
DF（文書頻度）で重み付けする案も、この検証コーパスは全ページが同じ語を繰り返す
合成データで、実質問の語も全部「高頻度」になり判別できない。
**コーパス非依存の適応則は、この環境では検証できない**ため、
校正値 + 警報 + 差し替え口に留めた。

### Verification

- 単体: `flags_scores_close_to_threshold`（6.2/7.0 → 警告、6.2/3.0 → 出さない、NaN は無視）。
- API 実測: `SEED_MIN_RANK=7` で「住所の入力桁数…」が QUEUED → FAILED に変わり、
  同時に警告が 1 件出ることを確認。
- 既定（3.0）での挙動は変わらない（文書だけの DB では従来どおり `NOT_FOUND_SEED`）。

## 2026-11-19 — RAG シードの端到端受入（文書 → コード実体）

### Added

- `scripts/rag-seed-doc-eval.py`: 設計書 PDF を取り込み、**実体名を含まない**
  言い換え質問からシードが解決されることを通しで検証する。文書は最後に削除する
  （コーパスを汚すと他の受入の検索結果が変わるため）。
- PDF は `cupsfilter`（macOS 標準）でテキストから生成する。外部フォント不要。

### Verified

```
question      : 挨拶を組み立てる処理はどこにありますか   （"Hello" を含まない）
first_status  : NEEDS_CLARIFICATION                     （候補 3 件・確度 0.55）
candidates    : jsp / Caller / Hello
Hello を選択  : impact items = 12〜13
```

- 文書だけの DB では候補 0 件（`NOT_FOUND_SEED`）になることも確認済み。
  Document をシードにすると「成功だが影響 0 件」になるため、実体抽出に切り替えた
  判断が正しかったことが、この受入で裏付けられた。

## 2026-11-19 — Ontology の関係型編集

### Added

- `PUT /graph/ontology/relation-types` と `DELETE …/relation-types/{name}`。
  DRAFT に対して関係型を追加・更新・削除できる（実体型と同じ扱い）。
- 検証: `name` は大文字始まりの英数字/_、`cardinality` は `1:1 / 1:N / N:1 / N:M`、
  端点は DRAFT に存在する実体型か `*`（既存データの「任意」表記）。
- UI: 編集中の版にだけ関係型のフォームと削除ボタンを出す。端点が空なら `*` として送る。

### Verification

- 単体: `accepts_relation_between_existing_types` / `rejects_unknown_endpoint_type` /
  `rejects_bad_cardinality_and_empty_endpoints` / `rejects_bad_relation_names`。
- API 実測: 追加で 27→28 件、削除で 27 件、存在しない名前は 404、
  未知の端点 400、`cardinality=many` 400。
- fmt / clippy / test / OpenAPI 一致 / i18n 612 / build。

## 2026-11-19 — RAG シードを既定で有効化（閾値と実体抽出つき）

### Changed

- `SEED_RAG` を**既定で有効**にした（`SEED_RAG=0` で無効）。前回 OFF にした理由は
  「汎用語だけで候補が立つ」だったが、原因はスコアの足切りが無かったことだった。
- 候補の作り方を変えた: 文書そのものをシードにしない。`Document` からはコードへ
  辿れず、**影響 0 件のレポートが「成功」として出る**（実測で確認）。
  代わりに、ヒットした本文（最大 8,000 文字）に**名前が出てくる実体**を拾い、
  `Document` / `Section` を除いたものを候補にする。

### Threshold

- `search_lexical` の `score`（ts_rank）で 3.0 未満を落とす。
  実測（100 chunk）: 実質問 6.2 / 7.4、無関係な質問 1.4 / 1.6。
  コーパスや文書長で変わる値なので、**変えるときは測り直す**こと。

### Verification

- `kept` の実測: 「今日の天気を教えて」→ hits=20, kept=0（`NOT_FOUND_SEED`）、
  「住所の入力桁数を30文字に変えたい」→ hits=20, kept=20。
- 文書だけの検証 DB では、名前一致もコード実体も無いため候補 0 件 → `NOT_FOUND_SEED`
  （文書シードで「成功だが空」より正しい）。
- 一時的に `Field:重複チェック`（本文に出る名前）を置くと、質問
  「同じ顧客を二重に登録しない方法は？」（名前に含まれない）で候補化されることを確認。
  確認後にエンティティは削除済み。

### 訂正（2 回目）

前回「ベクトルは順位信号にならない（実測 0.016）」と書いたが、これは検索 API が返す
**RRF 後の値**だった。生のスコアは質問ごとに差があり、今回の閾値はその実測に基づく。

## 2026-11-18 — マイグレーション追平の仕組み

### Added

- `migrations/032_schema_migration.sql`: `core.schema_migration (filename, applied_at)` と
  `000_baseline` 行。`000_baseline` は 031 までを覆う印で、**032 以降は 1 ファイル 1 行**。
- `scripts/migrate-catchup.sh <db>`: 未適用のファイルだけ当てる。
  - 空 DB → 001 から順に全部当てる（032 より前は表が無いので、後でまとめて記録）
  - 既存 DB（`core.project` あり・台帳なし）→ 032 を当てて baseline を置き、
    001〜031 はスキップ、033 以降だけ当てる
  - 2 回目以降は全部スキップ
- `scripts/verify-db.sh`: 当てたファイルを最後にまとめて記録。
- `README.md`: ローカル起動と「既存 DB を追いつかせる」手順を `migrate-catchup.sh` に変更。

### Why

`031_job_cancel.sql` がどの既存 DB にも当たっておらず、worker が毎 tick
`column "cancel_requested_at" does not exist` で落ちた。同じ種類の事故がこれで 4 回目
（明示列挙の漏れ / compose のマウント漏れ / 旧 DB が 025 で停止 / 今回）。
台帳が無いと「当たっていないこと」に気付けない。

### Verification

- 空 DB: `migrate-catchup.sh` → 31 件適用、2 回目は 0 件（スキップ 31）。
  台帳は 32 行（baseline + 31 ファイル）。
- 既存 DB（`systivra_phase6_verify` のコピー）: 032 のみ適用、033 以降なし、
  2 回目は 0 件。
- **追平の実証**: 一時的に `033_catchup_probe.sql` を置くと既存 DB に自動適用され、
  台帳に記録され、2 回目はスキップ。probe は削除済み。
- `verify-db.sh` を最後まで実行し「全て通過」。
- 既存の 2 つの検証 DB に `migrate-catchup.sh` を適用（032 を記録済み）。
- fmt / clippy / test。

## 2026-11-18 — TLD とカスタム Tag（RESOLVED / UNRESOLVED）

### Added

- `*.tld` を解析（`engine-code/src/jsp/tld.rs`、quick-xml 使用）。`uri` / `short-name` /
  `tag` 名 / `attribute` 名を拾い、`DECLARES` 事実（`Tld:<path>` → `Tag:<uri>#<name>`）を出す。
  `.tld` は `Language` ではないので、言語判定より前に拾って `language = "TLD"` で記録する。
  文字コードを確定できない場合は `ENCODING_UNDETECTED` を積む。
- JSP 側: `<%@ taglib prefix=… uri=… %>` を指令ブロックから読み、`<prefix:name>` の
  使用箇所から `REFERENCES` 事実（`Screen:Jsp:<path>` → `Tag:<uri>#<name>`）を出す。
  - TLD があり定義もある → `RESOLVED`（0.9）
  - TLD はあるが定義が無い → `UNRESOLVED`（理由: 定義が無い）
  - **TLD 自体が無い → `UNRESOLVED`（理由: 添付されていない）** — 推測しない（`detail/06` A-05）

### Verification

- 単体: `parses_uri_and_tags` / `rejects_non_tld`（tld）、
  `custom_tag_resolves_when_tld_present` / `custom_tag_without_tld_stays_unresolved` /
  `custom_tag_missing_in_tld_is_unresolved`（engine-code 52 tests pass）。
- 統合（`scripts/phase4-git-eval.py` 24/24）: フィクスチャに `WEB-INF/fmt.tld` と
  `<fmt:message>` / `<fmt:nosuchtag>` を追加。
  `Tld:…/fmt.tld|…#message|RESOLVED`、`…#message|RESOLVED`、`…#nosuchtag|UNRESOLVED` を実測。

### 運用メモ（再発 4 回目）

- 検証中に worker が `column "cancel_requested_at" does not exist` で全 tick 失敗。
  `migrations/031_job_cancel.sql` が**どの既存 DB にも適用されていなかった**ことが原因。
  `scripts/verify-db.sh` は glob で当てるが、**既存 DB は作り直さないと追いつかない**。
  031 を両方の検証 DB に適用して解消した。
- 対策案（未実施）: `core.schema_migration` に適用済みファイル名を記録し、
  `scripts/migrate-catchup.sh` で差分だけ当てる。無いと 5 回目が起きる。

## 2026-11-18 — Ontology の実体型編集（DRAFT 方式）

### Added

- `POST /graph/ontology/drafts`: 公開版を複製した DRAFT を作る（既にあれば返す）。
  編集は DRAFT に閉じるので、**作業途中の型が公開ビューに出ない**。
- `PUT /graph/ontology/entity-types`: DRAFT の実体型を追加 / 更新。
- `DELETE /graph/ontology/entity-types/{name}`: 削除。子型や関係型から参照されている
  場合は 400（壊れた定義を公開しない）。
- `POST /graph/ontology/publish` に `draft: true`。DRAFT をそのまま公開し、
  既存の PUBLISHED は DEPRECATED に落とす。既定は従来の「複製して新版」。

### Validation

- `name`: 大文字始まりの英数字と `_`、64 文字以内
- `display_name_ja`: 1〜80 文字
- `properties_schema`: オブジェクト
- 親型の存在、自己参照、**親子の循環**（鎖をたどって検出）

### Verification

- 単体: `accepts_new_type_with_existing_parent` / `rejects_missing_parent` /
  `rejects_parent_cycle` / `rejects_bad_names_and_schema` / `rejects_self_parent`。
- API 実測: DRAFT 作成（56 型を複製）→ `Dialog`（親 `Screen`）追加 200 /
  未知の親 400 / 小文字名 400 / 自己参照 400 / 参照されている `Screen` の削除 400。
  公開前の公開ビューは 56 型・`Dialog` なし、DRAFT 公開後は 57 型・`Dialog` あり。
  検証後は DB を v1 PUBLISHED に戻した。
- UI 煙試験（1440px）: 「型を編集」→ チップ `編集中: draft-…` → 追加で 83→84 行、
  行に `SmokeType / スモーク型 / Screen / 削除` → 削除で 83 行。`pageerror` 0。
- fmt / clippy / test / OpenAPI 一致 / i18n 609 / build。

### Not done

- 関係型（relation type）の編集と関係マトリクスは未実装（閲覧のみ）。

## 2026-11-18 — Workflow 定義の書き出しと検証強化

### Added

- `GET /api/v1/projects/{pid}/workflows/{wid}/export?format=json|yaml`。
  JSON は `{code, version, definition}` を整形して返し、YAML は block style で
  書き出す（文字列は常に二重引用符 — `:` や `#` を含む名前で壊れないため）。
  `Content-Disposition` に `<code>-v<version>.<ext>` を付ける。
  **YAML は片方向（書き出しのみ）**。取り込みは JSON — `serde_yaml` を増やさない
  という既存方針（`docs/phase7`）を維持する。
- 検証を強化（`validate_workflow`）:
  - `start` は**1 つだけ**（複数あるとどの経路で動いたか説明できない）
  - 自分自身への edge を禁止
  - **start から到達できない node を拒否**（実行されない設定はバグ）
  - 到達可能な `end` を必須

### Verification

- 単体: `workflow_rejects_multiple_starts` / `workflow_rejects_unreachable_node` /
  `workflow_rejects_self_loop` / `exports_yaml_with_quoted_values`（app 27 tests pass）。
- API 実測: 孤立 node を含む定義 → 400（`start から到達できない node`）。
  書き出し → `content-type: application/yaml`、`filename="yaml-check-v1.yaml"`。
  生成した YAML を **Ruby の psych** でパースし、`code/version/nodes/edges` と
  ノード・辺の並びが一致することを確認（PyYAML は環境に無い）。
  不正な `format=xml` → 400。
- `scripts/phase7-eval.py` に「孤立 node は 400」「json/yaml の書き出しが 200」を追加。
- fmt / clippy / test / OpenAPI 一致 / i18n 601 / build。

## 2026-11-18 — RAG 併用 seed（実装。既定 OFF）

### Added

- 自然言語のシード検索に RAG 側を配線。`chunk → document_id → Document 実体` で候補化。
  実体の `natural_key` は **doc_node の id**、文書との対応は `properties.document_id`
  （`sync_document_nodes` が付ける）。**名前一致は使わない** — Section 名は chunk 本文と
  一致しない（実測 200 件すべて `position(name in text) = 0`）。
- 名前言及と RAG の両方で出た候補は確度 +0.05（上限 0.95）、RAG のみは 0.55。
- 文書実体が無いときは `tracing::warn!`（黙って空にしない）。

### Why default OFF

`SEED_RAG=1` を明示したときだけ動く。理由は実測:

- ローカル埋め込みは hashed bag-of-words。検索 API の `score` は RRF 後の値で
  どの質問も `0.016`（= 1/61）になり、順位の信号として使えない。
- 語彙検索は汎用語（「画面」）で当たるため、`SEED_RAG=1` では
  「今日の天気を教えて」でも候補が立ち `QUEUED` になる。

無意味な質問で分析を進めるのは `detail/08` §2.2 の「本機能で最も危険な失敗」なので、
既定は従来どおり名前一致のみ。**実埋め込みを入れた時点で既定 ON にする。**

### Verification

- 既定: 「住所の入力桁数を30文字に変えたい」「存在しない画面Zzzを変更したい」→
  どちらも `FAILED / NOT_FOUND_SEED`（従来どおり）。
- `SEED_RAG=1`: 「住所…」→ `QUEUED`、「今日の天気を教えて」→ `QUEUED`
  （これが既定 OFF の根拠）。
- fmt / clippy / test / OpenAPI 一致。

### 訂正

一度「文書の図投影が旧 document.id を指していて実体が 0 件」と結論したが、**誤り**。
実体は存在し、`properties.document_id` で現在の文書に紐づいていた（`natural_key` が
doc_node id であることを文書 id と取り違えた）。投影の不整合は無い。

## 2026-11-17 — 既存テスト資産の照合

### Added

- 影響評価に `test_coverage` を追加（`ImpactTestCoverage`）。既存ケースの
  `covers_impacts` / `covers_screens` と影響項目を突き合わせ、
  `covering_cases` / `covered_item_ids` / `uncovered_item_ids` を返す。
- `degraded` を**2 つに分けた**:
  - ケースが 1 件も無い → `tests_not_available`
  - あるが一部だけ覆う → `test_coverage_partial:N`（未カバー件数）
  「テストが無い」と「テストはあるが今回の影響を覆っていない」は別物なので、
  同じ旗を立てない。
- 画面: 影響評価に「既存テスト」件数を追加し、未カバーが残る場合は警告行を出す。

### Verification

- `scripts/test-asset-match-eval.py`（新規・自前で後始末）:
  ケース 0 件で `{covering:0, degraded:[..., tests_not_available]}`、
  1 件追加して再評価すると `{covering:1, covered_items:1, uncovered_items:32,
  degraded:[..., test_coverage_partial:32]}`。
- fmt / clippy / test / OpenAPI 一致 / i18n 595 / build。

### Note

- 検証用 DB（旧 `systivra_final_verify`）は 025 で止まっていたため、026〜030 を
  適用してから使った。**マイグレーションの適用漏れは今も定期的に踏む**ので、
  `verify-db.sh` のグロブ化（前回）と合わせて、DB を作り直す手順を一本化したい。

## 2026-11-17 — 証跡から原文の該当行を開く

### Added

- `GET /api/v1/code/files/{fid}/text`: ソースを**行単位**で返す
  （`encoding` / `exact_offsets` / `line_starts` / `lines` / `truncated`）。
  生バイトを返してブラウザに文字コードを当てさせると Shift_JIS で行がずれるので、
  サーバー側で解析時と同じ判定器（`engine_code::text::decide`）を使う。
  `line_starts` は**元ファイル基準のバイト位置**。20,000 行で打ち切り、切ったことを返す。
- UI: 証跡をクリックすると原文ビューアが開き、`byte_start` / `byte_end` から
  該当行を二分探索で求め、その行を強調して `scrollIntoView` する。
  Enter / Space でも開ける（`role="button"`）。閉じるボタンあり。

### Verification

- ブラウザ煙試験（1440px）: 証跡 `new Hello().greet()` をクリック →
  ビューアが出て **5 行目**を強調（ファイルは 8 行）、
  強調行の本文に引用が含まれることを確認。`pageerror` / HTTP error 0。
- `GET …/text` 実測: `encoding=UTF-8`、`line_starts=[0,21,22,43,…]`、8 行。
- fmt / clippy / test / OpenAPI 一致 / i18n 593 / build。

## 2026-11-17 — JSP scriptlet の CALLS Fact

### Added

- JSP の scriptlet から `CALLS` 事実を生成する（`analysis_engine=jsp-scriptlet`）。
  合成した Java（Jasper と同じ包み方）を tree-sitter で解析し、`method_invocation` を
  **元ファイルのバイト位置へ戻して** evidence にする。subject は
  `Screen:Jsp:<path>`、object は解決した Java メソッド。
- 解決は name+arity の索引: 候補 1 件 → `RESOLVED`、複数 → `PARTIAL` + candidates、
  0 件 → `UNRESOLVED` + 理由。JSP には型情報が無いので、ここは正直に段階を分ける。
- JSP の解析を **Java の索引構築後**へ移動（`finalize_java` が索引を返し、
  保留していた JSP をその後で解析する）。JSP 単体では呼び出し先が決まらない。

### Verification

- エンジン単体: `jsp_scriptlet_produces_calls_facts`（`demo.UserService.update(Object)`
  に解決・evidence あり）/ `jsp_scriptlet_without_target_stays_unresolved`。
  48 tests pass。
- 統合（`scripts/phase4-git-eval.py` 21/21）: `edit.jsp` を追加し、
  `Screen|Jsp:src/main/webapp/edit.jsp|com.example.Hello.greet()|RESOLVED` を実測。
  既存の増分アサーション（変更 1 / 解析 2 / callers 1）も維持。

### Note

- `analysis_run.stats` は worker が書くため、**API と worker の両方**を再ビルドする
  必要がある（前回これで誤診した）。

## 2026-11-17 — 増分解析の逆依存 1 層

### Added

- コード増分解析で、**シグネチャが変わった（または消えた）シンボル**の呼び出し元
  ファイルを解析対象へ 1 層だけ広げる。親 revision の `CALLS` 事実を使う。
  - 本体だけの変更では広げない（`code.symbol.signature IS DISTINCT FROM`）。
    コメントや実装の変更で呼び出し元まで再解析すると、増分の意味が無くなる。
  - 削除（`cur.id IS NULL`）は呼び出し元が壊れる可能性があるので含める。
  - 現行 revision に存在するファイルだけを対象にする（消えた呼び出し元は解析しない）。
- `stats` に `files_reanalyzed_for_callers` を追加。`files_changed` は
  「本当の変更数」のまま（従来は解析対象数と混ざっていた）。

### Verification

- `scripts/phase4-git-eval.py`（20/20）:
  - `Hello.greet()` → `greet(String)` のシグネチャ変更で
    `files_changed=1, files_analyzed=2, callers=1`。
  - 直後に**本体だけ**変更 → `files_analyzed=1, callers=0`。
  - `Caller.java` を追加したのでファイル数 2 → 3、revision 件数の固定値を
    相対比較へ変更（コミットを増やすたびに壊れる書き方をやめた）。

### Note

- `analysis_run.stats` は **worker** が書く。API だけ再ビルドしても反映されず、
  古い worker で実行して「機能が効いていない」と誤診しかけた（実際に一度誤診）。

## 2026-11-17 — ルール単位の派生スコープ（Phase 6 の被覆 2/14 の原因）

### Fixed

- `derive_assets` が**ルール順に全サンプルを流していた**ため、先頭の 1〜2 ルールが
  `max_drafts` を食い尽くし、残りのルールが 1 件も残らなかった（24 画面・14 ルールの
  実測で被覆 2）。**ルール間の輪番**に変更し、全ルールへ 1 件ずつ行き渡らせてから
  2 件目、3 件目へ回す。
- 計画の `scope.rule_ids` を「全ルール」から**実際にケースが付いたルール**へ変更。
  草稿上限で落ちたルールまで対象に見えると、被覆率の分母が実態とずれる。

### Added

- `POST /test/plans:derive` に `rule_ids`（任意）。計画ごとに対象ルールを指定できる。
  **未知の ID は 400**（黙って無視すると「対象にしたつもり」の計画ができる）。

### Verification

- エンジン単体: 14 ルール / 20 件で **14 ルールすべてに 1 件以上**、3 ルール / 4 件で
  `[2,1,1]` の配分（`derives` の新規テスト 2 本）。
- 統合（実 DB）: 18 ルール / 20 件で **18/18 被覆**、`drafts_truncated=35`。
  修正前は 20 件で 6〜7 ルール。
- `phase6-test-eval.py`: 全ルール被覆・`rule_ids` 指定（2 ルール → 6 件 / 対象外 0）・
  未知 ID 400 を検査。4/4・2/2 で通過。
- fmt / clippy / test / OpenAPI 一致 / i18n 590 / build。

## 2026-11-17 — SCIM の PUT / 任意 PATCH と、Neo4j 未接続時の誤報修正

### Added（SCIM）

- `PUT /scim/v2/Users/{id}`（**完全置換**）。省略属性は既定へ戻す
  （`displayName` → `userName`、`emails` → 空、`active` → true）。
  `id` / `meta` / `schemas` は読み取り専用として無視。
- `PATCH /Users/{id}` を汎用化。`add` / `replace` / `remove` を受け、
  `active` / `displayName` / `name.formatted` / `emails`
  （`emails[type eq "work"].value` を含む）を更新できる。
  **未知の path は 400**（黙って捨てると IdP は成功したと誤解する）。
- `userName`（`login_id`）は認証の識別子なので不変。`PUT` で変えると 400。
- store / app に `update_scim_user` を追加（`display_name` / `email` / `is_active`）。

### Fixed（Neo4j 未接続時の誤報）

- `GET /graph/stats` が Neo4j に繋がらないとき `neo4j_counts().unwrap_or((0,0))` で
  0 を代入し、`drift_rate = 1.0` / `drift_degraded = true` を返していた。
  これは「100% 漂流」の**誤報**で、Neo4j を止めただけで警報が上がる。
  `neo4j_nodes` / `neo4j_relationships` / `drift_rate` を `Option` にし、
  未接続は `null`、実在する 0 件は `0` と区別する。UI は `null` を
  「Neo4j 未接続」と表示する。
- 図の**読み取り**（`ontology` / `entities` / `subgraph` / `path`）は元から PG で
  動いていた（`NEO4J_DISABLED=1` で 200 を実測）。`rebuild` / drift 診断は
  本来 Neo4j が必要なので 409 のまま（成功を偽装しない）。

### Fixed（検証の再現性）

- `phase8-sso-eval.py` が前回実行のセッションを残したまま走り、**同じ DB で
  2 回目以降は必ず落ちていた**（`current` が 2 件）。実行開始時に
  当該ユーザーのセッションを消すようにした。連続 2 回で 57/57。
- `phase8-sso-eval.py` に SCIM Users の PUT 3 件 / PATCH 3 件を追加。

### Verification

- SSO/SCIM: 57/57 を**2 回連続**で通過（再現性込み）。
- グラフ: `NEO4J_DISABLED=1` で `{pg_nodes:101, neo4j_nodes:null, drift_rate:null}`、
  Neo4j 接続時は実数（`1899 / 2082 / 17.80`）を返すことを実測。
- fmt / clippy / test / OpenAPI 一致 / i18n 590 / build。

## 2026-11-17 — AI の TLS 接続と監査ログの保持期間

### Added（AI 転送）

- `OpenAiCompatProvider` の手書き TCP/HTTP を **reqwest（rustls）** に置換し、
  `http://` と `https://` の両方を受ける。`AI_CA_BUNDLE`（PEM）で社内 CA を足せる。
- **`AI_CA_BUNDLE` を設定したのに読めない場合は明示エラー**。黙って OS 既定 CA に
  落ちない（自己署名環境で「なぜか繋がらない」の原因が消えるため）。検証を無効化する
  設定は用意しない。
- 接続失敗のメッセージに `source` を連結（`error sending request` だけでは
  TLS / DNS / 接続拒否を区別できない）。

### Added（監査保持）

- `migrations/030_audit_retention.sql`: `core.maintain_audit_partitions(retention, ahead)`。
  期限切れの**月次分区を DROP** する（DELETE ではない）。`core.audit_log` の
  追記専用（app / worker から UPDATE / DELETE 剥奪）を崩さないため。対象は
  `audit_log_YYYYMM` に限定し、`systivra_scheduler` だけに EXECUTE。
- 同時に**先の月の分区を補う**。002 のコメントが「運用ジョブが毎月追加する」と
  書いていただけで実装が無く、24 か月後に INSERT が落ちる穴を塞いだ。
- worker が起動時 + 24 時間ごとに実行。`AUDIT_RETENTION_MONTHS` の既定は **0（消さない）**、
  `AUDIT_PARTITION_AHEAD_MONTHS` は 12。

### Changed（再発防止）

- `scripts/verify-db.sh` の**明示列挙をやめた**。001〜029 を 1 行ずつ書いていたため
  028 / 029 の追加時に漏れ、CI がその表を作らないまま緑になっていた。ファイル名順の
  グロブに変え、030 以降も自動で入る。

### Verification

- `AI_TLS=1 python3 scripts/phase7-agent-loop-eval.py`: CA→葉の証明書を作り、
  `transport={tls:true}` でツールループ・予算・心拍すべて通過。既定（http）も再実行して緑。
- `verify-db.sh`: 001〜030 全通過。監査は「期限切れ分区を落とせる / 実際に消える /
  `retention=0` で消さない / app から呼べない」の 4 点を実測。
- worker 実測: `AUDIT_RETENTION_MONTHS=12` で起動 → `dropped:["audit_log_202001"]`。
- fmt / clippy / test / OpenAPI 一致 / i18n 589 / build。

## 2026-11-17 — 小清理（UI のハードコード / 死んだ契約フィールド）

### Fixed

- `IndexesPage` が埋め込みモデル名を 2 つ直書きしていた。`GET /projects/{pid}/embedding-models`
  を追加し（`corpus.embedding_model` の `enabled` を返す）、UI はそこから選択肢を作る。
  モデルが 1 つも無いときは作成ボタンを無効化し、`indexes.noModels` を表示する。
- `TestPage` の「規約を抽出」が **サンプル 3 行を送っていた**（`SAMPLE_SOURCES`）。
  ユーザーが入力したソースだけを送る編集 UI に置き換え。空のときは抽出ボタンを無効化。
- `ApprovalView.run_id` は常に `NULL`（MCP 起票は `None`、Workflow 起票は
  `workflow_run_id` 側）で、フロントの `run_id` 分岐も到達不能だった。契約と分岐を削除。
  DB 列は残す（migration は forward-only、削除しても利点が無い）。

### Unchanged（意図的に直さない）

- graph rebuild / drift が Neo4j 未設定で 409 `CAPABILITY_UNSUPPORTED` を返すのは**正しい**。
  Neo4j が無いのに再構築を「成功」と返すのは graceful ではなく**嘘**。メッセージは
  「Neo4j projector が設定されていません」で原因が分かる。

### Verification

- `GET …/embedding-models` 実測: `[{local-hash-1024,rev 1,1024d},{local-hash-1024-v2,rev 2,1024d}]`。
- `GET …/approvals` のレスポンスに `run_id` が無いことを実測。
- ブラウザ煙試験（1440px）: 索引頁の選択肢 2 件 / 作成ボタン有効、規約頁は初期 1 行 +
  追加で 2 行、抽出ボタンは未入力で無効・入力後に有効、`pageerror` / HTTP error 0。
- fmt / clippy / test / OpenAPI 一致 / i18n 589 / build。

## 2026-11-17 — 開発環境と文書の突き合わせ（残件）

### Fixed

- `docker-compose.yml` の initdb が **024 で止まっていた**。025〜029 の 5 本を
  追加し、28 本（001〜019 / 021〜024 / 025〜029）を番号順に、
  `roles.sql` を最後（90）に置く形へ揃えた。A-01 の `docker compose up` 経路でも
  028 / 029 の表（`graph_meta.projection_drift`、`core.rate_limit_bucket`、
  `project_member.role_source`、`outbox_event.locked_by/locked_until`）が作られる。
- `docs/phase3/acceptance.md`: 「改版切替の tombstone = 未実装」は**失実**だった。
  `POST …/revisions/{rid}:activate` → `supersede_document_revision` →
  `DocumentRevisionSuperseded` → projector が旧版ノードを削除、まで実装済み。
  `scripts/phase2-revision-eval.py` で実測（旧版 Neo4j 0 / 新版 101 /
  PG tombstone 101 / superseded publish 1 / 監査 1）。
- `docs/phase6/acceptance.md`: `NEEDS_CLARIFICATION` と Q-01 の
  SSE / Markdown / PDF を「未実装」と書いていたが、どちらも Phase 5 で完了済み。
  実装済みへ改め、Phase 5 受入への参照を付けた。

### Verification

- `scripts/verify-db.sh`（001〜029）全通過。
- `scripts/phase2-revision-eval.py` 全通過（上の実測値。Neo4j 込み）。
- `docker-compose.yml`: YAML パース + initdb 29 ファイル（28 マイグレーション +
  roles）の順序を機械検査。**compose 自体は未起動**（開発機に Docker 無し）。
- fmt / clippy / test / OpenAPI 一致 / i18n 583 / build。

## 2026-11-08 — Azure Database for PostgreSQL 対応

### Changed（設計）

- **`BYPASSRLS` をやめた。** `systivra_scheduler` の横断閲覧を RLS 方針
  `scheduler_scope`（`FOR ALL TO systivra_scheduler USING (true)`）で表現する。
  対象は許可リストの 4 表: `core.job` / `core.project` / `ai.approval_request` /
  `test.test_execution`。
  - Azure Database for PostgreSQL では PG16 未満、`azure_pg_admin` が非管理者に
    `BYPASSRLS` を付与できない（[公式](https://learn.microsoft.com/ja-jp/azure/postgresql/security/security-access-control)）。
    RDS / Cloud SQL も制約が違うため、属性に依存すると移植できない。
  - 方針は `pg_policies` に並ぶので「誰が何を横断できるか」が一覧できる。
    方針は権限を付けない（RLS はフィルタのみ。GRANT は roles.sql が管轄）。
  - 既存環境の normalize も roles.sql が行う（`ALTER ROLE ... NOBYPASSRLS`）。
    CREATE 時だけ見ていると、古いロールが属性を持ち続ける。
- `scripts/verify-db.sh`: `scheduler` が BYPASSRLS を持たないこと、方針が 4 表に
  あること、方針が app に適用されないことを検査。test / ai の方針数を
  11→12 / 10→11 に更新（横断方針 1 件が増えたため）。

### Added（Azure デプロイ手引）

- `deployment/azure/README.md`: 接続文字列（`sslmode=require`）、
  `azure.extensions` への `vector,pg_trgm` 登録（**マイグレーションの前**）、
  バックアップ / PITR（プラットフォームの自動バックアップ + `az ... restore`）、
  RPO の 2 分解、組み込み接続プールを**使ってはいけない**理由
  （トランザクション プーリングが `SET LOCAL app.project_id` をセッション間で漏らす）、
  `verify-db.sh` を Azure で実行しない理由、デプロイ順序。
- `.env.example` / `README.md`: Azure の `DATABASE_URL` 例と手引への導線。
- `docs/phase8/operations.md`: RPO を論理（24h）/ 物理（最大 5 分）に分割。
  PITR は自前 PG のみ同じ設定を適用でき、マネージド PG はプラットフォーム側を使う。

### Fixed（実装）

- **RLS 下で outbox の publish が止まっていた。** publish と `graph_meta.projection_state` の
  更新を同じ未スコープ tx で書いていたため、`projection_state` の `WITH CHECK` で
  失敗し、publish 済みフラグが巻き戻ってイベントが 5 分のリース切れまで残った。
  publish は未スコープ tx、`projection_state` はプロジェクト別のスコープ付き tx に分離。
- `core.session` の掃除に必要な `SELECT/UPDATE/DELETE` を scheduler へ付与。
- `verify-db.sh` にセッション掃除権限の検査を追加し、未適用だった 028 / 029 を
  適用対象へ追加（claim 索引・`projection_drift` の RLS / `rate_limit_bucket` /
  `role_source` を検査）。029 の付与は実利用者（app）だけに揃えた。
- `scripts/scheduler-rls-eval.py`: NOBYPASSRLS 下で CODE_SYNC / CODE_ANALYZE /
  TEST_RUN prepare / outbox drain / セッション掃除 / 保持期限 UPDATE / corpus 非可視を
  12 チェックで実測（12/12）。

### Fixed（検証スクリプト）

- `phase7-agent-loop-eval.py` が**ポート衝突を検出していなかった**。前回の API が
  残っていると新プロセスは bind に失敗して即死するのに、`wait_http` は旧プロセスに
  当たって成功し、古い DB のデータを読んで意味不明な AssertionError になっていた。
  `assert api.poll() is None` を追加。

### Verification

- `verify-db.sh` 001〜029 全通過（BYPASSRLS なし + 方針 4 表 + 028/029 の
  claim 索引・projection_drift・rate_limit_bucket・role_source）。
- E2E: `phase7-eval` / `phase6-test-eval` / `job-recovery-eval` /
  `phase7-agent-loop-eval` / `phase7-mcp-eval` / `phase6-runner-eval` すべて緑
  （worker は `systivra_scheduler` のまま。方針だけで横断閲覧できている）。
- ドキュメント間の相対リンクを機械検査（破断 0）。

## 2026-11-08 — Phase 2 改版管理: 改版登録・切替・版指定検索・graph tombstone

### Added

- 改版 API: `POST /projects/{pid}/documents/{did}/revisions`（改版登録）、
  `GET /documents/{did}/revisions`（履歴）、
  `GET /documents/{did}/revisions/{rid}/content`（原本）、
  `POST /projects/{pid}/documents/{did}/revisions/{rid}:activate`（切替）。
  切替は `core.document_revision.status` / `corpus.chunk.is_current` /
  `document.current_revision_id` を同一 transaction で更新する。
- 切替時に旧 revision のグラフ実体を PG で tombstone し、
  `DocumentRevisionSuperseded` を outbox へ。worker / projector は Neo4j の
  旧 revision ノードを削除し、切替先の構造を PG から再投影する。
- 検索は `filters.revision_id` 指定時のみ `is_current` を外し、非現行版を引ける。
  既定は従来どおり現行版のみ。
- 文書画面に改版履歴（CURRENT / SUPERSEDED、切替、原本、この版で検索）。
  改版 ID を `SearchPage` の `revision` パラメータへ引き継ぐ。
- `scripts/phase2-revision-eval.py`、`apps/web/scripts/ui-check-phase2-revisions.mjs`
  （`npm run check:ui:phase2-revisions`）。

### Verification

- v1 / v2 の PDF を登録・解析し、v2 現行時に既定検索は v2 のみ、`revision_id=v1` で
  v1 の 20 件を取得。v1 へ切替後、既定検索が v1 に反転。
- 切替で Neo4j の旧版ノード **0**、PG `deleted_at` **101**、切替先 **101**、
  監査 `document.revision.activate` 1 行、旧版原本はバイト一致。
- fmt / clippy / test **233** / OpenAPI 一致 / i18n 583 / build / verify-db 001–029 /
  UI 1440・607（pageerror 0）が緑。

## 2026-11-08 — Phase 8 残件: 共有レート制限・フロントチャネル logout・SCIM ETag/Bulk

### Added

- **共有レート制限**: `AUTH_RATE_LIMIT_BACKEND=pg` で `core.rate_limit_bucket` の
  固定窓（60 秒）を使い、複数 API で合算する。PG 障害時はメモリへ退避。
  API 2 本（容量 6）に 3 + 3 回失敗 → 7 回目が両方 429 + `Retry-After` を実測。
- **フロントチャネルログアウト**: `GET/POST /api/v1/auth/oidc/frontchannel-logout`。
  `iss` 不一致は 400、`iss` + `sid` 一致で sid のセッションを失効（200）、
  監査 `auth.sso.frontchannel_logout`。mock IdP のログイン後に `/me` 401 を実測。
- **SCIM 拡張**: `meta.version` と ETag（If-None-Match 304 / If-Match 412）、
  Groups PATCH（displayName / members / role）、Bulk（最大 50 操作、`failOnErrors`）、
  ServiceProviderConfig の bulk / etag を有効化。
  グループ解除時の SCIM 由来ロール降格（`core.project_member.role_source`、
  OWNER と手動付与は対象外）。
- migration `029_enterprise_ops.sql`（`core.rate_limit_bucket` / `role_source`）。
  OpenAPI に frontchannel-logout を追加。
- `scripts/phase8-sso-eval.py` に 11 チェックを追加し **50 / 50** へ。

### Verification

- fmt / clippy / test **233** / OpenAPI 一致 / i18n 573 / build / verify-db 001–029 /
  Phase 8 E2E 50/50 / UI 1440・607（pageerror 0）が緑。
- SAML / オフサイト WAL / KMS / PG レプリカ / SIEM 側重複排除 / SCIM PUT 完全置換は
  外部依存・未実装として `docs/phase8/acceptance.md` に明記。

## 2026-11-08 — Phase 3 投影運用: 影ラベル再構築・日次漂流・複数 projector

### Added

- **影ラベル無停止再構築**（detail/07 §5 / G-06 / G-07）:
  `POST /graph/rebuild` が `Entity__<8hex>` に 1,000 件ずつ投影 → 差分追従 →
  検証（差分 0）→ ラベル入替 → 旧ラベル削除。`projection_build` に
  BUILDING / VERIFYING / SWITCHED / FAILED / ABORTED を残す。
  `POST /projects/{pid}/graph/rebuild/abort` で中止でき、旧グラフは無傷。
- **日次漂流検出**（G-09 / I-6）: worker が起動時 + 24 時間ごとに PG / Neo4j の
  件数を比較し `graph_meta.projection_drift` に記録。劣化時は監査
  `graph.drift.detected`。`GET /graph/stats` に未消費イベント数・直近 drift・
  最終再構築を追加し、グラフ画面に表示。
- **複数 projector の並走**: `core.outbox_event` に `locked_by` / `locked_until` を
  追加し、`FOR UPDATE SKIP LOCKED` の claim リースで配る（stale lock は再取得）。
  2 worker 並走で重複・欠落 0 を実測。
- migration `028_graph_projection_ops.sql`、`NewProjectionDrift`、
  `GraphBuildView` / `GraphDriftView` / `GraphRebuildAbortResponse` 契約。
  `systivra_scheduler` に `core.project` の SELECT を付与（日次漂流の列挙用）。
- `scripts/phase3-graph-ops-eval.py`、`apps/web/scripts/ui-check-phase3-ops.mjs`
  （`npm run check:ui:phase3-ops`）。

### Verification

- E2E: 影ラベル 17 ノード / 12 辺で SWITCHED、ABORT で旧グラフ維持、差分追従で件数一致、
  漂移 1 件削除 → degraded 検出 + 監査、2 worker が 29 イベントを 4 / 25 で分担。
- fmt / clippy / test **233** / OpenAPI 一致 / i18n 573 / build / verify-db 001–028 /
  UI 1440・607（9 チップ、pageerror 0）が緑。

## 2026-11-08 — Phase 6 正式受入: 24 画面 / 300 ルール・失敗モード・保持・VERIFIES 投影

### Added

- **SAMPLE 24 画面 / 300 ルール**の合成 fixture（`samples/sample-web/sample/s/01..24/edit/`）と
  正解集（`samples/phase6/golden.json`）。24 計画で **1,200 組**のデータを派生し、
  承認 120 ケースを実行して初回合格率 **100%** / 正解集一致 **100%** を実測。
  100 ケース / 4 並列は **12.32 秒**。`scripts/phase6-sample-eval.py`。
- `derive` の `base_path` を API から指定できるようにし、画面ごとの計画へ分けた。
- Runner（`workers/runner/runner.mjs`）に `detail/09` §13 の失敗モードを実装:
  先頭 3 件全滅で `ENV` へ切替えて run 停止（残り `SKIPPED`）、flaky 集計、
  `DATA` で reset 強制、成果物 0 件は `UPLOAD_FAILED` + run 警告、環境ロック待ち、
  ケース 180 秒 / run 24 時間上限。`scripts/phase6-failure-eval.py` が 9 シナリオを実測。
- `storage_state` の鮮度確認（`STORAGE_STATE` / `STORAGE_STATE_MAX_AGE_MIN`）と
  run 開始時のデータ seed / reset（`DATA_MODE` / `SEED_URL` / `RESET_URL`）。
  期限切れ / 欠落は run を作らず `ENV` で中断する。
- 成果物の容量上限と保持: trace 20 MB（超過は `TRUNCATED`）、run 合計 20 GB
  （超過後は trace 無効）、90 日 / trace 30 日の保持で実体を削除し `EXPIRED` を記録。
  `POST /projects/{pid}/test/artifacts:expire` と
  `POST /projects/{pid}/test/runs/{rid}/artifacts:cleanup` を追加し、worker が日次で適用する。
  UI に成果物チップ（`TRUNCATED` / `EXPIRED` / `UPLOAD_FAILED`）と削除ボタンを追加。
  `scripts/phase6-retention-eval.py` が上限・冪等・worker 日次を実測。
- `TestCase -[:VERIFIES]-> Requirement` を **outbox 経由で Neo4j へ投影**。
  `derive` が同じ transaction で `EntityUpserted` / `RelationshipUpserted` を積み、
  worker の projector が MERGE する。Neo4j の `VERIFIES` は `resolution=INFERRED`、
  Requirement は `natural_key=rule:<uuid>`。`scripts/phase6-graph-eval.py` で
  PG と Neo4j の件数一致（3 / 13 / 12）を実測。`natural_key` を Neo4j に保存する。
- Runner 単体テスト（`workers/runner/runner.test.mjs`、8 件）を追加し、
  `.github/workflows/ci.yml` の `runner` ジョブで実行する。

### Verification

- `cargo test --workspace`: **233 passed** / fmt / clippy / OpenAPI 一致。
- `scripts/verify-db.sh`: 001〜027 全項目通過。
- i18n 569 keys / frontend build / Phase 6 UI（1440 / 607）が緑。
- 受入の詳細と未検証（Collector 分離 / 16 ワーカー / 実案件 90 秒）は
  `docs/phase6/acceptance.md` に記載。

## 2026-11-08 — 日本語検索: 保存済み chunk の再 tokenize

### Fixed

- ドキュメントは「形態素分割（日本語）は未実装で `住所` では当たらない」と
  書いていたが、**Lindera + 内嵌 IPADIC は実装済み**（単体テストあり）。
  真の原因は `corpus.chunk.tokenized` が保存済みの古い値で固定され、
  `fts`（`to_tsvector('simple', tokenized)` の生成列）が追随しないこと。
  本文に `住所` が在っても索引に語彙が無く 0 件になっていた。

### Added

- `POST /api/v1/projects/{pid}/knowledge/retokenize`: 現行 tokenizer で
  `tokenized` を最大 5000 件ずつ作り直す。`updated` / `examined` / `remaining`
  を返し、`remaining=0` まで繰り返せる。`DocumentIngest` の write 権限が必要、
  監査 `knowledge.retokenize` を残す。`fts` は生成列なので自動で追随する。
- `RetokenizeResponse` 契約、OpenAPI / TS 型を再生成。
- バッチは**古い行だけ**を選ぶ（本文に和文があるのに `tokenized` に和文が
  無い行）。全件を毎回読むと更新済みの先頭 5000 件がまた返って
  `remaining` が減らず、呼び出し側が永久ループしていた。
- `scripts/knowledge-retokenize-eval.py`: 古い `tokenized` を再現 → `住所` 0 件
  → retokenize → 1 件、`fts` 命中 0 → 1、再実行は
  `updated=0` / `examined=0` / `remaining=0`（収束と冪等を両方検査）。

### Verification

- `{"before_hits":0,"rebuilt":{"updated":1,"examined":1,"remaining":0},
  "after_hits":1,"fts_before":0,"fts_after":1,"idempotent_updated":0}`
- fmt / clippy / test / OpenAPI / i18n / frontend build が緑。

## 2026-11-08 — 処理中の心拍を 2 worker で実測

### Added

- これまで「stale 窓を超える job kind が検証環境に無い」として
  **処理中の心拍だけ未実測**だった。`scripts/mock-llm.py` に検証用の遅延
  （`MOCK_SLOW_HEARTBEAT` / `MOCK_LLM_SLOW_SEC`）を足し、
  `phase7-agent-loop-eval.py` で `AGENT_RUN` を意図的に長くした。
- 同 eval が `WORKER_STALE_SEC=3`（心拍 1 秒間隔）の worker を**2 台**起動し、
  片方が処理中にもう片方が回収を試みる状況を作る。

### Verification

- `heartbeat_during_processing = {beats: 10, status: SUCCEEDED_WITH_ERRORS,
  attempt: 1, workers: 2}`。
  心拍が 10 回進み、2 台目に奪われず `attempt=1` のまま完了。
  心拍が無ければ stale 3 秒で再キューされ `attempt=2` になっていた。
- 回収側が効くことは `job-recovery-eval.py` で別途実測済み。
  2 つを合わせ「新しければ奪われない／途切れれば回収される」を実測で示した。
- `docs/phase8/operations.md` の「未実測」を削除。実案件規模の多重度は依然未検証。

## 2026-11-08 — 承認の起票を本人で隔離する

### Fixed

- `pending_approval` が `action` + `payload` だけで既存 PENDING を探していた。
  別のユーザーが同じツール・同じ引数で起票していると**その人の承認 ID を返し**、
  相手が承認しても `approval_pass` は `requested_by` 不一致で使えず、
  こちらは 423 のまま永久に進まなかった。
- 承認 ID の安定ハッシュにも起票者を混ぜた。これが無いと別ユーザーが同じ引数を
  投げたとき `ON CONFLICT (id) DO NOTHING` で相手の ID を返してしまう。

### Verification

- `phase7-eval`: 同一 action / 引数の他人の PENDING を DB に置き、
  `tools/call` が**別の** `approval_id` を返すことを実測。
  承認→1 回実行→再呼び出し 423 の既存フローも引き続き緑。
- fmt / clippy / test / OpenAPI が緑。

## 2026-11-08 — job 回収をイベントに残す

### Fixed

- `requeue_stalled` が状態だけを書き換えていた。`/jobs/{id}/events` には
  「RUNNING で始まった」という行しか残らず、後から見ると「なぜ急に FAILED に
  なったのか」「なぜ再キューされたのか」が分からなかった。
- `QUEUED` 復帰には `progress` / `phase=RECOVERED` / `reason=stalled_heartbeat`、
  試行切れの `FAILED` には `error` / `code=WORKER_HEARTBEAT_LOST` と
  `attempt` / `max_attempts` を、更新と同じ CTE で挿入する（状態と記録が分離しない）。

### Verification

- `job-recovery-eval`: `progress|stalled_heartbeat` と
  `error|WORKER_HEARTBEAT_LOST` の両イベントを実測。
- fmt / clippy / test / OpenAPI が緑。

## 2026-11-08 — ドキュメント整合性監査（コード変更なし）

### Fixed

- `README.md` / `08-実装計画.md` / `phase7/acceptance.md` が今も
  「12 ツール中 11 本が実行可能」と書いていた。`test.run.execute` は承認→1 回実行
  まで実装済みなので、「11 本は即実行 / 1 本は承認後」に改めた。
- `phase7/acceptance.md` の `Markdown 出力 = 未実装` は**同じ行の注記と矛盾**していた
  （「Phase 5 追補で実装」とある）。Phase 5 で実装・実測済みとして整理。
- 「外部書き込みの承認フローは未接続」が、ローカル 12 Tool の承認フロー（接続済み）
  と混同されうる記述だった。**外部 MCP Client 経由の Tool** に限る旨を明記。
- 古い現行手順の値を更新: `verify-db.sh` 001〜024/025 → **001〜027**、
  i18n 556 keys → **564 keys**、`phase6` の再現コマンド 001〜015 → 001〜027。
- 各 phase の受入表に残る `001〜0xx` / キー数は**その時点の履歴値**であること、
  現行値は phase7 §1・§2 を正本とすることを README に明記。
  過去の実測値を書き換えて「当時は無かった検証をした」ように見せない。

## 2026-11-08 — 承認待ちに期限を付ける（EXPIRED を実装）

### Added

- `status` の enum に `EXPIRED` は在ったが、PENDING をそれに遷移させるコードが
  **無かった**。1 か月前の依頼でも今日「承認」でき、判断者は当時の文脈を持たない。
- worker がティックごとに `APPROVAL_TTL_SEC`（既定 86400 = 24 時間）を過ぎた
  PENDING を `EXPIRED` に閉じる。判断者は立てない（`decided_by` は触らない）。
- `EXPIRED` への `decide` は store の `WHERE status='PENDING'` により 409。

### Verification

- `job-recovery-eval`: 25 時間前の PENDING → `EXPIRED`、1 分前の PENDING は据え置き。
- `phase7-eval`: `EXPIRED` な承認への APPROVE → 409。
- fmt / clippy / test / OpenAPI が緑。`.env.example` に `APPROVAL_TTL_SEC` を追記。

## 2026-11-08 — 影響分析: 冪等キーと草稿のずれを修正

### Fixed

- `enqueue_impact_assessment` の冪等キーは依頼内容から決まるが、**草稿行は
  作り直されうる**（バックアップ復元、検証用のリセットなど）。その状態で同じ依頼を
  投げると、返ってくる job は*前の*草稿を処理した完了済みの job になり、新しい草稿は
  `PENDING` のまま取り残されていた。API は「QUEUED」と答え、job も SUCCEEDED に
  見えるので、呼び出し側からは成功に見える。
- 完了済み job が返り、かつ草稿が `SUCCEEDED` でない場合は、時刻を付けた別キーで
  投入し直す。正常系（草稿が完了済み）の冪等性は変えない。

### Verification

- 回帰で発見: Phase 6 のリセット後に Phase 7 を流すと `impact_get_report` が
  `report=null`。修正後は draft `PARTIAL` + report 有り、job は
  `impact:<digest>` と `impact:<digest>:<millis>` の 2 本（前者が前回、後者が今回）。
- Phase 6 E2E / Phase 6 Runner E2E / Phase 7 E2E が緑。fmt / clippy / test も緑。

## 2026-11-07 — Phase 6/7 追補: 環境ガードを fail-closed に

### Fixed

- `guard_execution`（R-07）が **fail-open** だった。「`PRODUCTION` と等しいか」で
  判定していたため、`prod` / `PRODUCTION `（空白付き）/ 未知の環境名が
  「本番ではない」と解釈され、破壊的ケースが素通りしていた。
  **許可リスト**（`LOCAL` / `STAGING` 以外は実行しない）に変更。
- `validate_import` の `destructive_in_production` も同じ形に揃えた。片方だけ
  「PRODUCTION か」で見ると、未知の環境名で 2 つの判定が食い違う。
- REST の `test/runs` は `PRODUCTION` を**受け付けない**。設計は「正式環境での
  実行は承認必要」だが、REST 側に承認を通す経路が未接続。素通しにすると
  実行権限だけを持つ人が承認なしで本番に流せる。

### Verification

- 単体テスト追加: `prod` / `PRODUCTION ` / `PREPROD` / 空文字では破壊的ケースを
  実行しない。`LOCAL` / `local` / `STAGING` / `staging` では実行する。
- Phase 7 E2E: `guard_kind=PROD` → 400、`guard_kind=PRODUCTION` → 400。
- fmt / clippy / test（engine-test 28 件）/ OpenAPI が緑。

## 2026-11-07 — Phase 7 追補: 予算 4 項目をすべて判定する

### Fixed

- `BudgetUsage.wall_time_sec` / `cost_usd` が常に 0 で、`max_wall_time_sec` と
  `max_cost_usd` が**飾り**だった（判定関数は見ていたが、計測していなかった）。
  Agent ループで経過時間を毎ターン測り、トークンからコストを積む。

### Added

- `providers::AiPricing`。`AI_PRICE_INPUT_PER_1M` / `AI_PRICE_OUTPUT_PER_1M`
  （USD / 100 万トークン）から単価を読む。**単価をコードに埋めない**。
- `agent_run.cost` に `wall_time_sec` / `cost_usd` / `priced` を追加。
  単価未設定なら `cost_usd=null` / `priced=false`（0 ドルと区別する）。

### Verification

- mock LLM（11 + 7 トークン）で `max_cost_usd=0.000001` →
  `BUDGET_EXCEEDED` / `budget=max_cost_usd`、`cost_usd=1.8e-05`。
  通常予算の run は `priced=true` / `cost_usd=3.6e-05`（2 コール）。
- `AiPricing` の単体テスト 2 本（未設定は判定不能、負トークンは 0 扱い）。
- fmt / clippy / test / OpenAPI が緑。`.env.example` に単価 2 項目を追記。

## 2026-11-07 — Phase 8 追補: worker 異常終了後のジョブ回収

### Fixed

- 処理中に心拍を打っていなかった。`WORKER_STALE_SEC`（既定 15 秒）を超える job は
  別 worker から「落ちた」と見なされ、**同じ job が二重に走る**状態だった。
  worker は job を処理している間 `WORKER_STALE_SEC / 3` 間隔で `heartbeat_at` を更新する。
- `requeue_stalled` が試行回数を見ていなかった。プロセスごと落とす job は
  `QUEUED` に戻り続け、永久に再実行されていた。`attempt >= max_attempts` の job は
  `FAILED` / `error.code = WORKER_HEARTBEAT_LOST` で**止める**。
- worker の回収ログを出す（`stalled jobs recovered`）。従来は黙って回収していた。

### Added

- `scripts/job-recovery-eval.py`。DB に直接 job 行を作り、回収・再クレーム・
  停止・非奪取の 4 点を実測する。

### Verification

- `{"recoverable":{"status":"FAILED","attempt":2},`
  `"poison":{"status":"FAILED","attempt":3,"code":"WORKER_HEARTBEAT_LOST"},`
  `"alive":{"status":"RUNNING","attempt":1}}`
- fmt / clippy / test が緑。`verify-db.sh` はスキーマ変更なし。

## 2026-11-07 — Phase 7 追補: 承認の起票元と使用済みを画面に出す

### Added

- `ApprovalView` に `workflow_run_id` / `run_id` / `consumed_at` を追加。
  これまで Workflow 由来と MCP 由来の承認が同じ形で並び、API からも
  「どの run の承認か」「もう使えないか」が判別できなかった。
- 承認一覧に**起票元**列（Workflow / MCP / Agent）を追加。`consumed_at` がある
  ものは「使用済み」を併記する（`status=APPROVED` のままなので、無いと
  まだ使えるように見える）。
- i18n 5 キー（ja / en / zh-CN）。564 キー。

### Changed

- `scripts/phase7-eval.py` の承認絞り込みを `requested_by` の文字列から
  `workflow_run_id` に変更（契約で判別できるようになったため）。
  MCP の許可証が一覧で `consumed_at` 付き・`workflow_run_id=null` であることも検査。
- `ui-check-phase7` に「承認行が 5 セル」「使用済みが見える」を追加。

### Verification

- Phase 7 E2E: 承認 → 実行 → 再呼び出し 423、一覧で `consumed_at` あり。
- UI: `{"agents":1,"mcp":1,"workflows":2,"workflowRuns":2,"approvals":5,"columns":1,"errors":[]}`。
- fmt / clippy / test / OpenAPI（再生成）/ i18n 564 / frontend build が緑。

## 2026-11-07 — Phase 7 追補: MCP の承認を「1 回の実行への許可証」に

### Added

- `027_approval_consume.sql`: `ai.approval_request.consumed_at` と部分索引
  `t7_approval_pass_idx`。承認を 1 回の実行で消費する。
- `App::request_tool_approval` / `App::take_tool_approval`。承認必須ツールの
  呼び出しは、未消費の承認があれば**消費して通し**、無ければ起票して 423。
- `Store::approval_pass` / `consume_approval` / `pending_approval`。
  照合は `action` + `payload` の **jsonb 等価**（引数まで含む）。
  起票者本人・未消費・10 分以内だけを許可証として認める。

### Changed

- MCP `tools/call` の 423 応答に `approval_id` を含める。従来は「承認が必要」で
  終わり、承認しても実行する経路が無かった（**行き止まり**）。いまは
  起票 → 承認 → 同じ引数で再呼び出し → 1 回だけ実行、まで通る。
- 同じ引数の連打では承認依頼を増やさない（安定 ID + PENDING 再利用）。

### Verification

- 未承認 → 423（`approval_id=c8a2137d-…`）、同引数の再呼び出し → 同じ ID、
  引数を 1 つ変えた呼び出し → 別 ID。
- 承認 → 同引数で実行し test run `95f9c211-…` を 1 件作成。再呼び出し → 423。
  DB 上も `mcp.call:test_run_execute` は APPROVED かつ `consumed_at` 済みが 1 行。
- fmt / clippy / test / OpenAPI / `verify-db.sh` 001〜027 / Phase 7 E2E が緑。

## 2026-11-07 — Phase 7 追補: `test.case_generate` を「既存計画への追記」に

### Changed

- `DeriveTestPlanRequest.plan_id` を追加。指定すると**計画を新規作成せず**、
  その計画へ草稿ケースを追記する。追記は計画の `scope`（rule / impact item /
  not_covered）を union で更新し、`impact_id` は最初の派生元を残す。
  承認済み（`APPROVED`）の計画へは追記しない（409）。
- `DeriveTestPlanResponse` に `appended` と `plan_case_count` を追加。
  `draft_case_count` は**その呼び出しで生成した数**で、計画の総数ではない。
- `test_plan_generate` は新規作成のみ（`plan_id` を渡すと 400）、
  `test_case_generate` は追記のみ（`plan_id` 必須、無ければ 400）。同じ派生器に
  流していたため、区別が付かないまま「毎回新しい計画ができる」状態だった。
- `input_schema` を実態に合わせた（`test_case_generate` は `plan_id` 必須）。

### Verification

- 追記: 4 件の計画へ 20 件を派生 → `appended=true`、`plan_id` 不変、
  `plan_case_count=20`（4 件は id が一致し `ON CONFLICT DO NOTHING`、
  新規は 16 件。`created_at` が 2 時刻に分かれることで確認）。
- 取り違え: `test_case_generate` に `plan_id` 無し → 400、
  `test_plan_generate` に `plan_id` 有り → 400。
- Q-01 経由（`plan_id=None`）の派生は従来どおり。`phase5-inquiry-eval` が緑。
- fmt / clippy / test / OpenAPI（再生成）/ `verify-db.sh` 001〜026 / i18n /
  frontend build / Phase 7 E2E が緑。

## 2026-11-07 — Phase 7 追補: 承認後の破壊的実行（`test.run.execute`）

### Added

- 能力 `test.run.execute` を実装した。`CreateTestRunRequest`（`name` / `plan_id` /
  `environment`）を Workflow run の `input` から受け取り、`QUEUED` の test run を
  作る。worker が `case_count` を確定して `READY` にし、**Runner は起動しない**。
- `026_workflow_actor.sql`: `ai.workflow_run.requested_by`。capability ノードの
  実行主体は「その run を起動した人間」で、`Authenticated::for_job` で復元する。

### Changed

- Workflow の非 read capability ノードを、**承認ノードを経路上に持つ定義**に限り
  許可するようにした（`approval_preceded`）。判定は `start` からその node への
  経路上に承認があること。状態を `(node, 承認済み)` に広げて到達可能性を見るので、
  「定義のどこかに承認ノードがある」だけでは通らない。
  従来は非 read を一律 400 で拒否しており、破壊的操作の実行経路が存在しなかった。
- capability ノードに run の `input` を引数として渡す（従来は空オブジェクト）。
  これで `knowledge.search` の `query` や `test.run.execute` の `environment` を
  定義側でなく実行時に与えられる。

### Verification

- 承認あり: `start → gate → exec(test.run.execute) → end` を登録し、
  `WAITING_APPROVAL`（この時点で `exec` の node_run は無い）→ 承認 →
  `SUCCEEDED`、`exec` が `PASSED` で test run `12e817f2-…` を作成、
  `case_count=1`、DB 上も `READY`。
- 承認なし: 同じ `test.run.execute` 定義は 400。
- fmt / clippy / test / OpenAPI / `verify-db.sh` 001〜026 / Phase 7 E2E が緑。

## 2026-11-07 — Phase 7 追補: MCP 12 ツールの実行可否を §4.7 に合わせる

### Fixed

- 草稿生成 `test_plan_generate` / `test_case_generate` の `approval_required` を
  `false` にした。`04-コアエンジン.md` §4.7「人間との境界」は
  **テストケース生成=承認不要（草稿）**、**正式環境でのテスト実行=承認必要**と
  定めており、旧定義は境界が逆転していた（草稿すら 423 で作れなかった）。
  承認必須は `test_run_execute` だけになる。

### Added

- `tools/call` が要求者の `Authenticated` を能力実行まで渡すようにした
  （`execute_capability(Some(auth), ..)`）。`knowledge.search` /
  `impact.analyze` / 草稿生成は身元が無ければ実行しない。
- Agent のツールループは `agent_run.requested_by` から身元を復元する
  （`Authenticated::for_job`）。**Agent ではなく依頼した人間**の権限で判定する。
- `knowledge_search` / `impact_analyze` / `test_plan_generate` /
  `test_case_generate` の `input_schema` を具体化。

### Changed

- `ai/overview` の `degraded` から `workflow_editor_not_implemented` を削除した。
  SVG エディタを実装した後も「未実装」を返し続けており、画面に実装済みの機能が
  降格として出ていた。降格は**実際にできないこと**だけを並べる。
- `roles.sql`: `systivra_worker` / `systivra_scheduler` に
  `core.project_member` の **SELECT のみ**を付与。worker が job 起動者のロールを
  実行時に引き直すため（`requested_role` の snapshot では降格を反映できない）。

### Verification

- `tools/call` 実測: read 9 本すべて実行（`knowledge_search` は実 `search_id`、
  `graph_trace_path` は found、`coverage_get` は snapshot 無しで
  `coverage_not_computed` を明示）、草稿 2 本は同一 `plan_id` を返す冪等動作、
  `test_run_execute` のみ 423、未知ツール 400。
- Agent ループ実測: `knowledge.search` だけを持つ Agent で step `PASSED`、
  返送 tool 結果に `SRH-…` を確認。ホワイトリスト外は従来どおり
  `AGENT_CAPABILITY_DENIED`。
- fmt / clippy / test / OpenAPI / `verify-db.sh` 001〜025 / Phase 7 E2E /
  agent-loop E2E が緑。

## 2026-11-07 — Phase 7 追補: MCP 読み取りツールを 7 件へ

### Added

- `tools/call` で `graph_query` / `graph_trace_path` / `code_get_symbol` /
  `knowledge_get_evidence` を実行可能にした。`graph_query` は実体 ID で隣接、
  文字列で実体検索。`code_get_symbol` は FQN / 単純名の部分一致。
- 12 ツールの `input_schema` を具体化（`graph_query` / `graph_trace_path` /
  `code_get_symbol` / `knowledge_get_evidence`）。

### Verification

- `graph_query` 2 件、`code_get_symbol` 6 件、`knowledge_get_evidence` found。
  `test.run_execute` は 423、未知ツールは 400 のまま。
- fmt / clippy / test / OpenAPI / `verify-db.sh` 001〜025 / Phase 7 E2E が緑。

## 2026-11-07 — Phase 5/7 追補: Impact の AI 叙述

### Added

- `POST /impacts/{iid}/narrate`。Q-01 と同じ Provider / 未設定時の扱い。
  AI 未設定なら `narrative=null` + `ai_unavailable`、設定時は `ai_inferred` を付けて
  `impact.assessment_draft.report.narrative` に保存する。
- `ImpactAssessmentDraft.narrative` / `narrative_source`。Impact 画面に
  「AI に要約させる」ボタンと折り畳み表示。

### Verification

- Markdown にも「AI の要約（INFERRED）」を出力（叙述がある場合のみ）。
- 未設定: `narrative=null` / `ai_unavailable`、影響項目 22 件は不変。
  Markdown に叙述セクションが出ないことも確認。
- mock LLM: `model=mock-1` / `ai_inferred`、GET で `narrative_source=AI`。
- fmt / clippy / test / OpenAPI / `verify-db.sh` 001〜025 / i18n 559 キー /
  frontend build / Phase 5 inquiry E2E / Phase 7 agent-loop E2E が緑。

## 2026-11-07 — Phase 4 正式受入: Git・大規模性能・Neo4j 再投影

### Added

- `GIT` repository sync: データディレクトリ内のローカル bare path / `file://`、
  opt-in の HTTP(S) / SSH / `git://`、clone / atomic fetch、branch / tag / SHA 解決、
  commit SHA revision、scanned-files tree digest。既存 scan / hash diff / analysis に接続。
- Git 同期失敗を `CODE_SYNC_FAILED` の `FAILED` job で終端し、エラーを保存して
  revision を追加しない。`SVN` は明示的な unsupported。
- `CODE_ANALYZE` の Fact / evidence を 5,000 行 COPY 化。未変更 Symbol / Fact は
  `UNNEST` バッチで current revision にコピーし、entity / relationship / outbox も再生成。
- Neo4j outbox drain と `/graph/rebuild` を keyset scan + `UNWIND` 1,000 件バッチ化。
- `scripts/phase4-git-eval.py`、`scripts/phase4-scale-eval.py`、
  `scripts/phase4-fact-scale-eval.py`、`scripts/run-phase4-fact-scale.sh`。
- `024_code_schema_repair.sql`: 既存 DB を現在の code schema へ前進修復する冪等 migration。
- UI で選択中 repository kind を chip 表示し、Git 選択時は default branch を revision 初期値に使う。

### Verification

- Git local bare E2E **18 / 18**: path / `file://`、clone / fetch、branch / tag → SHA、
  tree digest、direct SHA 冪等、parent、1 ファイル増分、存在しない branch の `FAILED`。
- 13,000 Java 相当: sync **4.06s**、初回解析 **21.79s**（596.65 files/s）、
  **91,000 Symbol / 104,000 Fact**、増分 **1 / 13,000（0.0077%）**、増分 **203.73s**。
- 2,500,000 Fact COPY: **19.253s / 129,847.44 rows/s**、5,000 行 × 500 文。
  25,000 supersede **5.384s**、live 2,500,000 / historical 25,000 / total 2,525,000。
- Neo4j: PG graph **5,500 entity / 2,500,000 relationship**、再投影 **176.168s**、
  PG / Neo4j / API 件数一致。
- `cargo fmt --check`、`clippy -D warnings`、`cargo test --workspace` **213 passed**、
  OpenAPI / i18n **544 keys** / frontend build / `verify-db.sh` 001〜024 が緑。
- Phase 4 E2E: 12 files → 1 file（8.33%）、84 Fact evidence **84 / 84** byte range 一致。
- 増分 r1 / r2 の graph relationship は PG / Neo4j とも **84 / 84**。
- UI 1440 / 607px: GIT kind 表示、metric 5、Symbol 45、Fact 84、未解決 33、
  HTTP / console error 0。

### Known boundaries

- SVN は未導入。HTTP(S) / SSH Git remote は `GIT_ALLOW_REMOTE=1` の opt-in で、
  実閉域 server の E2E は未実施（local bare と `file://` は実施）。
- OpenRewrite / Java 21 semantic worker / 顧客 classpath は外部依存で未接続。
- 2.5M は Fact-equivalent synthetic data。解析そのものによる 2.5M Fact 生成、
  1,000+ JSP、顧客案件の意味解析品質はこの受入に含めない。
- Neo4j は 2026.05 Community で実測。設計上の 5.26 LTS での検証は別途必要。

## 2026-11-07 — Phase 5 正式受入: line seed・Golden set・SSE/PDF・6-hop

### Added

- Git unified diff parser と base/head 原文の決定的行差分。変更行を含む最小
  Class / Method / Field Symbol を seed にし、`changed_hunks` を API / UI / 帳票へ返す。
- Java 解析の Field 宣言、`READS` / `WRITES` Fact。Field 変更から読み書き Method へ
  閉包し、`CALLS` の incoming で呼び出し元へ逆依存探索する。
- Impact worker の DB frontier loader。全 `graph_meta` をロードせず、深さ・hub・
  node / edge budget を保ったまま層ごとに取得する。
- 20 変更 Golden set（`tests/fixtures/impact/golden-phase5.json`）と
  `scripts/phase5-golden-eval.py`。
- Q-01 の Git diff 入力、真の `text/event-stream`、`Last-Event-ID` 再開。
- Impact / Q-01 の `report.pdf`。日本語フォントをサブセット埋め込みし、
  フォント未配置は `CAPABILITY_UNSUPPORTED` として明示。
- UI の unified diff 入力、変更行、Impact / Q-01 PDF ダウンロード。
- 2.5M edge fixture に低次数 6-hop chain を追加し、frontier 性能を同じ runner で測定。

### Verification

- Golden set **20 changes**: recall **1.0**、precision **0.833333**、
  actual 66 items、evidence / path / why / quote / locator failure **0**。
- Line seed: `UserService.save` new line 11 → Method。
  Field seed: `UserEditAction.userService` L6 → `READS` → `UserEditAction.update()`。
- Q-01: `text/event-stream`、event ids 1〜6、`Last-Event-ID: 3` で
  `code → tests → done` のみ再送。`NEEDS_CLARIFICATION` 2 candidates、
  `NOT_FOUND_SEED`、counts / total 一致。
- Summary: ENTITY **0.018s**、自然言語 **0.086s**、DIFF **0.012s**。
- Markdown: Impact 7,412B / Inquiry 6,870B。PDF: Impact **117,073B** /
  Inquiry **133,554B**。日本語テキストを PDF から再抽出して検証。
- 2.5M Fact / **2,500,005 relationships** / Neo4j 再投影 PASS。
  6-hop frontier は **1.07 秒 / 6 items / depth 0〜5**。
- UI 1440 / 607px: diff 21 items / evidence 21、changed hunks 1、PDF link 1、
  Q-01 counts 5 / drafts 20、HTTP / console error 0。
- `cargo fmt --check` / clippy `-D warnings` / **222 tests passed** / OpenAPI /
  i18n **549 keys** / frontend build / `verify-db.sh` 001〜024 が緑。

### Known boundaries

- OpenRewrite / `javac` / 顧客 classpath は取得・実行しない。
- Golden set は合成 SAMPLE の人手確認用 fixture。顧客案件固有の意味精度ではない。
- RAG / reranker 併用 seed は未接続。
- 6-hop は 2.5M edge 中の低次数 chain。背景 graph の高次数 node は hub で剪定する。

## 2026-11-07 — Phase 8 残タスク: PITR・SCIM・運用完成

### Added

- `scripts/pitr-drill.sh`: 専用の一時 PostgreSQL クラスタで `archive_mode` + WAL アーカイブ、
  ベースバックアップ、指定時刻 / 最新 LSN への復元を実測（2.85 秒）。
- `scripts/backup.sh`: AES-256-CBC（PBKDF2）暗号化、保持期間、`BACKUP_UPLOAD_CMD`
  オフサイトフック。`scripts/restore-drill.sh` は復号と `CLEAN_ROOM=1` の
  Neo4j 投影クリア → rebuild に対応。
- `deployment/systemd/` と `deployment/launchd/` にバックアップ / 監査転送の定期実行テンプレート。
- `021_session_identity.sql` / `022_scim.sql` / `023_first_project.sql`。
  session の provider / subject / idp_sid、SCIM グループとメンバー、単一プロジェクト解決。
- OIDC back-channel logout（logout token の署名・iss・aud・exp・events・jti リプレイ検証、
  sub / sid で失効）。
- セッション管理 API / `/security` 画面（一覧・個別失効・他端末全失効）、
  アイドル期限（`SESSION_IDLE_MINUTES`）、worker による期限切れ削除。
- SCIM Users / Groups（Bearer、作成・一覧・PATCH active・削除、role 拡張）と、
  OIDC `groups` claim / SCIM メンバーからのグループ→ロール同期。
- `/projects/{pid}/members` と `/users` 画面（Owner がロール変更）。
- `scripts/audit-forward.py`（カーソル付き NDJSON、HMAC）と `scripts/mock-siem.py`、
  `scripts/phase8-siem-eval.sh`。

### Verification

- SSO/SCIM/セッション E2E **39 / 39**。back-channel 後の 401、logout token リプレイ 400、
  SCIM group→ARCHITECT、2 セッション → logout-all → 1 件、アイドル 401。
- PITR **2.85 秒**、指定時刻で変更前・最新 LSN で変更後を復元。
- 暗号化 + clean-room 復旧 **29 表**、RTO **5.20 秒**、drift 0。
- 監査 SIEM 転送 **326 行**、再実行 0 行（カーソル 326）。
- `cargo test --workspace` **211 passed**、fmt / clippy / OpenAPI / i18n 536 keys / build /
  `verify-db.sh` 001〜023 / UI 1440・607 が緑。

## 2026-11-07 — Phase 8 追補: セッション失効と認証強化

### Added

- `019_session.sql`: `core.session`（id / user_id / expires_at / revoked_at / last_seen_at /
  ip_hash / user_agent）。認証中参照のため RLS 対象外。
- セッション Cookie を `session_id:user_id:exp` の HMAC 署名に変更。毎リクエスト
  DB で失効・期限を判定し、`logout` は現在のセッションを `revoked_at` で失効させる。
  復旧訓練では復元後に全セッションを失効させる。
- 認証 3 経路（`/auth/login` / `/auth/oidc/start` / `/auth/oidc/callback`）に
  IP 単位のトークンバケット。既定 容量 10 / 毎分 10 補充。超過は
  `429 AUTH_RATE_LIMITED` + `Retry-After`。`TRUST_PROXY=1` のときだけ
  `X-Forwarded-For` を使う。
- 全 API 応答に `nosniff` / `Referrer-Policy: no-referrer` / `X-Frame-Options: DENY` /
  `Permissions-Policy`。`SESSION_COOKIE_SECURE=true` のときだけ HSTS。
- `auth.password.login` の監査（SUCCESS / FAILED、login_id は SHA-256、理由付き）。
- `docs/phase8/operations.md`（バックアップ / 復旧 / SSO / セッション失効 /
  レート制限 / 監査 / インシデント）。

### Verification

- SSO/セキュリティ E2E: **26 / 26**。logout 後の Cookie 再利用 401、
  6 回目で 429 + `Retry-After: 60`、ヘッダ 4 種、パスワード監査の SUCCESS / FAILED
  （累積。最新実行で FAILED 8 / SUCCESS 2）。
- 復旧訓練: 27 表一致、復元後 live session 0、RTO **2.51 秒**、graph drift **0.0**。
- `cargo test --workspace` **211 passed**、fmt / clippy / OpenAPI / i18n / build /
  `verify-db.sh` 001〜019 / UI 1440・607 が緑。

## 2026-11-07 — Phase 8: 運用引渡し（復旧訓練 + OIDC SSO）

### Added

- `018_sso.sql`: `core.external_identity`（provider=issuer, subject, email, last_login_at）。
  `(provider, subject)` と `(user_id, provider)` の一意制約。認証前参照のため RLS 対象外。
- OIDC 認可コード + PKCE(S256)。discovery / JWKS / state / nonce / ID token 検証は
  `openidconnect` 4.1。`providers::OidcRuntime` は discovery を遅延キャッシュし、
  交換失敗時に捨てる。
- `GET /api/v1/auth/config`、`GET /api/v1/auth/oidc/start`、
  `GET /api/v1/auth/oidc/callback`。未設定・IdP 停止は `503 AUTH_SSO_UNAVAILABLE`。
- フロー Cookie（10 分、HttpOnly、SameSite=Lax、Path 限定）に state / nonce / verifier /
  return_to を署名して保持。オープンリダイレクトを拒否する。
- 未知の subject は自動プロビジョニングせず `/login?sso_error=not_linked`。
  管理 SQL で `core.external_identity` に紐付ける。
- `auth.sso.login` の監査（SUCCESS / FAILED、subject は SHA-256、失敗理由）。
- ログイン画面の SSO 入口と理由別エラー（ja / en / zh-CN 9 キー）。
- `scripts/backup.sh`（PG dump + 原本 tar + manifest）、`scripts/restore-drill.sh`
  （別 DB 復元、26 表の件数、9 表の内容ハッシュ、RLS、FTS、evidence、原本 SHA-256、
  graph rebuild と drift 0）。`scripts/backup-tables.txt` を共有。
- `scripts/mock-oidc-idp.py`（stdlib + openssl、RS256）、`scripts/phase8-sso-eval.py`、
  `apps/web/scripts/ui-check-phase8.mjs`。
- `docs/phase8/acceptance.md`。

### Verification

- 復旧訓練: 26 表一致、9 表ハッシュ一致、未スコープ chunk 0 / スコープ内 1839、
  FTS 1839、evidence 1996、原本 386 ファイル、RTO **2.46 秒**、graph drift **0.0**（Pg/Neo4j 5）。
- OIDC E2E: **19 / 19**、ログイン往復 **10〜13 ms**。state 改竄 / nonce 不一致 / 未紐付け /
  IdP 停止 / パスワード併存を実測。
- UI: 1440 / 607 で SSO 入口とパスワードフォームが併置、607px 横 overflow なし。
- `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace`（203 passed）/
  OpenAPI 一致 / i18n 505 keys / `verify-db.sh` 001〜018 が緑。

## 2026-11-07 — Phase 5 追補: Q-01 変更影響問合せ

### Added

- `017_inquiry.sql`: `impact.change_inquiry`（質問・入力種別・状態・候補・5 セクション）。
  RLS と `core.project_of('change_inquiry')` を追加。
- Q-01 の 5 セクション（summary / screens / documents / code / tests）。
  ImpactReport からの投影で、新しい走査はしない。`summary.headline` は件数テンプレート。
- 自然言語シード解決（グラフ実体名の決定的な部分一致）。一意なら進行、
  曖昧なら `NEEDS_CLARIFICATION` + 候補、0 件は `NOT_FOUND_SEED`。DIFF は 400。
- テスト編成: 既存ケースは `covers_impacts` で照合、草稿は最大 20 件を提案（保存しない）。
- `/projects/{pid}/change-inquiries`（POST/GET）、`/{iid}`、`/{iid}/events`（NDJSON）。
- `/change-inquiries/{iid}/test-plans:derive`。Q-01 から DRAFT 計画を作る
  （`test_run` は作らない）。
- `InquiryPage.tsx`（5 セクション、候補選択、イベント順、計画作成）と三語の 34 キー、
  `ui-check-phase5-inquiry.mjs`。
- Markdown 出力: `GET /change-inquiries/{iid}/report.md` と
  `GET /impacts/{iid}/report.md`（`text/markdown` + attachment）。Q-01 は 5 セクション、
  Impact は件数・影響項目・証拠・未検証・打切り・降格を表にする。
- 画面のダウンロードボタン（Q-01 / Impact）。
- `POST /change-inquiries/{iid}/narrate`。AI 未設定なら `narrative=null` +
  `ai_unavailable`（5 セクションは残る）。設定時は `ai_inferred` の叙述を返し、
  レポートに保存する。`InquirySummary.narrative` を追加。
- `scripts/phase5-inquiry-eval.py` と `data/phase5-inquiry/report.json`。

### Verification

- ENTITY: コード 2 件、テスト草稿 20 件、`counts` と各 `total` が一致、
  先頭項目に `why` / `quote` / `locator`。
- 自然言語: 一意で `SUCCEEDED`、同名 2 件で `NEEDS_CLARIFICATION`（候補 2）、
  0 件で `NOT_FOUND_SEED`。同じ質問は同じ `inquiry_id`。DIFF は 400。
- `/events` の順序は `summary` → `screens` → `documents` → `code` → `tests` → `done`。
- Markdown: Q-01 3,198 bytes / Impact 1,038 bytes。見出し・表・証拠・降格を含む。
- AI 叙述: 未設定で `narrative=null` / 5 段残存。mock LLM で生成し `ai_inferred`、
  `model=mock-1`。
- 「計画に入れる」で草稿 20 件の DRAFT 計画が作られ、`test_run` は 0 件のまま。
- 計画を指定した run は当該計画のケースだけを数える（承認前 DRAFT なので 0 件）。
  全件 run（`plan_id=null`）は従来どおり全承認済みケースを対象にする。
- UI: コード 2 件 / 草稿 20 件 / 件数カード 5 / 607px 1 列 / console・HTTP error 0。
- fmt / clippy / test / OpenAPI / `verify-db.sh`（001〜017）/ 文書検査。

### Known limits

- `/events` は当時の NDJSON 一括返却。同日の Phase 5 正式受入で真の SSE に置換した。
- 自然言語は RAG を使わず部分一致のみ。`DIFF` 入力、Markdown / PDF、
  20 変更の recall / precision は未実装。
- テスト草稿は保存しない（`test-plans:derive` で正式化する設計のまま）。


## 2026-11-07 — Phase 7: AI Agent / MCP / Workflow 縦断実装

### Added

- `016_ai.sql`: ai schema 10 表（全表 RLS）、`core.project_of` に agent_run /
  workflow_run / approval / mcp_server の 4 分支。roles / verify-db / compose を同期。
- `providers::AiProvider` と `OpenAiCompatProvider`（http の `/chat/completions`）、
  `DisabledAiProvider`。`model_profile` を環境変数へ写像し、未設定なら生成しない。
- `runtime` に `BudgetUsage` / `budget_exceeded` と、impact / test / coverage /
  project の能力を追加。
- Agent 登録と版の自動繰り上げ、Prompt 保存、`AGENT_RUN` job、
  `narrative` / `hypotheses` の構造検証、`AI_UNAVAILABLE` の明示。
- Agent のツール呼び出しループ。`tools` / `tool_calls` を OpenAI 互換で送受し、
  Agent の `capabilities` と照合、外れたら `AGENT_CAPABILITY_DENIED` で停止。
  ツール結果は 2,000 字で切って `role=tool` で返す。
- MCP Server: 12 ツールの公開、`initialize` / `tools/list` / `tools/call`、
  `schema_hash` の安定記録、承認必須ツールの 423。
- Workflow: JSON 定義（start / capability / approval / end）、`WORKFLOW_RUN` job、
  承認ノードで `WAITING_APPROVAL`、承認後の再開。read 以外の能力は定義時点で拒否。
- Workflow の可視化エディタ（SVG）。ノードのドラッグ配置・接続・属性編集・
  新版本保存。`WorkflowNode.x/y` を追加（実行には未使用）。`GET /workflows/{wid}`。
- 承認の起票・判断・留痕、`ai.*` の監査、`/projects/{pid}/ai/*` 14 パス。
- `AiPage.tsx` と ja / en / zh-CN の 43 キー、`scripts/phase7-eval.py`、
  `ui-check-phase7.mjs`、`docs/phase7/acceptance.md`。

### Verification

- AI 未設定で E2E: `ai_status=unavailable`、`agent_run=FAILED/AI_UNAVAILABLE`、
  `output=null`、12 ツール、`schema_hash` 2 回同一、承認必須 423、未知ツール拒否、
  viewer の Agent 登録 403 と MCP 読み取り 200、Workflow の停止 → 承認 → `SUCCEEDED`、
  監査 23 行。
- mock LLM（OpenAI 互換）でツール呼び出しループを実測:
  `project_list` 実行 → `SUCCEEDED` / `narrative` あり / `tool_calls=1`、
  ホワイトリスト外は `AGENT_CAPABILITY_DENIED` で `output=null`。
- `cargo fmt --check` / `clippy -D warnings` / `cargo test --workspace` /
  OpenAPI 一致 / `verify-db.sh`（001〜016）/ i18n / フロント build / UI 検査。

### Known limits

- 外部 MCP Client への実接続、Workflow エディタ、YAML 定義、
  Q-01 への narrative 供給は未実装。実モデルでのツール選択精度は未検証。
- MCP 12 ツールのうち `tools/call` が動くのは 3 つ。他は `CAPABILITY_UNSUPPORTED`。
- AI は http のみ（TLS 非対応）。予算は判定関数のみで、実消費は未計測。

## 2026-11-07 — Phase 6 追補: Playwright Runner 接続

### Added

- `workers/runner/runner.mjs`: JSON DSL の実実行。4 並列、1 case = 1 context、
  `ja-JP` / `Asia/Tokyo`、10 秒ステップ上限、8 分類、`TIMEOUT` / `NETWORK` のみ
  1 回再試行。結果は `execution_source=PLAYWRIGHT` で `executions:import` へ戻す。
- 失敗時のみ screenshot / DOM / console / trace の 4 点と HAR を保存。
  成功時は trace を残さない。HAR は `Cookie` / `Authorization` 等を伏せ字化。
- `samples/sample-web/`: Runner の被テストシステム（合成 SAMPLE 静的サイト）。
- `scripts/phase6-runner-eval.py`: 150 ケース生成 → 100 ケース実行 → API 戻しの受入。
- `derive_assets` のケース ID に plan_code を付与し、複数計画のケースが衝突しないよう修正。
  `max_drafts` の上限を 200 に緩和（Q-01 経由の既定は 20 のまま）。
- `TEST_RUN` job の注意コードを `RUNNER_NOT_CONNECTED` から
  `RUNNER_EXTERNAL_PROCESS` へ変更。画面のバッジと degraded も追従。
- `derive` 時に Requirement / TestCase / `VERIFIES` を PG の `graph_meta` へ投影し、
  被覆の Requirement 指標を辺から計算する。Requirement はルール由来のため
  `INFERRED` とし、`REQUIREMENT_INFERRED_FROM_RULE` を明示する。

### Verification

- 合成 SAMPLE で **100 ケース / 4 並列 / 約 15〜17 秒**、PASSED 99 / FAILED 1、
  初回合格率 99%。失敗 1 件に 4 点成果物、PASSED の `artifacts` は 0 件、
  HAR 100 件の伏せ字化と秘密値残留 0 を確認。
- API に `PLAYWRIGHT` 実行 100 件が受理され、欠陥候補 1 件を生成。
- Requirement 被覆が `VERIFIES` 辺から 0 / 4 → 4 / 4 に算入されることを確認。
- R-01 / 09 / 10 / 11 を実測で PASS、R-17 は条件付き PASS に更新。
- `data/phase6-runner/report.json` / `acceptance.json` に実測値。

### Known limits

- 実案件規模（90 秒/ケース、7,000 ケース全回帰、32 並列）と
  SAMPLE 24 画面 / 300 ルールの正解集は未検証。合成静的 SAMPLE の計測である。
- Collector 分離、複数ノード、`storage_state`、データ seed / reset、
  成果物の保持期限と容量上限、§13 の失敗モード網羅は未実装。
- Runner はローカル受入スクリプト起動のみで、CI ジョブには未登録。
- 実要件からの Requirement 抽出と、テスト資産の Neo4j への outbox 投影は未実装。
  被覆は PG の `graph_meta` だけを読む。

## 2026-11-07 — Phase 6: Test Engineering 縦断実装

### Added

- `015_test.sql`: test schema 11 表（全表 RLS）、環境ロックの部分一意索引、
  `core.project_of` に test_plan / test_case / test_run / test_execution / defect の 5 分支。
  `roles.sql` / `verify-db.sh` / `docker-compose.yml` を同期。
- `engine-test`: ルール抽出（競合は両方残す / 未解析は数える）、
  Scenario / Case / Data の決定論的派生、日本語特有データ、DSL 保存時検証、
  失敗 8 分類と再試行規則、fingerprint、被覆 5 指標。
- `TEST_RUN` worker job。対象ケース数を確定し `READY` で停止する。
  Playwright Runner は接続せず、PASSED を生成しない。
- `executions:import` による実行結果の取込み（`execution_source` 必須）、
  fingerprint による欠陥候補の再発集約、被覆の冪等再計算。
- `/projects/{pid}/test/*` 8 端点と OpenAPI、`TestPage.tsx` と ja / en / zh-CN の 53 キー。
- `scripts/phase6-test-eval.py`、`golden_phase6.rs`、
  `apps/web/scripts/ui-check-phase6.mjs`、`docs/phase6/acceptance.md`。

### Verification

- `cargo fmt --check` / `cargo clippy --workspace --all-targets -- -D warnings` /
  `cargo test --workspace` / OpenAPI 一致 / `scripts/verify-db.sh`（001〜015）全項目緑。
- 単体 27 passed、golden: 合成 300 ルールから 1,200 組のデータ、DSL 合格比 1.0、
  被覆の再現性。
- API + worker E2E: R-02 / 03 / 04 / 05 / 06 / 07 / 08 / 12 / 13 / 14 / 15 / 16 が PASS。
  実測は `data/phase6-eval/report.json`。
- UI: rules 4 / cases 15 / runs 3 / executions 16 / defects 2 / 被覆カード 5、
  607px で 1 列、console・HTTP error 0。
- `detail/02` のマイグレーション順表を実ファイル（014 impact / 015 test）へ修正。

### Known limits

- Playwright Runner、100 ケース / 4 並列の実測、成果物 4 点、trace 容量、
  HAR マスキング、SAMPLE 24 画面の初回合格率は未実施。
- Requirement Coverage はグラフの `VERIFIES` 辺が無いため 0 + `degraded`。
  近似値で埋めない。
- 自然言語 seed、Q-01 の 5 セクション SSE、Markdown / PDF、20 変更の
  recall / precision は Phase 5 から引き継いだ未完了項目。

## 2026-11-07 — Phase 5: Evidence-Bounded Impact Draft 縦断実装

### Added

- `impact.assessment_draft`（`014_impact.sql`）、RLS、`core.project_of('impact_assessment')`。
- `engine-impact` の双方向 BFS、最短経路、hub / depth / budget 打切り、弱い resolution の伝播、
  決定論的 risk と stable sort。
- ENTITY と DIFF seed。DIFF は code revision の hash 差分から Module / Symbol を解決。
- コード Fact evidence と文書 chunk evidence の統合。証拠なしは `unverified` へ分離。
- `IMPACT_ANALYSIS` worker job、Draft の PENDING / RUNNING / SUCCEEDED / PARTIAL / FAILED。
- `POST/GET /projects/{pid}/impacts`、`GET /impacts/{iid}`。
- 影響分析画面を固定プロトタイプから API 接続へ置換。ENTITY / DIFF、risk、path、evidence、
  degraded / truncated / unverified を表示。
- `seed-phase5-doc.sql`、`phase5-impact-eval.py`、`ui-check-phase5.mjs`、
  `docs/phase5/acceptance.md`。

### Verification

- ENTITY: 4 evidence-backed items、同一 request の impact_id / report が一致。
- DIFF: 1 changed file → 4 seeds、18 evidence-backed items、文書 1 件、risk 0.243 LOW。
- 主表 evidence 欠落 0。`approval_state=DRAFT`、`code_modified=false`、`tests_executed=false`。
- UI: ENTITY 35 / evidence 35、DIFF 18 / evidence 18、607px 1 列、HTTP / console error 0。
- DB: 001〜014、impact RLS、worker 更新権限、resource scope 解決を検証。

### Known limits

- 自然言語 seed / `NEEDS_CLARIFICATION`、raw Git diff、line-level / field closure、
  20変更の recall / precision、真の SSE、PDF は当時未実装。同日の Phase 5 正式受入で解消した。
- コード・文書リンクは simple symbol 名の chunk 一致で `INFERRED`。意味リンクではない。
- テスト資産照合は未実装で `tests_not_available` を常に明示する。
- risk は breadth / uncertainty / depth / truncation のみ。業務重要度・欠陥密度・被覆は未接続。

## 2026-11-07 — Phase 4: Code Analysis source-only 縦断実装

### Added

- `code` schema（`013_code.sql`）: repository / revision / source_file / symbol /
  analysis_run / classpath_index / fact / fact_evidence。8 表の RLS、遅延 FK、
  revision + artifact の一意制約。
- `engine-code`: UTF-8 / Shift_JIS / Windows-31J / EUC-JP の元バイト偏移、
  Tree-sitter Java、JSP 等長マスク / scriptlet 合成、Struts / Dicon / MyBatis XML、
  基本 SQL 表参照、Fact evidence。
- Java の project-local 型・メソッド・引数数による `RESOLVED` 呼び出し、複数候補の
  `INFERRED`、外部型の `UNRESOLVED`。反射 / 動的プロキシは常に非 `RESOLVED`。
- `CODE_SYNC` / `CODE_ANALYZE` worker、snapshot、親版との hash 差分、未変更
  Symbol / Fact の再利用、`supersede_then_insert`。
- repository / revision / analysis-run / symbol / fact / source content API。
- コード解析画面: 同期、品質・降格警告、未解決率、Symbol、Fact、byte offset と quote。
- `tests/fixtures/code/golden-phase4.json`、`golden_phase4.rs`、`seed-phase4.sh`、
  `phase4-eval.py`、`ui-check-phase4.mjs`、`docs/phase4/acceptance.md`。

### Verification

- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace`。
- golden source SAMPLE: 41 class / 250 method、200 / 200 project-local CALLS、
  反射 30 / 30 非 `RESOLVED`、1 / 12 ファイル（8.33%）の増分解析。
- API + worker E2E: 84 Facts / 45 Symbols、evidence 84 / 84 を元バイト範囲から再読して一致。
  Struts `HANDLES`、MyBatis `QUERIES`、Shift_JIS class を確認。
- Workflow エディタ: 4 ノード → ドラッグ → 承認追加（5 件）→ 保存で v2、607px 1 列。
- UI: 1440px / 607px。実測値は `metrics=5`、`symbolRows=45`、`factRows=84`、
  降格 2、未解決 33、console / HTTP error 0。
- DB: 001〜013、code RLS 8 表、worker 権限、`code_revision` の project 解決、
  supersede 後 live Fact 1 行を検証。

### Known limits

- OpenRewrite Java 21 worker、顧客 classpath、SVN、TLD 完全対応、JSqlParser、
  1,000+ JSP の実規模受入は未完了。Git、Fact COPY、13,000 Java、2.5M Fact、
  Neo4j 再投影は同日の正式受入エントリで解消した。
- `classpath_complete=false`。source-only のため外部 library の overload / signature は解決しない。
- Neo4j 投影は PG / outbox の生成まで E2E で確認し、Neo4j は無効で検証した。

## 2026-11-07 — Phase 3: Graph + Ontology

### Added

- Ontology v1（56 実体型 / 27 関係型）と `graph_meta` schema（`011_graph.sql`）。
  Ontology の閲覧 / 公開 API と画面。
- PG 正本 + Outbox + Neo4j 投影: `DocumentNodeUpserted` / `RelationshipUpserted` /
  `ProjectionTombstone`、worker の outbox drain、dead letter、`projection_state` / `projection_build`。
- 実体検索 / 隣接 / 経路 / サブグラフ / トレーサビリティ API（深さ 3 ホップ）。
  PgGraphProvider lite は再帰 CTE。Neo4j 障害時も PG API は継続。
- グラフブラウザ（検索・SVG サブグラフ・祖先 / 子孫・統計・再構築）と Ontology 画面。
- `migrations/012_graph_relationship_seq.sql`（関係の `projection_seq`）。
- `apps/web/scripts/ui-check-phase3.mjs`、`scripts/verify-db.sh` の graph_meta 検査。
- `docs/phase3/acceptance.md`、`detail/07` §12、UI / API / DDL / 技術選定の実装差分。
- `docker-compose.yml` に Neo4j 5.26 service と 010〜012 の初期化 SQL。

### Changed

- 実体 / 関係の順序保証を `projection_seq` の条件付き書き込みに統一。再構築は PG の
  `projection_seq` を保持し、関係の `rel_id` は PG の ID を使う（再構築後の重複辺 0）。
- Ontology の公開版を実体の `ontology_version` とグラフ統計に反映。
- グラフ画面のレイアウトからインラインスタイルを除去（`section-gap` / `m-0`）。

### Verification

- `cargo fmt --check` / `cargo clippy -D warnings` / `cargo test --workspace`（147 passed, 0 failed）。
- OpenAPI 一致 / `scripts/verify-db.sh`（001〜012 + graph_meta 検査）全項目緑。
- 受入: PG 5 / Neo4j 5、関係 4 / 4、drift 0.0。再構築 2 回で重複辺 0。
  順序逆転（古い seq）が上書きしないことを実測。投影器 3 秒停止から復旧。
  隣接は 10 万ノードの合成データで P95 5.325ms。
- 文書削除から 4 秒以内に Neo4j の関連ノードが消滅。
- UI ブラウザ受入: グラフ / Ontology / 公開（1440 / 607）。Phase 1 / 2 の UI 受入も再実行し回帰なし。
- 未実施または降格: 影ラベル再構築、日次漂流検出、投影器 10 分停止、複数 projector、
  Neo4j 5.26 LTS、Neo4j 込み compose（`docs/phase3/acceptance.md`）。

## 2026-11-07 — Phase 2: RAG Engine 完成

### Added

- XLSX 解析: 共有文字列、値、数式キャッシュ、日付、コメント、定義名、非表示シート、結合セル、
  図形アンカー。領域検出、ヘッダ判定、12 行 / 800 token チャンク、`locator`。
  親 region chunk と行 evidence（`XLSX_ROW`、子 chunk は保存しない）。
- DOCX / PPTX: OOXML 直読み（見出し / 段落 / 表 / スライド / 図形）。`section_path` / `slide` locator。
- 構造木 `GET /documents/{did}/tree`、文書チャンク一覧 `GET /documents/{did}/chunks`。
- 一括取込 `POST /projects/{pid}/documents:bulk-import`（JSONL、部分成功、失敗一覧、チェックポイント再開）。
- 検索: Lindera 6.2（IPADIC）の単語 + 文字 bigram、RRF（k=60）、ローカル語彙一致 rerank、
  `rerank_score` / `degraded: rerank_local_heuristic`。
- 索引管理: `index_build` の `is_active`、`local-hash-1024-v2`、build API、有効化 API、再埋め込みジョブ。
- UI: Chunk Explorer、索引管理、検索検査モード。XLSX / DOCX / PPTX の文書詳細フォールバック。
- `migrations/010_index_build_active.sql`、`scripts/phase2-eval.py`、`apps/web/scripts/ui-check-phase2.mjs`。
- `docs/phase2/acceptance.md`（実測値と未実施項目）。

### Changed

- upload / register の対応形式を PDF / XLSX / XLSM / DOCX / PPTX に拡張。
- `systivra_scheduler` / `systivra_worker` に子ジョブ投入用の `core.job` INSERT を許可。
- 技術選定の Lindera を 6.2.0、MSRV を 1.88 に更新。
- 一括取込の manifest は `SYSTIVRA_DATA_DIR` 配下に限定。

### Verification

- `cargo fmt --check` / `cargo clippy -D warnings` / `cargo test --workspace`（145 passed, 0 failed）。
- OpenAPI 一致 / `scripts/verify-db.sh`（010 含む）全項目緑。
- 60 問評価: recall@10 1.0（word / partial / identifier・外字 各 1.0）、MRR 0.847、P95 39ms。
- 50 sheet / 30 セル領域の top-3: 100%。一括取込の部分成功と、kill → 再開（30/30、重複 0）。
- UI ブラウザ受入: Chunk Explorer / 索引管理 / 検索検査（1440 / 607）。
- 未実施または降格: docling-serve、pg_bigm、外部 rerank、親子 chunk、partial HNSW、
  1,000 冊 / 1,200 万 chunk の負荷試験（`docs/phase2/acceptance.md`）。

## 2026-11-06 — P1 docs/code alignment

- DDL 文書に `SUCCEEDED_WITH_ERRORS`、`core.job_event`、`core.project_of`、24 か月の audit 分区を反映。
- `doc_node` は Phase 1 非分区であることを DDL / データモデルに明記。
- アーキテクチャ依存表を実際の Cargo 依存（app/worker → engine-rag の Phase 1 例外）に合わせた。
- 技術選定の sqlx 0.8.6 / tree-sitter 0.25.10 / Playwright 1.65.0 / npm lock に更新。
- UI 文書に Phase 1 の 5 画面・3 入口・未実装の Job Center / 仮想スクロール / ICU を明記。
- OpenAPI に一覧 query、監査 limit、parse の Idempotency-Key、SSE の Last-Event-ID を追加。
- 検索に `hnsw.ef_search=80` / `iterative_scan=relaxed_order` を適用し、worker で quote の部分文字列を検証。
- 検索 P95 を 20 回計測して 49ms を記録。

## 2026-11-06 — P0 docs/contract alignment

- `P1-API-02` の Phase 1 範囲を `detail/04` §1.1/§1.2/§1.4 に確定し、`documents:bulk-import` を Phase 2 へ明示的に延期。
- `detail/02` の migration order を実ファイルに合わせ、`009_rename_corpus` / `010_code` 以降へ再整理。
- `detail/04` と `06-API` に実装済みの `content`、ローカル upload PUT、project-scoped `audit-logs` を追加。
- `06-API` の未実装端点を Phase 2 と明記し、README / handoff / walking-skeleton に同じ境界を反映。

## 2026-11-06 — Phase 1: Platform Foundation + Walking Skeleton

### Added

- 文書 API: upload-url（HMAC 署名 PUT）、登録、カーソル一覧、論理削除、原本取得。
- `corpus` schema: document / revision / parse_run / doc_node / chunk（32 HASH 分区）/
  embedding_1024（32 分区 + HNSW）/ evidence / retrieval_log / index_build。
- worker: PDF 抽出（`pdf-extract`）、DocNode、800 token / 80 overlap chunk、
  1024 次元ローカル埋め込み、per-page checkpoint 再開。
- knowledge API: 検索（FTS + vector 融合、32 分区 fan-out）、chunk、evidence、job、SSE。
- フロント 5 画面（ログイン / プロジェクト / 設計書一覧・取込 / 文書詳細 / 検索 + エビデンスドロワー）。
  PDF.js のテキスト層で quote を矩形ハイライト。ja / en / zh-CN。
- OpenAPI を utoipa から生成（`contracts/api/openapi.json`）し、CI で一致検査。
- `docker-compose.yml` に web（nginx）と共有 `/data` ボリュームを追加。

### Changed

- 文書 schema 名を `kb` から `corpus` に統一（設計正本・コード・ロール権限・compose 初期化）。
  `009_rename_corpus.sql` は旧 DB 救済用。新規 DB では no-op。
- 検索語の正規化: PDF 由来の制御文字を除去し、NFKC で康熙部首などを統一。

### Verification

- `cargo fmt --check` / `cargo clippy -D warnings` / `cargo test --workspace` 緑。
- `scripts/verify-db.sh` 全項目緑（32 分区、HNSW 32、RLS 9 表、`core.project_of`、越境 0 件）。
- 受入 A-02〜A-10 実測。A-01 は Docker / compose provider 不在のため、同一 Dockerfile・初期化 SQL・
  環境変数で Podman に 4 サービスを起動し、コンテナ経由の E2E（70 矩形ハイライト）まで検証。
- 詳細: `docs/phase1/walking-skeleton.md`、引き継ぎ: `docs/phase1/handoff.md`。

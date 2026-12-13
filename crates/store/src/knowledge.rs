use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{QueryBuilder, Row};
use uuid::Uuid;

use crate::pool::{Store, StoreError, Tx};

pub const EMBEDDING_DIM: usize = 1024;
pub const PARTITION_COUNT: i32 = 32;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NodeDraft {
    pub id: Uuid,
    pub revision_id: Uuid,
    pub parent_id: Option<Uuid>,
    pub node_type: String,
    pub locator: Value,
    pub ordinal: i32,
    pub text: Option<String>,
    pub meta: Value,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChunkDraft {
    pub id: Uuid,
    pub project_id: Uuid,
    pub document_id: Uuid,
    pub revision_id: Uuid,
    pub chunk_type: String,
    pub ordinal: i32,
    pub text: String,
    pub tokenized: String,
    pub token_count: i32,
    pub char_count: i32,
    pub content_hash: Vec<u8>,
    pub locator: Value,
    pub node_path: Vec<String>,
    pub metadata: Value,
    #[serde(skip)]
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EvidenceDraft {
    pub id: Uuid,
    pub project_id: Uuid,
    pub source_type: String,
    pub document_id: Option<Uuid>,
    pub revision_id: Option<Uuid>,
    pub chunk_id: Option<Uuid>,
    pub locator: Value,
    pub quote: String,
    pub quote_hash: Vec<u8>,
    pub resolution: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    pub document_ids: Vec<Uuid>,
    pub doc_types: Vec<String>,
    pub business_domain: Option<String>,
    pub revision_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub chunk_id: Uuid,
    pub document_id: Uuid,
    pub document_title: String,
    pub doc_type: String,
    pub revision_id: Uuid,
    pub source_revision: Option<String>,
    pub locator: Value,
    pub quote: String,
    pub score: f64,
    pub rerank_score: Option<f64>,
    pub sources: Vec<String>,
    pub evidence_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct IndexBuildRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub model_id: Uuid,
    pub model_name: String,
    pub revision: String,
    pub status: String,
    pub chunk_count: i64,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub is_active: bool,
    pub target_chunks: Option<i64>,
    pub job_id: Option<Uuid>,
    pub job_status: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TreeNodeRow {
    pub id: Uuid,
    pub node_type: String,
    pub locator: Value,
    pub ordinal: i32,
    pub text: Option<String>,
    pub child_count: i64,
}

fn tree_node_row(row: &PgRow) -> TreeNodeRow {
    TreeNodeRow {
        id: row.get("id"),
        node_type: row.get("node_type"),
        locator: row.get("locator"),
        ordinal: row.get("ordinal"),
        text: row.get("text"),
        child_count: row.get("child_count"),
    }
}

#[derive(Debug, Clone)]
pub struct ChunkListRow {
    pub id: Uuid,
    pub chunk_type: String,
    pub ordinal: i32,
    pub text: String,
    pub locator: Value,
    pub token_count: i32,
}

#[derive(Debug, Clone)]
pub struct ChunkRow {
    pub id: Uuid,
    pub document_id: Uuid,
    pub chunk_type: String,
    pub text: String,
    pub locator: Value,
    pub token_count: i32,
    pub char_count: i32,
    pub ordinal: i32,
    pub revision_id: Uuid,
    pub node_path: Vec<String>,
    pub parser: String,
    pub parser_version: String,
}

#[derive(Debug, Clone)]
pub struct EvidenceRow {
    pub id: Uuid,
    pub source_type: String,
    pub document_id: Option<Uuid>,
    pub revision_id: Option<Uuid>,
    pub locator: Value,
    pub quote: String,
    pub quote_hash: Vec<u8>,
    pub resolution: String,
    pub confidence: f32,
    pub document_title: Option<String>,
    pub mime_type: Option<String>,
    pub page_count: Option<i64>,
}

pub struct RetrievalLogDraft {
    pub project_id: Uuid,
    pub query: String,
    pub query_tokens: Vec<String>,
    pub filters: Value,
    pub lexical_mode: String,
    pub candidates: Value,
    pub selected: Vec<Uuid>,
    pub rerank_used: bool,
    pub latency_ms: i32,
}

impl Store {
    pub async fn configure_vector_search(&self, tx: &mut Tx<'_>) -> Result<(), StoreError> {
        sqlx::query("SET LOCAL hnsw.ef_search = 80")
            .execute(&mut **tx)
            .await?;
        sqlx::query("SET LOCAL hnsw.iterative_scan = relaxed_order")
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn embedding_model_id(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Uuid, StoreError> {
        Ok(self.active_embedding_model(tx, project_id).await?.0)
    }

    /// Only a new project with no active build uses the bootstrap model.
    /// If a selected model becomes ineligible, do not silently search another
    /// vector space (which might cover only a subset of current documents).
    pub async fn search_embedding_model(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Option<(Uuid, String, String)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT m.id, m.name, m.revision
               FROM corpus.eligible_embedding_model m
               LEFT JOIN corpus.index_build b ON b.project_id=$1 AND b.is_active
              WHERE (b.status='READY' AND b.model_id=m.id)
                 OR (b.id IS NULL AND m.name='local-hash-1024' AND m.revision='1')",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?)
    }

    /// Publication requires an eligible model locked through commit. Search
    /// instead uses the optional, non-locking lookup in its repeatable snapshot.
    pub async fn active_embedding_model(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<(Uuid, String, String), StoreError> {
        let (id, name, _) = self
            .search_embedding_model(tx, project_id)
            .await?
            .ok_or(StoreError::EmbeddingUnavailable)?;
        self.resolve_embedding_model(tx, &name, Some(id))
            .await?
            .ok_or(StoreError::EmbeddingUnavailable)
    }

    /// 有効な埋め込みモデルの一覧。UI の選択肢はここから作る
    /// （モデル名をコードに埋めない）。
    pub async fn list_embedding_models(
        &self,
        tx: &mut Tx<'_>,
    ) -> Result<Vec<(Uuid, String, String, i32)>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, name, revision, dim FROM corpus.eligible_embedding_model
              ORDER BY name, revision",
        )
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| {
                (
                    row.get("id"),
                    row.get("name"),
                    row.get("revision"),
                    row.get("dim"),
                )
            })
            .collect())
    }

    /// Legacy callers can use a name only if it identifies exactly one model.
    pub async fn resolve_embedding_model(
        &self,
        tx: &mut Tx<'_>,
        name: &str,
        model_id: Option<Uuid>,
    ) -> Result<Option<(Uuid, String, String)>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, name, revision FROM corpus.eligible_embedding_model
              WHERE name = $1 AND ($2::uuid IS NULL OR id = $2)
              LIMIT 2 FOR SHARE",
        )
        .bind(name)
        .bind(model_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(match rows.as_slice() {
            [row] => Some((row.get("id"), row.get("name"), row.get("revision"))),
            _ => None,
        })
    }

    pub async fn create_index_build(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        model_id: Uuid,
    ) -> Result<Uuid, StoreError> {
        let row = sqlx::query(
            "INSERT INTO corpus.index_build (project_id, model_id, status, started_at, target_chunks)
             SELECT $1, m.id, 'BUILDING', now(), (SELECT count(*) FROM corpus.chunk WHERE project_id = $1 AND is_current)
               FROM corpus.eligible_embedding_model m WHERE m.id = $2 FOR SHARE OF m
             RETURNING id",
        )
        .bind(project_id)
        .bind(model_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("id"))
    }

    pub async fn update_index_build(
        &self,
        tx: &mut Tx<'_>,
        build_id: Uuid,
        status: &str,
        chunk_count: i64,
        error: Option<&Value>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE corpus.index_build
                SET status = $2, chunk_count = $3, error = $4,
                    target_chunks = (SELECT count(*) FROM corpus.chunk c
                                      WHERE c.project_id = index_build.project_id AND c.is_current),
                    finished_at = CASE WHEN $2 IN ('READY','FAILED') THEN now() ELSE finished_at END
              WHERE id = $1",
        )
        .bind(build_id)
        .bind(status)
        .bind(chunk_count)
        .bind(error)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn index_builds(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Vec<IndexBuildRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT b.id, b.project_id, b.model_id, m.name AS model_name, m.revision,
                    b.status, b.chunk_count, b.started_at, b.finished_at, b.is_active,
                    b.target_chunks, j.id AS job_id, j.status AS job_status, b.error->>'message' AS error_message
               FROM corpus.index_build b
               JOIN corpus.embedding_model m ON m.id = b.model_id
               LEFT JOIN core.job j ON j.project_id = b.project_id AND j.kind = 'INDEX_BUILD'
                 AND j.idempotency_key = 'index-build:' || b.id::text
              WHERE b.project_id = $1
              ORDER BY b.started_at DESC NULLS LAST, b.id",
        )
        .bind(project_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.iter().map(index_build_row).collect())
    }

    pub async fn index_build(
        &self,
        tx: &mut Tx<'_>,
        build_id: Uuid,
    ) -> Result<Option<IndexBuildRow>, StoreError> {
        let row = sqlx::query(
            "SELECT b.id, b.project_id, b.model_id, m.name AS model_name, m.revision,
                    b.status, b.chunk_count, b.started_at, b.finished_at, b.is_active,
                    b.target_chunks, j.id AS job_id, j.status AS job_status, b.error->>'message' AS error_message
               FROM corpus.index_build b
               JOIN corpus.embedding_model m ON m.id = b.model_id
               LEFT JOIN core.job j ON j.project_id = b.project_id AND j.kind = 'INDEX_BUILD'
                 AND j.idempotency_key = 'index-build:' || b.id::text
              WHERE b.id = $1",
        )
        .bind(build_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(index_build_row))
    }

    pub async fn active_index_build_id(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<Option<Uuid>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM corpus.index_build WHERE project_id=$1 AND is_active",
        )
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?)
    }

    /// Compare the exact build the owner saw, including an explicit absence.
    /// Never retire the old build before validating and locking the new one.
    pub async fn activate_index_build(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        build_id: Uuid,
        expected_active: Option<Uuid>,
    ) -> Result<bool, StoreError> {
        self.lock_index_publication(tx, project_id).await?;
        if self.active_index_build_id(tx, project_id).await? != expected_active {
            return Ok(false);
        }
        let eligible = sqlx::query(
            "SELECT b.id FROM corpus.index_build b
               JOIN corpus.eligible_embedding_model m ON m.id=b.model_id
              WHERE b.id=$1 AND b.project_id=$2 AND b.status='READY'
              FOR UPDATE OF b FOR SHARE OF m",
        )
        .bind(build_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        if eligible.is_none() {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE corpus.index_build SET is_active = false
              WHERE project_id = $1 AND is_active",
        )
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
        let result = sqlx::query(
            "UPDATE corpus.index_build b SET is_active = true,
                 target_chunks = (SELECT count(*) FROM corpus.chunk c WHERE c.project_id=b.project_id AND c.is_current),
                 chunk_count = (SELECT count(*) FROM corpus.chunk c JOIN corpus.embedding_1024 e
                   ON c.id=e.chunk_id AND c.project_id=e.project_id
                   WHERE c.project_id=b.project_id AND c.is_current AND e.model_id=b.model_id)
              WHERE id = $2 AND project_id = $1 AND status = 'READY'",
        )
        .bind(project_id)
        .bind(build_id)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn chunks_pending_embedding(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        model_id: Uuid,
        limit: i64,
    ) -> Result<Vec<(Uuid, String)>, StoreError> {
        let rows = sqlx::query(
            "SELECT c.id, c.text
               FROM corpus.chunk c
              WHERE c.project_id = $1 AND c.is_current
                AND NOT EXISTS (
                  SELECT 1 FROM corpus.embedding_1024 e
                   WHERE e.chunk_id = c.id AND e.model_id = $2
                )
              ORDER BY c.id
              LIMIT $3",
        )
        .bind(project_id)
        .bind(model_id)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| (row.get("id"), row.get("text")))
            .collect())
    }

    pub async fn upsert_embedding(
        &self,
        tx: &mut Tx<'_>,
        chunk_id: Uuid,
        project_id: Uuid,
        model_id: Uuid,
        embedding: &[f32],
    ) -> Result<(), StoreError> {
        let vector = format_vector(embedding);
        sqlx::query(
            "INSERT INTO corpus.embedding_1024 (chunk_id, project_id, model_id, vec)
             VALUES ($1, $2, $3, $4::vector)
             ON CONFLICT (chunk_id, model_id)
             DO UPDATE SET vec = EXCLUDED.vec, created_at = now()",
        )
        .bind(chunk_id)
        .bind(project_id)
        .bind(model_id)
        .bind(&vector)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn embedding_count(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        model_id: Uuid,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "SELECT count(*) AS count
               FROM corpus.embedding_1024 e
               JOIN corpus.chunk c ON c.id = e.chunk_id
              WHERE e.project_id = $1 AND e.model_id = $2 AND c.is_current",
        )
        .bind(project_id)
        .bind(model_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("count"))
    }

    pub async fn tree_nodes(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
        parent: Option<Uuid>,
        after: Option<(i32, Uuid)>,
        limit: i64,
    ) -> Result<Vec<TreeNodeRow>, StoreError> {
        let parent = match parent {
            Some(id) => Some(id),
            None => sqlx::query(
                "SELECT id FROM corpus.doc_node
                  WHERE revision_id = $1 AND node_type = 'DOCUMENT'
                  LIMIT 1",
            )
            .bind(revision_id)
            .fetch_optional(&mut **tx)
            .await?
            .map(|row| row.get::<Uuid, _>("id")),
        };
        let Some(parent) = parent else {
            return Ok(Vec::new());
        };
        let (after_ordinal, after_id) = after.unwrap_or((-1, Uuid::nil()));
        let rows = sqlx::query(
            "SELECT n.id, n.node_type, n.locator, n.ordinal, n.text,
                    (SELECT count(*) FROM corpus.doc_node c WHERE c.parent_id = n.id) AS child_count
               FROM corpus.doc_node n
              WHERE n.revision_id = $1 AND n.parent_id = $2
                AND (n.ordinal, n.id) > ($3, $4)
              ORDER BY n.ordinal, n.id
              LIMIT $5",
        )
        .bind(revision_id)
        .bind(parent)
        .bind(after_ordinal)
        .bind(after_id)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.iter().map(tree_node_row).collect())
    }

    /// Resolve the selected parent in this revision even if it is a leaf or
    /// past the first page of siblings. Graph entity IDs are source node IDs.
    pub async fn tree_node(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
        id: Uuid,
    ) -> Result<Option<TreeNodeRow>, StoreError> {
        let row = sqlx::query(
            "SELECT n.id, n.node_type, n.locator, n.ordinal, n.text,
                    (SELECT count(*) FROM corpus.doc_node c
                      WHERE c.revision_id = n.revision_id AND c.parent_id = n.id) AS child_count
              FROM corpus.doc_node n WHERE n.revision_id = $1 AND n.id = $2",
        )
        .bind(revision_id)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(tree_node_row))
    }

    #[allow(clippy::too_many_arguments)] // Explicit project, document and revision scope is intentional.
    pub async fn document_chunks(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        document_id: Uuid,
        revision_id: Uuid,
        node_id: Option<Uuid>,
        after: Option<(i32, Option<Uuid>)>,
        limit: i64,
    ) -> Result<Vec<ChunkListRow>, StoreError> {
        let (after_ordinal, after_id) = after.unzip();
        // The recursive scope contains IDs only: UNION deduplicates a malformed
        // cyclic tree, and every expansion is pinned to the verified revision.
        let rows = sqlx::query(
            "WITH RECURSIVE scope(id) AS (
                SELECT id FROM corpus.doc_node WHERE revision_id = $3 AND id = $4
                UNION
                SELECT child.id FROM corpus.doc_node child JOIN scope ON scope.id = child.parent_id
                 WHERE child.revision_id = $3
             )
             SELECT c.id, c.chunk_type, c.ordinal, c.text, c.locator, c.token_count
               FROM corpus.chunk c
              WHERE c.project_id = $1 AND c.document_id = $2 AND c.revision_id = $3
                AND ($5::integer IS NULL OR c.ordinal > $5
                     OR (c.ordinal = $5 AND $6::uuid IS NOT NULL AND c.id > $6))
                AND ($4::uuid IS NULL OR EXISTS (
                    SELECT 1 FROM scope JOIN corpus.doc_node n USING (id)
                     WHERE n.node_type = 'DOCUMENT'
                        OR (n.node_type = 'SECTION' AND n.locator->'page' = c.locator->'page')
                        OR (n.node_type = 'PARAGRAPH'
                            AND jsonb_typeof(n.locator->'paragraph') = 'number'
                            AND n.locator->'paragraph' BETWEEN c.locator->'paragraph'
                                AND COALESCE(c.locator->'paragraph_end', c.locator->'paragraph'))
                        OR (n.node_type = 'TABLE' AND n.locator->'table' = c.locator->'table'
                            AND COALESCE(n.locator->'slide', 'null'::jsonb) = COALESCE(c.locator->'slide', 'null'::jsonb))
                        OR (n.locator->>'kind' = 'pptx' AND c.locator->>'kind' = 'pptx'
                            AND n.locator->'slide' = c.locator->'slide'
                            AND (n.node_type = 'SECTION' OR (n.node_type = 'PARAGRAPH'
                                AND (c.locator->'shape_ids') ? (n.locator->>'shape_id'))))
                        OR (n.node_type = 'SHEET' AND n.locator->'sheet' = c.locator->'sheet')
                        OR (n.node_type = 'REGION' AND n.locator->'sheet' = c.locator->'sheet'
                            AND ('REGION:' || (n.locator->>'region_id')) = ANY(c.node_path))
                ))
              ORDER BY c.ordinal, c.id
              LIMIT $7",
        )
        .bind(project_id)
        .bind(document_id)
        .bind(revision_id)
        .bind(node_id)
        .bind(after_ordinal)
        .bind(after_id.flatten())
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| ChunkListRow {
                id: row.get("id"),
                chunk_type: row.get("chunk_type"),
                ordinal: row.get("ordinal"),
                text: row.get("text"),
                locator: row.get("locator"),
                token_count: row.get("token_count"),
            })
            .collect())
    }

    pub async fn insert_nodes(
        &self,
        tx: &mut Tx<'_>,
        nodes: &[NodeDraft],
    ) -> Result<(), StoreError> {
        for n in nodes {
            sqlx::query(
                "INSERT INTO corpus.doc_node
                   (id, revision_id, parent_id, node_type, locator, ordinal, text, meta)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
                 ON CONFLICT (id) DO UPDATE
                   SET parent_id = EXCLUDED.parent_id, locator = EXCLUDED.locator,
                       ordinal = EXCLUDED.ordinal, text = EXCLUDED.text, meta = EXCLUDED.meta",
            )
            .bind(n.id)
            .bind(n.revision_id)
            .bind(n.parent_id)
            .bind(&n.node_type)
            .bind(&n.locator)
            .bind(n.ordinal)
            .bind(&n.text)
            .bind(&n.meta)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    /// 再 tokenize が必要な行だけを数える。
    /// 条件は `chunks_for_retokenize` と**必ず同じ**にする（remaining が減らない
    /// バグを防ぐ）。現行 tokenizer は日本語語を `tokenized` に残すので、
    /// 「本文に和文があるのに tokenized に和文が無い」行が古い。
    pub async fn count_stale_chunks(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "SELECT count(*) AS n FROM corpus.chunk
              WHERE project_id = $1 AND is_current
                AND text ~ '[ぁ-んァ-ヶ一-龥]'
                AND tokenized !~ '[ぁ-んァ-ヶ一-龥]'",
        )
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("n"))
    }

    /// 再 tokenize 用。**古い行だけ**を最大 `limit` 件読む。
    /// 全件を毎回読むと、更新済みの先頭 5000 件がまた返ってきて
    /// `remaining` が減らず、呼び出し側が永久にループする。
    pub async fn chunks_for_retokenize(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        limit: i64,
    ) -> Result<Vec<(Uuid, String, String)>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, text, tokenized FROM corpus.chunk
              WHERE project_id = $1 AND is_current
                AND text ~ '[ぁ-んァ-ヶ一-龥]'
                AND tokenized !~ '[ぁ-んァ-ヶ一-龥]'
              ORDER BY ordinal LIMIT $2",
        )
        .bind(project_id)
        .bind(limit.clamp(1, 10_000))
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| (row.get("id"), row.get("text"), row.get("tokenized")))
            .collect())
    }

    pub async fn update_chunk_tokenized(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        chunk_id: Uuid,
        tokenized: &str,
    ) -> Result<bool, StoreError> {
        // `fts` は tokenized の生成列なので、これだけで索引も追随する。
        let result = sqlx::query(
            "UPDATE corpus.chunk SET tokenized = $3
              WHERE project_id = $1 AND id = $2 AND tokenized IS DISTINCT FROM $3",
        )
        .bind(project_id)
        .bind(chunk_id)
        .bind(tokenized)
        .execute(&mut **tx)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn insert_chunks(
        &self,
        tx: &mut Tx<'_>,
        model_id: Uuid,
        chunks: &[ChunkDraft],
    ) -> Result<(), StoreError> {
        for c in chunks {
            sqlx::query(
                "INSERT INTO corpus.chunk
                   (id, project_id, document_id, revision_id, chunk_type, ordinal, text,
                    tokenized, token_count, char_count, content_hash, locator, node_path,
                    metadata, is_current)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, true)
                 ON CONFLICT (id, project_id) DO UPDATE
                   SET text = EXCLUDED.text, tokenized = EXCLUDED.tokenized,
                       token_count = EXCLUDED.token_count, char_count = EXCLUDED.char_count,
                       content_hash = EXCLUDED.content_hash, locator = EXCLUDED.locator,
                       node_path = EXCLUDED.node_path, metadata = EXCLUDED.metadata,
                       is_current = true, superseded_at = NULL",
            )
            .bind(c.id)
            .bind(c.project_id)
            .bind(c.document_id)
            .bind(c.revision_id)
            .bind(&c.chunk_type)
            .bind(c.ordinal)
            .bind(&c.text)
            .bind(&c.tokenized)
            .bind(c.token_count)
            .bind(c.char_count)
            .bind(&c.content_hash)
            .bind(&c.locator)
            .bind(&c.node_path)
            .bind(&c.metadata)
            .execute(&mut **tx)
            .await?;

            let vector = format_vector(&c.embedding);
            sqlx::query(
                "INSERT INTO corpus.embedding_1024 (chunk_id, project_id, model_id, vec)
                 VALUES ($1, $2, $3, $4::vector)
                 ON CONFLICT (chunk_id, model_id) DO UPDATE SET vec = EXCLUDED.vec",
            )
            .bind(c.id)
            .bind(c.project_id)
            .bind(model_id)
            .bind(vector)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    pub async fn insert_evidence(
        &self,
        tx: &mut Tx<'_>,
        evidence: &EvidenceDraft,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.evidence AS old
               (id, project_id, source_type, document_id, revision_id, chunk_id,
                locator, quote, quote_hash, resolution, confidence)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (id) DO UPDATE
               SET resolution = EXCLUDED.resolution, confidence = EXCLUDED.confidence
               WHERE old.project_id = EXCLUDED.project_id
                 AND old.document_id IS NOT DISTINCT FROM EXCLUDED.document_id
                 AND old.revision_id IS NOT DISTINCT FROM EXCLUDED.revision_id
                 AND old.chunk_id IS NOT DISTINCT FROM EXCLUDED.chunk_id
                 AND old.source_type = EXCLUDED.source_type
                 AND old.locator = EXCLUDED.locator
                 AND old.quote = EXCLUDED.quote
                 AND old.quote_hash = EXCLUDED.quote_hash
             RETURNING id",
        )
        .bind(evidence.id)
        .bind(evidence.project_id)
        .bind(&evidence.source_type)
        .bind(evidence.document_id)
        .bind(evidence.revision_id)
        .bind(evidence.chunk_id)
        .bind(&evidence.locator)
        .bind(&evidence.quote)
        .bind(&evidence.quote_hash)
        .bind(&evidence.resolution)
        .bind(evidence.confidence)
        // A collision outside the validated stage must roll back publication.
        .fetch_one(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn update_parse_run(
        &self,
        tx: &mut Tx<'_>,
        parse_run_id: Uuid,
        status: &str,
        stats: &Value,
        error: Option<&Value>,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE corpus.parse_run
                SET status = $2,
                    stats = $3,
                    error = $4,
                    started_at = COALESCE(started_at, now()),
                    finished_at = CASE WHEN $2 IN ('SUCCEEDED','FAILED','PARTIAL','CANCELLED')
                                       THEN now() ELSE finished_at END
              WHERE id = $1",
        )
        .bind(parse_run_id)
        .bind(status)
        .bind(stats)
        .bind(error)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn mark_revision_parsed(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "WITH previous AS (
                 SELECT id, parsed_at IS NULL AS first_parse FROM corpus.document_revision WHERE id = $1
             ), marked AS (
                 UPDATE corpus.document_revision r SET parsed_at = now()
                   FROM previous p WHERE r.id=p.id
                RETURNING r.id, r.document_id, p.first_parse
             )
             UPDATE corpus.document d SET updated_at = GREATEST(d.updated_at, statement_timestamp())
               FROM marked m WHERE m.first_parse AND d.id=m.document_id AND d.current_revision_id=m.id"
        ).bind(revision_id).execute(&mut **tx).await?;
        Ok(())
    }

    /// Counts come from the same project, revision and document filters as retrieval.
    /// Do not scan every vector on broad searches: publication and model changes
    /// guarantee coverage of the current set; historical snapshots need a check.
    pub async fn search_scope_counts(
        &self,
        tx: &mut Tx<'_>,
        project: Uuid,
        filter: &SearchFilter,
    ) -> Result<(i64, i64, i64, i64), StoreError> {
        // Count revisions, not hits. Missing or non-boolean measurements do
        // not certify complete extraction. A failed retry never supersedes
        // the coverage of the version actually published.
        Ok(sqlx::query_as(
            "SELECT count(*), count(r.parsed_at),
                    count(*) FILTER (WHERE r.parsed_at IS NOT NULL AND p.review = 'true'::jsonb),
                    count(*) FILTER (WHERE r.parsed_at IS NOT NULL
                                      AND jsonb_typeof(p.review) IS DISTINCT FROM 'boolean')
             FROM corpus.document d
             JOIN corpus.document_revision r ON r.document_id=d.id
              AND r.id=COALESCE($2::uuid,d.current_revision_id)
             LEFT JOIN LATERAL (
               SELECT pr.stats->'coverage'->'needs_review' AS review
               FROM corpus.parse_run pr WHERE pr.revision_id=r.id AND pr.status='SUCCEEDED'
               ORDER BY pr.finished_at DESC NULLS LAST, pr.id DESC LIMIT 1
             ) p ON true
             WHERE d.project_id=$1 AND d.deleted_at IS NULL
               AND ($2 IS NOT NULL OR r.status='CURRENT')
               AND (cardinality($3::uuid[])=0 OR d.id=ANY($3))
               AND (cardinality($4::text[])=0 OR d.doc_type=ANY($4))
               AND ($5::text IS NULL OR d.business_domain=$5)",
        )
        .bind(project)
        .bind(filter.revision_id)
        .bind(&filter.document_ids)
        .bind(&filter.doc_types)
        .bind(&filter.business_domain)
        .fetch_one(&mut **tx)
        .await?)
    }

    /// Never combine model spaces. Only allow a fully covered, enabled model
    /// (baseline or a finished build) for a superseded version.
    pub async fn complete_revision_model(
        &self,
        tx: &mut Tx<'_>,
        project: Uuid,
        revision: Uuid,
        active: Option<Uuid>,
    ) -> Result<Option<(Uuid, String)>, StoreError> {
        Ok(sqlx::query_as(
            "WITH target AS MATERIALIZED (
               SELECT c.id FROM corpus.chunk c JOIN corpus.document_revision r ON r.id=c.revision_id
               JOIN corpus.document d ON d.id=c.document_id AND d.id=r.document_id
               WHERE c.project_id=$1 AND c.revision_id=$2 AND d.project_id=$1 AND d.deleted_at IS NULL AND r.parsed_at IS NOT NULL
             )
             SELECT m.id, m.revision FROM target t
             JOIN corpus.embedding_1024 e ON e.chunk_id=t.id AND e.project_id=$1
             JOIN corpus.eligible_embedding_model m ON m.id=e.model_id
             WHERE (m.id=$3 OR (m.name='local-hash-1024' AND m.revision='1') OR EXISTS (
                  SELECT 1 FROM corpus.index_build b WHERE b.project_id=$1
                   AND b.model_id=m.id AND b.status='READY'))
             GROUP BY m.id, m.revision
             HAVING count(*)=(SELECT count(*) FROM target)
             ORDER BY (m.id=$3) DESC, m.id LIMIT 1",
        ).bind(project).bind(revision).bind(active).fetch_optional(&mut **tx).await?)
    }

    pub async fn search_lexical(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        tsquery: &str,
        filter: &SearchFilter,
        limit: i64,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let mut q = QueryBuilder::new(
            "SELECT c.id AS chunk_id, c.document_id, d.title AS document_title, d.doc_type,
                    c.revision_id, r.source_revision, c.locator, c.text,
                    ts_rank_cd(c.fts, to_tsquery('simple', ",
        );
        q.push_bind(tsquery);
        q.push(
            "))::float8 AS score,
                 (SELECT ev.id FROM corpus.evidence ev WHERE ev.chunk_id = c.id AND ev.project_id = c.project_id
                   AND ev.revision_id = c.revision_id AND ev.locator = c.locator
                   ORDER BY ev.created_at DESC, ev.id LIMIT 1) AS evidence_id
            FROM corpus.chunk c
            JOIN corpus.document d ON d.id = c.document_id
            JOIN corpus.document_revision r ON r.id = c.revision_id
            WHERE c.project_id = ",
        );
        q.push_bind(project_id);
        if filter.revision_id.is_none() {
            q.push(" AND c.is_current AND d.current_revision_id = c.revision_id AND r.status = 'CURRENT'");
        }
        q.push(" AND c.fts @@ to_tsquery('simple', ");
        q.push_bind(tsquery);
        q.push(")");
        push_filter(&mut q, filter);
        q.push(" ORDER BY score DESC, c.ordinal LIMIT ");
        q.push_bind(limit);

        let rows = q.build().fetch_all(&mut **tx).await?;
        Ok(rows.iter().map(|r| search_hit(r, "fulltext")).collect())
    }

    pub async fn search_vector(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        model_id: Uuid,
        embedding: &[f32],
        filter: &SearchFilter,
        limit: i64,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let vector = format_vector(embedding);
        let mut q = QueryBuilder::new("SELECT * FROM (");
        for partition in 0..PARTITION_COUNT {
            if partition > 0 {
                q.push(" UNION ALL ");
            }
            q.push(
                "(SELECT c.id AS chunk_id, c.document_id, d.title AS document_title,
                          d.doc_type, c.revision_id, r.source_revision, c.locator, c.text,
                          (1 - (e.vec <=> ",
            );
            q.push_bind(&vector);
            q.push(
                "::vector))::float8 AS score,
                          (SELECT ev.id FROM corpus.evidence ev WHERE ev.chunk_id = c.id AND ev.project_id = c.project_id
                   AND ev.revision_id = c.revision_id AND ev.locator = c.locator
                            ORDER BY ev.created_at DESC, ev.id LIMIT 1) AS evidence_id
                     FROM corpus.embedding_1024_p",
            );
            q.push(format!("{partition:02}"));
            q.push(
                " e
                     JOIN corpus.chunk c ON c.id = e.chunk_id AND c.project_id = e.project_id
                     JOIN corpus.document d ON d.id = c.document_id
                     JOIN corpus.document_revision r ON r.id = c.revision_id
                    WHERE e.project_id = ",
            );
            q.push_bind(project_id);
            q.push(" AND e.model_id = ");
            q.push_bind(model_id);
            if filter.revision_id.is_none() {
                q.push(" AND c.is_current AND d.current_revision_id = c.revision_id AND r.status = 'CURRENT'");
            }
            push_filter(&mut q, filter);
            q.push(" ORDER BY e.vec <=> ");
            q.push_bind(&vector);
            q.push("::vector LIMIT ");
            q.push_bind(limit);
            q.push(")");
        }
        q.push(") hit ORDER BY hit.score DESC LIMIT ");
        q.push_bind(limit);

        let rows = q.build().fetch_all(&mut **tx).await?;
        Ok(rows.iter().map(|r| search_hit(r, "vector")).collect())
    }

    pub async fn insert_retrieval_log(
        &self,
        tx: &mut Tx<'_>,
        log: &RetrievalLogDraft,
    ) -> Result<Uuid, StoreError> {
        let row = sqlx::query(
            "INSERT INTO corpus.retrieval_log
               (project_id, query, query_tokens, filters, lexical_mode, candidates,
                selected, rerank_used, latency_ms)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             RETURNING id",
        )
        .bind(log.project_id)
        .bind(&log.query)
        .bind(&log.query_tokens)
        .bind(&log.filters)
        .bind(&log.lexical_mode)
        .bind(&log.candidates)
        .bind(&log.selected)
        .bind(log.rerank_used)
        .bind(log.latency_ms)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("id"))
    }

    /// A superseded chunk is readable only when its document *and* revision are
    /// pinned. The project comes from the authenticated resource scope, never
    /// from the request. An old id must not silently resolve to the current text.
    pub async fn find_chunk(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        chunk_id: Uuid,
        pinned: Option<(Uuid, Uuid)>,
    ) -> Result<Option<ChunkRow>, StoreError> {
        let (document, revision) = pinned.unzip();
        let row = sqlx::query(
            "SELECT c.id, c.document_id, c.chunk_type, c.text, c.locator, c.token_count, c.char_count,
                    c.ordinal, c.revision_id, c.node_path,
                    COALESCE(c.metadata->>'parser', r.parser, 'in-process-pdf') AS parser,
                    COALESCE(c.metadata->>'parser_version', r.parser_version, '0.1.0') AS parser_version
               FROM corpus.chunk c
               JOIN corpus.document_revision r ON r.id=c.revision_id AND r.document_id=c.document_id
               JOIN corpus.document d ON d.id=c.document_id AND d.project_id=c.project_id
              WHERE c.id=$1 AND c.project_id=$2 AND d.deleted_at IS NULL AND r.parsed_at IS NOT NULL
                AND (($3::uuid IS NULL AND $4::uuid IS NULL AND c.is_current
                      AND d.current_revision_id=r.id AND r.status='CURRENT')
                  OR (d.id=$3 AND r.id=$4 AND r.status IN ('CURRENT','SUPERSEDED')))",
        )
        .bind(chunk_id)
        .bind(project_id)
        .bind(document)
        .bind(revision)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|r| ChunkRow {
            id: r.get("id"),
            document_id: r.get("document_id"),
            chunk_type: r.get("chunk_type"),
            text: r.get("text"),
            locator: r.get("locator"),
            token_count: r.get("token_count"),
            char_count: r.get("char_count"),
            ordinal: r.get("ordinal"),
            revision_id: r.get("revision_id"),
            node_path: r.get("node_path"),
            parser: r.get("parser"),
            parser_version: r.get("parser_version"),
        }))
    }

    /// Match the explorer's (ordinal, id) ordering, including sparse or repeated
    /// ordinals. Call with the verified anchor in the same retrieval snapshot.
    pub async fn neighbor_chunks(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        anchor: &ChunkRow,
    ) -> Result<(Vec<Uuid>, Vec<Uuid>), StoreError> {
        let (prev, next): (Option<Uuid>, Option<Uuid>) = sqlx::query_as(
            "SELECT
                (SELECT id FROM corpus.chunk
                  WHERE project_id=$1 AND document_id=$2 AND revision_id=$3
                    AND (ordinal, id) < ($4, $5)
                  ORDER BY ordinal DESC, id DESC LIMIT 1),
                (SELECT id FROM corpus.chunk
                  WHERE project_id=$1 AND document_id=$2 AND revision_id=$3
                    AND (ordinal, id) > ($4, $5)
                  ORDER BY ordinal, id LIMIT 1)",
        )
        .bind(project_id)
        .bind(anchor.document_id)
        .bind(anchor.revision_id)
        .bind(anchor.ordinal)
        .bind(anchor.id)
        .fetch_one(&mut **tx)
        .await?;
        Ok((prev.into_iter().collect(), next.into_iter().collect()))
    }

    pub async fn find_evidence(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        evidence_id: Uuid,
    ) -> Result<Option<EvidenceRow>, StoreError> {
        let row = sqlx::query(
            "SELECT ev.id, ev.source_type, ev.document_id, ev.revision_id, ev.locator,
                    ev.quote, ev.quote_hash, ev.resolution, ev.confidence,
                    d.title AS document_title, r.mime_type,
                    (SELECT (pr.stats->>'page_count')::bigint
                       FROM corpus.parse_run pr
                      WHERE pr.revision_id = ev.revision_id AND pr.status = 'SUCCEEDED'
                      ORDER BY pr.finished_at DESC NULLS LAST LIMIT 1) AS page_count
               FROM corpus.evidence ev
               JOIN corpus.document d ON d.id = ev.document_id AND d.project_id = ev.project_id
               JOIN corpus.document_revision r ON r.id = ev.revision_id AND r.document_id=d.id
               JOIN corpus.chunk c ON c.id=ev.chunk_id AND c.project_id=ev.project_id
                 AND c.revision_id=r.id AND c.document_id=d.id
              WHERE ev.id = $1 AND ev.project_id = $2 AND d.deleted_at IS NULL
                AND r.parsed_at IS NOT NULL AND ev.resolution='RESOLVED'
                AND (ev.locator=c.locator OR (ev.source_type='XLSX_ROW'
                  AND ev.locator->'sheet'=c.locator->'sheet'
                  AND ev.locator->'parent_range'=c.locator->'range'))",
        )
        .bind(evidence_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|r| EvidenceRow {
            id: r.get("id"),
            source_type: r.get("source_type"),
            document_id: r.get("document_id"),
            revision_id: r.get("revision_id"),
            locator: r.get("locator"),
            quote: r.get("quote"),
            quote_hash: r.get("quote_hash"),
            resolution: r.get("resolution"),
            confidence: r.get("confidence"),
            document_title: r.get("document_title"),
            mime_type: r.get("mime_type"),
            page_count: r.get("page_count"),
        }))
    }

    pub async fn page_text(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
        page: i32,
    ) -> Result<Option<String>, StoreError> {
        let row = sqlx::query(
            "SELECT text FROM corpus.doc_node
              WHERE revision_id = $1 AND node_type = 'SECTION'
                AND (locator->>'page')::int = $2
              LIMIT 1",
        )
        .bind(revision_id)
        .bind(page)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.and_then(|r| r.get::<Option<String>, _>("text")))
    }

    pub async fn project_of(
        &self,
        tx: &mut Tx<'_>,
        kind: &str,
        id: Uuid,
    ) -> Result<Option<Uuid>, StoreError> {
        let project = sqlx::query_scalar::<_, Option<Uuid>>("SELECT core.project_of($1, $2)")
            .bind(kind)
            .bind(id)
            .fetch_one(&mut **tx)
            .await?;
        Ok(project)
    }

    pub async fn evidence_count_for_page(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
    ) -> Result<i64, StoreError> {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM corpus.evidence WHERE revision_id = $1")
                .bind(revision_id)
                .fetch_one(&mut **tx)
                .await?;
        Ok(count)
    }

    pub async fn inserted_chunk_count(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
    ) -> Result<i64, StoreError> {
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM corpus.chunk WHERE revision_id = $1")
                .bind(revision_id)
                .fetch_one(&mut **tx)
                .await?;
        Ok(count)
    }

    pub async fn last_audit_for_document(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Option<DateTime<Utc>>, StoreError> {
        let ts = sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            "SELECT max(occurred_at) FROM core.audit_log
              WHERE target_type = 'document' AND target_id = $1",
        )
        .bind(document_id.to_string())
        .fetch_one(&mut **tx)
        .await?;
        Ok(ts)
    }
}

fn push_filter(q: &mut QueryBuilder<'_, sqlx::Postgres>, filter: &SearchFilter) {
    q.push(" AND d.deleted_at IS NULL AND d.project_id = c.project_id AND r.document_id = c.document_id AND r.parsed_at IS NOT NULL");
    if !filter.document_ids.is_empty() {
        q.push(" AND c.document_id = ANY(");
        q.push_bind(filter.document_ids.clone());
        q.push(")");
    }
    if !filter.doc_types.is_empty() {
        q.push(" AND d.doc_type = ANY(");
        q.push_bind(filter.doc_types.clone());
        q.push(")");
    }
    if let Some(domain) = &filter.business_domain {
        q.push(" AND d.business_domain = ");
        q.push_bind(domain.clone());
    }
    if let Some(revision) = filter.revision_id {
        q.push(" AND c.revision_id = ");
        q.push_bind(revision);
    }
}

fn index_build_row(row: &PgRow) -> IndexBuildRow {
    IndexBuildRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        model_id: row.get("model_id"),
        model_name: row.get("model_name"),
        revision: row.get("revision"),
        status: row.get("status"),
        chunk_count: row.get("chunk_count"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
        is_active: row.get("is_active"),
        target_chunks: row.get("target_chunks"),
        job_id: row.get("job_id"),
        job_status: row.get("job_status"),
        error_message: row.get("error_message"),
    }
}

fn search_hit(row: &PgRow, source: &str) -> SearchHit {
    SearchHit {
        chunk_id: row.get("chunk_id"),
        document_id: row.get("document_id"),
        document_title: row.get("document_title"),
        doc_type: row.get("doc_type"),
        revision_id: row.get("revision_id"),
        source_revision: row.get("source_revision"),
        locator: row.get("locator"),
        quote: row.get("text"),
        score: row.get("score"),
        rerank_score: None,
        sources: vec![source.to_owned()],
        evidence_id: row.get("evidence_id"),
    }
}

fn format_vector(values: &[f32]) -> String {
    let mut out = String::with_capacity(values.len() * 12 + 2);
    out.push('[');
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!("{v:.6}"));
    }
    out.push(']');
    out
}

/// Retrieval Engine の 1 回分の実行記録。
#[derive(Debug, Clone)]
pub struct RetrievalRunDraft {
    pub id: Uuid,
    pub project_id: Uuid,
    pub query: String,
    pub strategy: String,
    pub strategy_reason: String,
    pub request: serde_json::Value,
    pub response_stats: serde_json::Value,
    pub degraded: Vec<String>,
    pub latency_ms: i64,
    pub created_by: Option<Uuid>,
}

/// 段階ごとの記録（trace）。
#[derive(Debug, Clone)]
pub struct RetrievalStageDraft {
    pub seq: i32,
    pub stage: String,
    pub input_summary: serde_json::Value,
    pub output_summary: serde_json::Value,
    pub candidates: i64,
    pub kept: i64,
    pub latency_ms: i64,
}

/// 実行記録の一覧 1 行。
#[derive(Debug, Clone)]
pub struct RetrievalRunRow {
    pub id: Uuid,
    pub query: String,
    pub strategy: String,
    pub strategy_reason: String,
    pub latency_ms: i64,
    pub degraded: Vec<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl Store {
    pub async fn insert_retrieval_run(
        &self,
        tx: &mut Tx<'_>,
        run: &RetrievalRunDraft,
        stages: &[RetrievalStageDraft],
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.retrieval_run
               (id, project_id, query, strategy, strategy_reason, request,
                response_stats, degraded, latency_ms, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
        )
        .bind(run.id)
        .bind(run.project_id)
        .bind(&run.query)
        .bind(&run.strategy)
        .bind(&run.strategy_reason)
        .bind(&run.request)
        .bind(&run.response_stats)
        .bind(&run.degraded)
        .bind(run.latency_ms as i32)
        .bind(run.created_by)
        .execute(&mut **tx)
        .await?;

        for stage in stages {
            sqlx::query(
                "INSERT INTO corpus.retrieval_stage
                   (id, run_id, seq, stage, input_summary, output_summary,
                    candidates, kept, latency_ms)
                 VALUES (gen_random_uuid(), $1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(run.id)
            .bind(stage.seq)
            .bind(&stage.stage)
            .bind(&stage.input_summary)
            .bind(&stage.output_summary)
            .bind(stage.candidates as i32)
            .bind(stage.kept as i32)
            .bind(stage.latency_ms as i32)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    pub async fn retrieval_runs(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        author: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<RetrievalRunRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, query, strategy, strategy_reason, latency_ms, degraded, created_at
               FROM corpus.retrieval_run
              WHERE project_id = $1 AND ($2::uuid IS NULL OR created_by = $2)
              ORDER BY created_at DESC, id DESC
              LIMIT $3",
        )
        .bind(project_id)
        .bind(author)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| RetrievalRunRow {
                id: row.get("id"),
                query: row.get("query"),
                strategy: row.get("strategy"),
                strategy_reason: row.get("strategy_reason"),
                latency_ms: i64::from(row.get::<i32, _>("latency_ms")),
                degraded: row.get("degraded"),
                created_at: row.get("created_at"),
            })
            .collect())
    }
}

/// 関係の登録内容。
#[derive(Debug, Clone)]
pub struct ChunkRelationDraft<'a> {
    pub project_id: Uuid,
    pub src: Uuid,
    pub dst: Uuid,
    pub relation: &'a str,
    pub confidence: f32,
    pub method: &'a str,
    pub evidence_id: Option<Uuid>,
    pub note: Option<&'a str>,
}

/// `chunk_relations` の引数（多いのでまとめる）。
#[derive(Debug, Clone)]
pub struct ChunkRelationQuery<'a> {
    pub project_id: Uuid,
    pub chunk_ids: &'a [Uuid],
    pub rel_types: &'a [String],
    /// `OUT` / `IN` / それ以外は両方向
    pub direction: &'a str,
    pub min_confidence: f32,
    pub limit: i64,
    pub filter: &'a SearchFilter,
}

/// Chunk 間の関係 1 行。
#[derive(Debug, Clone)]
pub struct ChunkRelationRow {
    pub src_chunk_id: Uuid,
    pub dst_chunk_id: Uuid,
    pub relation: String,
    pub confidence: f32,
    pub method: String,
    pub evidence_id: Option<Uuid>,
}

/// Chunk が属する SECTION ノード（doc_node.id）。章への所属は型付き locator
/// または正規 SECTION ordinal から解決する。
#[derive(Debug, Clone)]
pub struct ChunkSection {
    pub chunk_id: Uuid,
    pub node_id: uuid::Uuid,
}

impl Store {
    /// 複数 chunk の関係をまとめて引く（N+1 を避ける）。
    ///
    /// `direction`: `OUT` は src→dst、`IN` は dst→src、それ以外は両方向。
    pub async fn chunk_relations(
        &self,
        tx: &mut Tx<'_>,
        query: ChunkRelationQuery<'_>,
    ) -> Result<Vec<ChunkRelationRow>, StoreError> {
        let ChunkRelationQuery {
            project_id,
            chunk_ids,
            rel_types,
            direction,
            min_confidence,
            limit,
            filter,
        } = query;
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = QueryBuilder::new(
            "SELECT rel.src_chunk_id, rel.dst_chunk_id, rel.relation, rel.confidence, rel.method, ev.id AS evidence_id
               FROM corpus.chunk_relation rel
               JOIN corpus.chunk c ON c.project_id = rel.project_id AND c.id = ",
        );
        match direction {
            "OUT" => {
                q.push("rel.dst_chunk_id");
            }
            "IN" => {
                q.push("rel.src_chunk_id");
            }
            _ => {
                q.push("CASE WHEN rel.src_chunk_id = ANY(");
                q.push_bind(chunk_ids);
                q.push(") THEN rel.dst_chunk_id ELSE rel.src_chunk_id END");
            }
        }
        q.push(" JOIN corpus.document d ON d.id = c.document_id
                 JOIN corpus.document_revision r ON r.id = c.revision_id
                 LEFT JOIN corpus.evidence ev ON ev.id = rel.evidence_id AND ev.project_id = rel.project_id");
        if let Some(revision) = filter.revision_id {
            q.push(" AND ev.revision_id = ");
            q.push_bind(revision);
        }
        if !filter.document_ids.is_empty() {
            q.push(" AND ev.document_id = ANY(");
            q.push_bind(filter.document_ids.clone());
            q.push(")");
        }
        q.push(" WHERE rel.project_id = ");
        q.push_bind(project_id);
        q.push(" AND rel.confidence >= ");
        q.push_bind(min_confidence);
        if !rel_types.is_empty() {
            q.push(" AND rel.relation = ANY(");
            q.push_bind(rel_types);
            q.push(")");
        }
        q.push(" AND (");
        if direction != "IN" {
            q.push("rel.src_chunk_id = ANY(");
            q.push_bind(chunk_ids);
            q.push(")");
        }
        if direction != "OUT" {
            if direction != "IN" {
                q.push(" OR ");
            }
            q.push("rel.dst_chunk_id = ANY(");
            q.push_bind(chunk_ids);
            q.push(")");
        }
        q.push(")");
        push_graph_scope(&mut q, filter);
        q.push(" ORDER BY rel.confidence DESC, rel.relation, rel.id LIMIT ");
        q.push_bind(limit);
        let rows = q.build().fetch_all(&mut **tx).await?;
        Ok(rows
            .iter()
            .map(|row| ChunkRelationRow {
                src_chunk_id: row.get("src_chunk_id"),
                dst_chunk_id: row.get("dst_chunk_id"),
                relation: row.get("relation"),
                confidence: row.get("confidence"),
                method: row.get("method"),
                evidence_id: row.get("evidence_id"),
            })
            .collect())
    }

    /// 関係を登録する（Phase 3 では受入と手動登録のみ）。
    pub async fn insert_chunk_relation(
        &self,
        tx: &mut Tx<'_>,
        relation: ChunkRelationDraft<'_>,
    ) -> Result<Uuid, StoreError> {
        let ChunkRelationDraft {
            project_id,
            src,
            dst,
            relation,
            confidence,
            method,
            evidence_id,
            note,
        } = relation;
        let row = sqlx::query(
            "INSERT INTO corpus.chunk_relation
               (project_id, src_chunk_id, dst_chunk_id, relation, confidence, method,
                evidence_id, note)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (project_id, src_chunk_id, dst_chunk_id, relation)
             DO UPDATE SET confidence = EXCLUDED.confidence,
                           method = EXCLUDED.method,
                           evidence_id = EXCLUDED.evidence_id,
                           note = EXCLUDED.note
             RETURNING id",
        )
        .bind(project_id)
        .bind(src)
        .bind(dst)
        .bind(relation)
        .bind(confidence)
        .bind(method)
        .bind(evidence_id)
        .bind(note)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("id"))
    }

    /// chunk → 所属 SECTION ノード。原本 locator と SECTION ordinal を照合する。
    pub async fn chunk_sections(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        chunk_ids: &[Uuid],
    ) -> Result<Vec<ChunkSection>, StoreError> {
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = QueryBuilder::new(
            "SELECT c.id AS chunk_id, n.id AS node_id
               FROM corpus.chunk c
               JOIN corpus.doc_node n ON n.revision_id = c.revision_id
               WHERE c.project_id = ",
        );
        q.push_bind(project_id);
        q.push(" AND c.id = ANY(");
        q.push_bind(chunk_ids);
        q.push(") AND ");
        q.push(CHUNK_SECTION_PREDICATE);
        let rows = q.build().fetch_all(&mut **tx).await?;
        Ok(rows
            .iter()
            .map(|row| ChunkSection {
                chunk_id: row.get("chunk_id"),
                node_id: row.get("node_id"),
            })
            .collect())
    }

    /// One bounded result set for all seed sections. Direction, endpoint type,
    /// confidence and requested document scope are checked before the limit.
    pub async fn section_relations(
        &self,
        tx: &mut Tx<'_>,
        query: ChunkRelationQuery<'_>,
    ) -> Result<Vec<ChunkRelationRow>, StoreError> {
        let ChunkRelationQuery {
            project_id,
            chunk_ids,
            rel_types,
            direction,
            min_confidence,
            limit,
            filter,
        } = query;
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = QueryBuilder::new(
            "WITH seeds AS (
            SELECT c.id AS src, n.id::text AS seed_key FROM corpus.chunk c
            JOIN corpus.doc_node n ON n.revision_id=c.revision_id
            WHERE c.project_id=",
        );
        q.push_bind(project_id)
            .push(" AND c.id=ANY(")
            .push_bind(chunk_ids)
            .push(") AND ")
            .push(CHUNK_SECTION_PREDICATE);
        q.push(
            "), candidates AS (
            SELECT s.src, c.id AS dst, e.rel_type, e.confidence, c.ordinal,
                   row_number() OVER (PARTITION BY c.id ORDER BY e.confidence DESC,
                         array_position(",
        )
        .push_bind(chunk_ids)
        .push(
            ", s.src), e.id) AS rank
            FROM seeds s JOIN graph_meta.kb_entity a ON a.natural_key=s.seed_key
            JOIN graph_meta.kb_relationship e ON e.project_id=a.project_id AND (",
        );
        match direction {
            "IN" => q.push("e.dst_id=a.id"),
            "OUT" => q.push("e.src_id=a.id"),
            _ => q.push("e.src_id=a.id OR e.dst_id=a.id"),
        };
        q.push(
            ") JOIN graph_meta.kb_entity b ON b.project_id=a.project_id AND b.id=
                   CASE WHEN e.src_id=a.id THEN e.dst_id ELSE e.src_id END
            JOIN corpus.doc_node n ON n.id::text=b.natural_key AND n.revision_id::text=b.revision
            JOIN corpus.chunk c ON c.revision_id=n.revision_id AND c.project_id=a.project_id
            JOIN corpus.document d ON d.id=c.document_id
            JOIN corpus.document_revision r ON r.id=c.revision_id
            WHERE a.entity_type='Section' AND b.entity_type='Section'
              AND a.project_id=",
        )
        .push_bind(project_id)
        .push(" AND e.confidence >= ")
        .push_bind(min_confidence)
        .push(" AND NOT (c.id=ANY(")
        .push_bind(chunk_ids)
        .push(")) AND ")
        .push(CHUNK_SECTION_PREDICATE);
        if !rel_types.is_empty() {
            q.push(" AND e.rel_type=ANY(")
                .push_bind(rel_types)
                .push(")");
        }
        push_graph_scope(&mut q, filter);
        q.push(
            ") SELECT src,dst,rel_type,confidence FROM candidates WHERE rank=1
                  ORDER BY confidence DESC, ordinal, dst LIMIT ",
        )
        .push_bind(limit);
        Ok(q.build()
            .fetch_all(&mut **tx)
            .await?
            .into_iter()
            .map(|row| ChunkRelationRow {
                src_chunk_id: row.get("src"),
                dst_chunk_id: row.get("dst"),
                relation: row.get("rel_type"),
                confidence: row.get("confidence"),
                method: "SECTION".into(),
                evidence_id: None,
            })
            .collect())
    }

    /// id 指定で chunk を引く（関係から辿った先を読むため）。
    pub async fn chunks_by_ids(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        chunk_ids: &[Uuid],
        filter: &SearchFilter,
    ) -> Result<Vec<SearchHit>, StoreError> {
        if chunk_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = QueryBuilder::new(GRAPH_CHUNKS_SELECT);
        q.push(" WHERE c.project_id = ");
        q.push_bind(project_id);
        q.push(" AND c.id = ANY(");
        q.push_bind(chunk_ids);
        q.push(")");
        push_graph_scope(&mut q, filter);
        let rows = q.build().fetch_all(&mut **tx).await?;
        Ok(rows.iter().map(|row| search_hit(row, "graph")).collect())
    }

    /// 指定 SECTION に属する、要求スコープ内の chunk。
    pub async fn chunks_for_nodes(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        node_ids: &[Uuid],
        limit: i64,
        filter: &SearchFilter,
    ) -> Result<Vec<SearchHit>, StoreError> {
        if node_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut q = QueryBuilder::new(GRAPH_CHUNKS_SELECT);
        q.push(" WHERE c.project_id = ");
        q.push_bind(project_id);
        push_graph_scope(&mut q, filter);
        q.push(" AND EXISTS (SELECT 1 FROM corpus.doc_node n WHERE n.id = ANY(");
        q.push_bind(node_ids);
        q.push(") AND n.revision_id = c.revision_id AND ");
        q.push(CHUNK_SECTION_PREDICATE);
        q.push(") ORDER BY c.ordinal, c.id LIMIT ");
        q.push_bind(limit);
        let rows = q.build().fetch_all(&mut **tx).await?;
        Ok(rows.iter().map(|row| search_hit(row, "graph")).collect())
    }
}

// DOCX に ordinal ではなく見出し名が入り、同名の章も存在する。
// PARAGRAPH/TABLE の locator は文書内で一意なので、実際の親を照合する。
const CHUNK_SECTION_PREDICATE: &str = "n.node_type = 'SECTION' AND (
    (c.locator->>'kind' = 'docx' AND EXISTS (
        SELECT 1 FROM corpus.doc_node child
        WHERE child.revision_id = c.revision_id AND child.parent_id = n.id
          AND (
            (child.node_type = 'PARAGRAPH' AND child.locator->'paragraph' = c.locator->'paragraph')
            OR (child.node_type = 'TABLE' AND child.locator->'table' = c.locator->'table')
          )
    ))
    OR (c.locator->>'kind' = 'pptx' AND n.locator->>'kind' = 'pptx'
        AND n.locator->'slide' = c.locator->'slide')
    OR (c.locator->>'kind' IS DISTINCT FROM 'docx' AND c.locator->>'kind' IS DISTINCT FROM 'pptx'
        AND ('SECTION:' || n.ordinal::text) = ANY(c.node_path))
    OR (n.locator->'page' = c.locator->'page' AND jsonb_typeof(c.locator->'page') = 'number')
)";

const GRAPH_CHUNKS_SELECT: &str =
    "SELECT c.id AS chunk_id, c.document_id, d.title AS document_title,
       d.doc_type, c.revision_id, r.source_revision, c.locator, c.text AS text,
       0.0::float8 AS score,
       (SELECT e.id FROM corpus.evidence e WHERE e.chunk_id = c.id AND e.project_id = c.project_id
         AND e.revision_id = c.revision_id AND e.locator = c.locator
        ORDER BY e.created_at DESC, e.id LIMIT 1) AS evidence_id
       FROM corpus.chunk c JOIN corpus.document d ON d.id = c.document_id
       JOIN corpus.document_revision r ON r.id = c.revision_id";

fn push_graph_scope(q: &mut QueryBuilder<'_, sqlx::Postgres>, filter: &SearchFilter) {
    if filter.revision_id.is_none() {
        q.push(
            " AND c.is_current AND d.current_revision_id = c.revision_id AND r.status = 'CURRENT'",
        );
    }
    push_filter(q, filter);
}

/// Fetch representative quotations and the exact XLSX row sources in one query.
/// Ranking uses indexed text; context must not cite synthetic headings.
pub struct HitEvidence {
    pub chunk_id: Uuid,
    pub quote_hash: Vec<u8>,
    pub id: Uuid,
    pub quote: String,
    pub locator: Value,
    pub row: bool,
}

impl Store {
    pub async fn hit_evidence(
        &self,
        tx: &mut Tx<'_>,
        project: Uuid,
        ids: &[Uuid],
    ) -> Result<Vec<HitEvidence>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query("SELECT e.chunk_id, e.id, e.quote, e.quote_hash, e.locator, e.source_type='XLSX_ROW' AS row_item
             FROM corpus.evidence e JOIN corpus.chunk c ON c.id=e.chunk_id AND c.project_id=e.project_id
             AND c.revision_id=e.revision_id AND c.document_id=e.document_id
             WHERE c.project_id=$1 AND c.id=ANY($2) AND e.resolution='RESOLVED'
               AND (e.locator=c.locator OR (e.source_type='XLSX_ROW' AND e.locator->'sheet'=c.locator->'sheet'
                         AND e.locator->'parent_range'=c.locator->'range'))
             ORDER BY e.chunk_id, e.locator->'row', e.id")
             .bind(project).bind(ids).fetch_all(&mut **tx).await?;
        Ok(rows
            .into_iter()
            .map(|r| HitEvidence {
                chunk_id: r.get("chunk_id"),
                quote_hash: r.get("quote_hash"),
                id: r.get("id"),
                quote: r.get("quote"),
                locator: r.get("locator"),
                row: r.get("row_item"),
            })
            .collect())
    }
}

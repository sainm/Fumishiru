use chrono::{DateTime, Utc};
use sqlx::Row;
use uuid::Uuid;

use crate::knowledge::NodeDraft;
use crate::pool::{Store, StoreError, Tx};

#[derive(Debug, Clone)]
pub struct DocumentRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub doc_type: String,
    pub title: String,
    pub business_domain: Option<String>,
    pub acl_groups: Vec<String>,
    pub current_revision_id: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct RevisionRow {
    pub id: Uuid,
    pub document_id: Uuid,
    pub source_revision: Option<String>,
    pub content_hash: Vec<u8>,
    pub object_key: String,
    pub file_size: i64,
    pub mime_type: String,
    pub status: String,
    pub parser: Option<String>,
    pub parser_version: Option<String>,
    pub acquired_at: DateTime<Utc>,
    pub parsed_at: Option<DateTime<Utc>>,
    pub page_count: i64,
    pub chunk_count: i64,
    pub parse_status: String,
    pub coverage: Option<serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct DocumentListRow {
    pub id: Uuid,
    pub title: String,
    pub doc_type: String,
    pub business_domain: Option<String>,
    pub current_revision_id: Option<Uuid>,
    pub pending_revision_id: Option<Uuid>,
    pub pending_source_revision: Option<String>,
    pub pending_parse_status: Option<String>,
    pub page_count: i64,
    pub chunk_count: i64,
    pub parse_status: String,
    pub coverage: Option<serde_json::Value>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewDocument {
    pub id: Uuid,
    pub project_id: Uuid,
    pub doc_type: String,
    pub title: String,
    pub business_domain: Option<String>,
    pub acl_groups: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NewRevision {
    pub id: Uuid,
    pub document_id: Uuid,
    pub source_revision: Option<String>,
    pub content_hash: Vec<u8>,
    pub object_key: String,
    pub file_size: i64,
    pub mime_type: String,
    pub acquired_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default)]
pub struct DocumentFilter {
    pub doc_type: Option<String>,
    pub business_domain: Option<String>,
    pub parse_status: Option<String>,
    pub query: Option<String>,
    pub cursor_created_at: Option<DateTime<Utc>>,
    pub cursor_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct RevisionStats {
    pub page_count: i64,
    pub chunk_count: i64,
    pub parse_status: String,
}

impl Store {
    pub async fn insert_document(
        &self,
        tx: &mut Tx<'_>,
        doc: &NewDocument,
    ) -> Result<DocumentRow, StoreError> {
        let row = sqlx::query(
            "INSERT INTO corpus.document (id, project_id, doc_type, title, business_domain, acl_groups)
             VALUES ($1, $2, $3, $4, $5, $6)
             RETURNING id, project_id, doc_type, title, business_domain, acl_groups,
                       current_revision_id, created_at, updated_at",
        )
        .bind(doc.id)
        .bind(doc.project_id)
        .bind(&doc.doc_type)
        .bind(&doc.title)
        .bind(&doc.business_domain)
        .bind(&doc.acl_groups)
        .fetch_one(&mut **tx)
        .await?;
        Ok(document_row(&row))
    }

    pub async fn insert_revision(
        &self,
        tx: &mut Tx<'_>,
        rev: &NewRevision,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.document_revision
               (id, document_id, source_revision, content_hash, object_key, file_size,
                mime_type, status, acquired_at, parser, parser_version)
             VALUES ($1, $2, $3, $4, $5, $6, $7,
                CASE WHEN EXISTS (SELECT 1 FROM corpus.document
                    WHERE id = $2 AND current_revision_id IS NOT NULL)
                    THEN 'PENDING' ELSE 'CURRENT' END, $8,
                CASE
                  WHEN $7 LIKE '%spreadsheetml%' OR lower($7) = 'application/vnd.ms-excel.sheet.macroenabled.12' THEN 'xlsx-native'
                  WHEN $7 LIKE '%wordprocessingml%' THEN 'docx-native'
                  WHEN $7 LIKE '%presentationml%' THEN 'pptx-native'
                  ELSE 'in-process-pdf'
                END,
                '0.1.0')",
        )
        .bind(rev.id)
        .bind(rev.document_id)
        .bind(&rev.source_revision)
        .bind(&rev.content_hash)
        .bind(&rev.object_key)
        .bind(rev.file_size)
        .bind(&rev.mime_type)
        .bind(rev.acquired_at)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn set_current_revision(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
        revision_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query("UPDATE corpus.document SET current_revision_id = $2 WHERE id = $1")
            .bind(document_id)
            .bind(revision_id)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn list_revisions(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Vec<RevisionRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT r.id, r.document_id, r.source_revision, r.content_hash, r.object_key,
                    r.file_size, r.mime_type, r.status,
                    COALESCE(published.stats#>>'{plan,parser}', published.parser, r.parser) AS parser,
                    COALESCE(published.stats#>>'{plan,parser_version}', published.parser_version, r.parser_version) AS parser_version,
                    r.acquired_at, r.parsed_at,
                    COALESCE((published.stats->>'page_count')::bigint, 0) AS page_count,
                    published.stats->'coverage' AS coverage,
                    (SELECT count(*) FROM corpus.chunk c
                      WHERE c.revision_id = r.id) AS chunk_count,
                    COALESCE((SELECT pr.status FROM corpus.parse_run pr
                               WHERE pr.revision_id = r.id AND pr.parse_epoch = r.parse_epoch
                               ORDER BY CASE WHEN pr.status='RUNNING' AND pr.id=r.active_parse_id THEN 0
                                             WHEN pr.status='PENDING' THEN 1
                                             WHEN pr.status='RUNNING' THEN 3 ELSE 2 END,
                                        pr.finished_at DESC NULLS LAST, pr.started_at DESC NULLS LAST,
                                        pr.id DESC LIMIT 1), 'NOT_PARSED') AS parse_status
               FROM corpus.document_revision r
               LEFT JOIN LATERAL (
                   SELECT pr.stats, pr.parser, pr.parser_version FROM corpus.parse_run pr
                   WHERE pr.revision_id = r.id AND pr.status = 'SUCCEEDED'
                   ORDER BY pr.finished_at DESC NULLS LAST, pr.id DESC LIMIT 1
               ) published ON true
              WHERE r.document_id = $1
              ORDER BY r.acquired_at DESC",
        )
        .bind(document_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows.iter().map(revision_row).collect())
    }

    pub async fn supersede_pending_revision(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE corpus.document_revision
                SET status = 'SUPERSEDED', active_parse_id = NULL
              WHERE document_id = $1 AND status = 'PENDING'",
        )
        .bind(document_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// The caller holds the document lock and has verified the immutable original.
    /// An epoch also fences earlier jobs which had not yet acquired active_parse_id.
    pub async fn reopen_unparsed_revision(
        &self,
        tx: &mut Tx<'_>,
        document: Uuid,
        revision: Uuid,
    ) -> Result<bool, StoreError> {
        let changed = sqlx::query(
            "UPDATE corpus.document_revision SET status='PENDING',
             active_parse_id=NULL, parse_epoch=parse_epoch+1
             WHERE document_id=$1 AND id=$2 AND status='SUPERSEDED' AND parsed_at IS NULL",
        )
        .bind(document)
        .bind(revision)
        .execute(&mut **tx)
        .await?;
        Ok(changed.rows_affected() == 1)
    }

    pub async fn parse_epoch(&self, tx: &mut Tx<'_>, revision: Uuid) -> Result<i64, StoreError> {
        Ok(
            sqlx::query_scalar("SELECT parse_epoch FROM corpus.document_revision WHERE id=$1")
                .bind(revision)
                .fetch_one(&mut **tx)
                .await?,
        )
    }

    pub async fn activate_revision(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
        revision_id: Uuid,
    ) -> Result<(), StoreError> {
        self.switch_revision(tx, document_id, revision_id, false)
            .await
    }

    pub async fn switch_revision(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
        revision_id: Uuid,
        preserve_pending: bool,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE corpus.document_revision
                SET status = 'SUPERSEDED',
                    active_parse_id = CASE WHEN id = $2 THEN active_parse_id ELSE NULL END
              WHERE document_id = $1 AND (NOT $3 OR status <> 'PENDING' OR id = $2)",
        )
        .bind(document_id)
        .bind(revision_id)
        .bind(preserve_pending)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE corpus.document_revision
                SET status = 'CURRENT'
              WHERE document_id = $1 AND id = $2",
        )
        .bind(document_id)
        .bind(revision_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE corpus.chunk
                SET is_current = (revision_id = $2),
                    superseded_at = CASE WHEN revision_id = $2 THEN NULL ELSE now() END
              WHERE document_id = $1",
        )
        .bind(document_id)
        .bind(revision_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE corpus.document
                SET updated_at = CASE WHEN current_revision_id IS DISTINCT FROM $2
                        THEN GREATEST(updated_at, statement_timestamp()) ELSE updated_at END,
                    current_revision_id = $2 WHERE id = $1",
        )
        .bind(document_id)
        .bind(revision_id)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Call while holding the same document lock as revision creation/publication.
    pub async fn pending_revision_of(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Option<Uuid>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM corpus.document_revision WHERE document_id = $1 AND status = 'PENDING'",
        )
        .bind(document_id)
        .fetch_optional(&mut **tx)
        .await?)
    }

    pub async fn current_revision_of(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Option<Uuid>, StoreError> {
        let row = sqlx::query("SELECT current_revision_id FROM corpus.document WHERE id = $1")
            .bind(document_id)
            .fetch_optional(&mut **tx)
            .await?;
        Ok(row.and_then(|row| row.get("current_revision_id")))
    }

    pub async fn document_node_drafts(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
    ) -> Result<Vec<NodeDraft>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, revision_id, parent_id, node_type, locator, ordinal, text, meta
               FROM corpus.doc_node
              WHERE revision_id = $1
              ORDER BY ordinal, id",
        )
        .bind(revision_id)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .iter()
            .map(|row| NodeDraft {
                id: row.get("id"),
                revision_id: row.get("revision_id"),
                parent_id: row.get("parent_id"),
                node_type: row.get("node_type"),
                locator: row.get("locator"),
                ordinal: row.get("ordinal"),
                text: row.get("text"),
                meta: row.get("meta"),
            })
            .collect())
    }

    pub async fn find_document(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Option<DocumentRow>, StoreError> {
        let row = sqlx::query(
            "SELECT id, project_id, doc_type, title, business_domain, acl_groups,
                    current_revision_id, created_at, updated_at
               FROM corpus.document
              WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(document_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(document_row))
    }

    pub async fn find_current_revision(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Option<RevisionRow>, StoreError> {
        let row = sqlx::query(
            "SELECT r.id, r.document_id, r.source_revision, r.content_hash, r.object_key,
                    r.file_size, r.mime_type, r.status,
                    COALESCE(published.stats#>>'{plan,parser}', published.parser, r.parser) AS parser,
                    COALESCE(published.stats#>>'{plan,parser_version}', published.parser_version, r.parser_version) AS parser_version,
                    r.acquired_at, r.parsed_at,
                    COALESCE((published.stats->>'page_count')::bigint, 0) AS page_count,
                    published.stats->'coverage' AS coverage,
                    (SELECT count(*) FROM corpus.chunk c
                      WHERE c.revision_id = r.id) AS chunk_count,
                    COALESCE((SELECT pr.status FROM corpus.parse_run pr
                               WHERE pr.revision_id = r.id AND pr.parse_epoch = r.parse_epoch
                               ORDER BY CASE WHEN pr.status='RUNNING' AND pr.id=r.active_parse_id THEN 0
                                             WHEN pr.status='PENDING' THEN 1
                                             WHEN pr.status='RUNNING' THEN 3 ELSE 2 END,
                                        pr.finished_at DESC NULLS LAST, pr.started_at DESC NULLS LAST,
                                        pr.id DESC LIMIT 1), 'NOT_PARSED') AS parse_status
               FROM corpus.document_revision r
               LEFT JOIN LATERAL (
                   SELECT pr.stats, pr.parser, pr.parser_version FROM corpus.parse_run pr
                   WHERE pr.revision_id = r.id AND pr.status = 'SUCCEEDED'
                   ORDER BY pr.finished_at DESC NULLS LAST, pr.id DESC LIMIT 1
               ) published ON true
              WHERE r.document_id = $1 AND r.status = 'CURRENT'",
        )
        .bind(document_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(revision_row))
    }

    pub async fn find_revision(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
    ) -> Result<Option<RevisionRow>, StoreError> {
        let row = sqlx::query(
            "SELECT r.id, r.document_id, r.source_revision, r.content_hash, r.object_key,
                    r.file_size, r.mime_type, r.status,
                    COALESCE(published.stats#>>'{plan,parser}', published.parser, r.parser) AS parser,
                    COALESCE(published.stats#>>'{plan,parser_version}', published.parser_version, r.parser_version) AS parser_version,
                    r.acquired_at, r.parsed_at,
                    COALESCE((published.stats->>'page_count')::bigint, 0) AS page_count,
                    published.stats->'coverage' AS coverage,
                    (SELECT count(*) FROM corpus.chunk c
                      WHERE c.revision_id = r.id) AS chunk_count,
                    COALESCE((SELECT pr.status FROM corpus.parse_run pr
                               WHERE pr.revision_id = r.id AND pr.parse_epoch = r.parse_epoch
                               ORDER BY CASE WHEN pr.status='RUNNING' AND pr.id=r.active_parse_id THEN 0
                                             WHEN pr.status='PENDING' THEN 1
                                             WHEN pr.status='RUNNING' THEN 3 ELSE 2 END,
                                        pr.finished_at DESC NULLS LAST, pr.started_at DESC NULLS LAST,
                                        pr.id DESC LIMIT 1), 'NOT_PARSED') AS parse_status
               FROM corpus.document_revision r
               LEFT JOIN LATERAL (
                   SELECT pr.stats, pr.parser, pr.parser_version FROM corpus.parse_run pr
                   WHERE pr.revision_id = r.id AND pr.status = 'SUCCEEDED'
                   ORDER BY pr.finished_at DESC NULLS LAST, pr.id DESC LIMIT 1
               ) published ON true
              WHERE r.id = $1",
        )
        .bind(revision_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(revision_row))
    }

    pub async fn find_revision_by_hash(
        &self,
        tx: &mut Tx<'_>,
        content_hash: &[u8],
    ) -> Result<Option<(Uuid, Uuid)>, StoreError> {
        let row = sqlx::query(
            "SELECT d.id AS document_id, r.id AS revision_id
               FROM corpus.document_revision r
               JOIN corpus.document d ON d.id = r.document_id
              WHERE r.content_hash = $1 AND d.deleted_at IS NULL
              ORDER BY r.acquired_at DESC
              LIMIT 1",
        )
        .bind(content_hash)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|r| (r.get("document_id"), r.get("revision_id"))))
    }

    pub async fn revision_by_object_key(
        &self,
        tx: &mut Tx<'_>,
        object_key: &str,
    ) -> Result<Option<Uuid>, StoreError> {
        let row = sqlx::query(
            "SELECT r.id
               FROM corpus.document_revision r
               JOIN corpus.document d ON d.id = r.document_id
              WHERE r.object_key = $1 AND d.deleted_at IS NULL
              LIMIT 1",
        )
        .bind(object_key)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|r| r.get("id")))
    }

    pub async fn list_documents(
        &self,
        tx: &mut Tx<'_>,
        filter: &DocumentFilter,
        limit: i64,
    ) -> Result<Vec<DocumentListRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT d.id, d.title, d.doc_type, d.business_domain, d.current_revision_id,
                    COALESCE((published.stats->>'page_count')::bigint,0) AS page_count,
                    published.stats->'coverage' AS coverage,
                    COALESCE(counts.chunk_count, 0) AS chunk_count,
                    COALESCE(latest.status, 'NOT_PARSED') AS parse_status,
                    pending.id AS pending_revision_id,
                    pending.source_revision AS pending_source_revision,
                    CASE WHEN pending.id IS NOT NULL
                         THEN COALESCE(pending_run.status, 'NOT_PARSED') END AS pending_parse_status,
                    d.updated_at
               FROM corpus.document d
               LEFT JOIN LATERAL (
                 SELECT pr.stats FROM corpus.parse_run pr
                 WHERE pr.revision_id=d.current_revision_id AND pr.status='SUCCEEDED'
                 ORDER BY pr.finished_at DESC NULLS LAST, pr.id DESC LIMIT 1
               ) published ON true
               LEFT JOIN LATERAL (
                 SELECT pr.status FROM corpus.parse_run pr
                   JOIN corpus.document_revision r ON r.id=pr.revision_id AND r.parse_epoch=pr.parse_epoch
                  WHERE pr.revision_id = d.current_revision_id
                  ORDER BY CASE WHEN pr.status='RUNNING' AND pr.id=r.active_parse_id THEN 0
                                WHEN pr.status='PENDING' THEN 1
                                WHEN pr.status='RUNNING' THEN 3 ELSE 2 END,
                           pr.finished_at DESC NULLS LAST, pr.started_at DESC NULLS LAST, pr.id DESC
                  LIMIT 1
               ) latest ON true
               LEFT JOIN corpus.document_revision pending
                    ON pending.document_id=d.id AND pending.status='PENDING'
               LEFT JOIN LATERAL (
                 SELECT pr.status FROM corpus.parse_run pr
                  WHERE pr.revision_id=pending.id AND pr.parse_epoch=pending.parse_epoch
                  ORDER BY CASE WHEN pr.status='RUNNING' AND pr.id=pending.active_parse_id THEN 0
                                WHEN pr.status='PENDING' THEN 1
                                WHEN pr.status='RUNNING' THEN 3 ELSE 2 END,
                           pr.finished_at DESC NULLS LAST, pr.started_at DESC NULLS LAST, pr.id DESC
                  LIMIT 1
               ) pending_run ON true
               LEFT JOIN LATERAL (
                 SELECT count(*) AS chunk_count
                   FROM corpus.chunk c
                  WHERE c.document_id = d.id AND c.is_current
               ) counts ON true
              WHERE d.deleted_at IS NULL
                AND ($1::text IS NULL OR d.doc_type = $1)
                AND ($2::text IS NULL OR d.business_domain = $2)
                AND ($3::text IS NULL OR COALESCE(latest.status, 'NOT_PARSED') = $3
                     OR (pending.id IS NOT NULL AND COALESCE(pending_run.status, 'NOT_PARSED') = $3))
                AND ($4::text IS NULL OR d.title ILIKE '%' || $4 || '%')
                AND ($5::timestamptz IS NULL OR (d.updated_at, d.id) < ($5, $6))
              ORDER BY d.updated_at DESC, d.id DESC
              LIMIT $7",
        )
        .bind(&filter.doc_type)
        .bind(&filter.business_domain)
        .bind(&filter.parse_status)
        .bind(&filter.query)
        .bind(filter.cursor_created_at)
        .bind(filter.cursor_id)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| DocumentListRow {
                id: r.get("id"),
                title: r.get("title"),
                doc_type: r.get("doc_type"),
                business_domain: r.get("business_domain"),
                current_revision_id: r.get("current_revision_id"),
                pending_revision_id: r.get("pending_revision_id"),
                pending_source_revision: r.get("pending_source_revision"),
                pending_parse_status: r.get("pending_parse_status"),
                page_count: r.get("page_count"),
                chunk_count: r.get("chunk_count"),
                parse_status: r.get("parse_status"),
                coverage: r.get("coverage"),
                updated_at: r.get("updated_at"),
            })
            .collect())
    }

    pub async fn logical_delete(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<bool, StoreError> {
        let res = sqlx::query(
            "UPDATE corpus.document
                SET deleted_at = now()
              WHERE id = $1 AND deleted_at IS NULL",
        )
        .bind(document_id)
        .execute(&mut **tx)
        .await?;
        if res.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE corpus.chunk
                SET is_current = false, superseded_at = now()
              WHERE document_id = $1 AND is_current",
        )
        .bind(document_id)
        .execute(&mut **tx)
        .await?;
        Ok(true)
    }

    pub async fn insert_parse_run(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
        parser: &str,
        parser_version: &str,
    ) -> Result<Uuid, StoreError> {
        let row = sqlx::query(
            "INSERT INTO corpus.parse_run (revision_id, parser, parser_version, status, parse_epoch)
             SELECT id, $2, $3, 'PENDING', parse_epoch FROM corpus.document_revision WHERE id=$1
             RETURNING id",
        )
        .bind(revision_id)
        .bind(parser)
        .bind(parser_version)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("id"))
    }

    pub async fn latest_parse_run(
        &self,
        tx: &mut Tx<'_>,
        revision_id: Uuid,
    ) -> Result<Option<Uuid>, StoreError> {
        let row = sqlx::query(
            "SELECT id FROM corpus.parse_run
              WHERE revision_id = $1
              ORDER BY started_at DESC NULLS LAST
              LIMIT 1",
        )
        .bind(revision_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|r| r.get("id")))
    }

    pub async fn audit_refs(
        &self,
        tx: &mut Tx<'_>,
        document_id: Uuid,
    ) -> Result<Option<(String, Option<Uuid>)>, StoreError> {
        let row =
            sqlx::query("SELECT title, current_revision_id FROM corpus.document WHERE id = $1")
                .bind(document_id)
                .fetch_optional(&mut **tx)
                .await?;
        Ok(row.map(|r| (r.get("title"), r.get("current_revision_id"))))
    }
}

fn document_row(row: &sqlx::postgres::PgRow) -> DocumentRow {
    DocumentRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        doc_type: row.get("doc_type"),
        title: row.get("title"),
        business_domain: row.get("business_domain"),
        acl_groups: row.get("acl_groups"),
        current_revision_id: row.get("current_revision_id"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    }
}

fn revision_row(row: &sqlx::postgres::PgRow) -> RevisionRow {
    RevisionRow {
        id: row.get("id"),
        document_id: row.get("document_id"),
        source_revision: row.get("source_revision"),
        content_hash: row.get("content_hash"),
        object_key: row.get("object_key"),
        file_size: row.get("file_size"),
        mime_type: row.get("mime_type"),
        status: row.get("status"),
        parser: row.get("parser"),
        parser_version: row.get("parser_version"),
        acquired_at: row.get("acquired_at"),
        parsed_at: row.get("parsed_at"),
        page_count: row.get("page_count"),
        chunk_count: row.get("chunk_count"),
        parse_status: row.get("parse_status"),
        coverage: row.get("coverage"),
    }
}

// 公開のロック順: ジョブ (必要時) → プロジェクトの索引 → 文書。
// モデル切替と公開を直列化する。異なるプロジェクトは互いに待たない。
impl Store {
    pub async fn lock_index_publication(
        &self,
        tx: &mut Tx<'_>,
        project: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1::uuid::text, 42107))")
            .bind(project)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn lock_document(&self, tx: &mut Tx<'_>, document: Uuid) -> Result<bool, StoreError> {
        let row = sqlx::query(
            "SELECT id FROM corpus.document WHERE id=$1 AND deleted_at IS NULL FOR UPDATE",
        )
        .bind(document)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.is_some())
    }

    pub async fn own_parse_generation(
        &self,
        tx: &mut Tx<'_>,
        revision: Uuid,
        run: Uuid,
    ) -> Result<bool, StoreError> {
        let updated = sqlx::query(
            "UPDATE corpus.document_revision r SET active_parse_id=$2
             WHERE r.id=$1 AND r.status IN ('CURRENT','PENDING')
               AND EXISTS (SELECT 1 FROM corpus.parse_run p WHERE p.id=$2 AND p.revision_id=r.id
                           AND p.parse_epoch=r.parse_epoch)
               AND (active_parse_id IS NULL OR active_parse_id=$2)",
        )
        .bind(revision)
        .bind(run)
        .execute(&mut **tx)
        .await?;
        Ok(updated.rows_affected() == 1)
    }

    pub async fn is_current_parse_generation(
        &self,
        tx: &mut Tx<'_>,
        revision: Uuid,
        run: Uuid,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM corpus.document_revision
           WHERE id=$1 AND active_parse_id=$2 AND status IN ('CURRENT','PENDING'))",
        )
        .bind(revision)
        .bind(run)
        .fetch_one(&mut **tx)
        .await?)
    }

    pub async fn stage_parse_page(
        &self,
        tx: &mut Tx<'_>,
        project: Uuid,
        run: Uuid,
        page: i32,
        payload: &serde_json::Value,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.parse_stage (project_id,parse_run_id,page,payload)
                     VALUES ($1,$2,$3,$4)
                     ON CONFLICT (parse_run_id,page) DO UPDATE SET payload=EXCLUDED.payload",
        )
        .bind(project)
        .bind(run)
        .bind(page)
        .bind(payload)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn staged_parse_page(
        &self,
        tx: &mut Tx<'_>,
        run: Uuid,
        page: i32,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT payload FROM corpus.parse_stage WHERE parse_run_id=$1 AND page=$2",
        )
        .bind(run)
        .bind(page)
        .fetch_optional(&mut **tx)
        .await?)
    }

    pub async fn discard_parse_stage(
        &self,
        tx: &mut Tx<'_>,
        revision: Uuid,
        run: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query("DELETE FROM corpus.parse_stage WHERE parse_run_id=$1")
            .bind(run)
            .execute(&mut **tx)
            .await?;
        sqlx::query("UPDATE corpus.document_revision SET active_parse_id=NULL WHERE id=$1 AND active_parse_id=$2")
            .bind(revision).bind(run).execute(&mut **tx).await?;
        Ok(())
    }

    // 同一版の再解析でチャンク・ノード・根拠の消失や別位置への付替えが
    // 生じる場合は、確認済みのリンクを削除せず、公開を止める。
    pub async fn preserves_parse_identity(
        &self,
        tx: &mut Tx<'_>,
        revision: Uuid,
        run: Uuid,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "WITH stage AS MATERIALIZED (
                SELECT payload FROM corpus.parse_stage WHERE parse_run_id=$2
             ), chunks AS (
                SELECT (x->>'id')::uuid id, x->'locator' locator, x->>'text' body
                FROM stage, jsonb_array_elements(payload->'chunks') x
             ), nodes AS (
                SELECT (x->>'id')::uuid id FROM stage, jsonb_array_elements(payload->'nodes') x
             ), evidence AS (
                SELECT (x->>'id')::uuid id, x->'locator' locator,
                       (x->>'chunk_id')::uuid chunk_id, x->>'quote' quote,
                       x->>'source_type' source_type, x->'quote_hash' quote_hash
                FROM stage, jsonb_array_elements(payload->'evidence') x
             )
             SELECT NOT EXISTS (
                 SELECT 1 FROM corpus.chunk c LEFT JOIN chunks s ON c.id=s.id
                 WHERE c.revision_id=$1 AND (s.id IS NULL OR c.locator<>s.locator OR c.text<>s.body)
             ) AND NOT EXISTS (
                 SELECT 1 FROM corpus.doc_node n LEFT JOIN nodes s ON s.id=n.id
                 WHERE n.revision_id=$1 AND s.id IS NULL
             ) AND NOT EXISTS (
                 SELECT 1 FROM corpus.evidence e LEFT JOIN evidence s ON s.id=e.id
                 WHERE e.revision_id=$1 AND e.chunk_id IS NOT NULL AND (
                     s.id IS NULL OR e.locator IS DISTINCT FROM s.locator
                     OR e.chunk_id IS DISTINCT FROM s.chunk_id OR e.quote IS DISTINCT FROM s.quote
                     OR e.source_type IS DISTINCT FROM s.source_type
                     OR s.quote_hash IS DISTINCT FROM to_jsonb(ARRAY(
                        SELECT get_byte(e.quote_hash,i) FROM generate_series(0,octet_length(e.quote_hash)-1) i ORDER BY i
                     )))
             )")
            .bind(revision).bind(run).fetch_one(&mut **tx).await?)
    }
}

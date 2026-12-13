//! Immutable decisions for a project-scoped import. All methods share the caller's
//! claimed transaction; no independent commit is permitted at a row boundary.
use crate::{Store, StoreError, Tx};
use serde_json::Value;
use uuid::Uuid;

pub struct ImportResult {
    pub status: &'static str,
    pub document: Option<Uuid>,
    pub revision: Option<Uuid>,
    pub child: Option<Uuid>,
    pub error: Option<Value>,
}

impl Store {
    pub async fn source_document(
        &self,
        tx: &mut Tx<'_>,
        source: &str,
    ) -> Result<Option<Uuid>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT document_id FROM corpus.import_source
            WHERE project_id=core.current_project() AND source_id=$1",
        )
        .bind(source)
        .fetch_optional(&mut **tx)
        .await?)
    }

    pub async fn bind_import_source(
        &self,
        tx: &mut Tx<'_>,
        source: &str,
        document: Uuid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.import_source(project_id,source_id,document_id)
            VALUES (core.current_project(),$1,$2)",
        )
        .bind(source)
        .bind(document)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    /// Called under the source (batch) or document (interactive revision) lock.
    /// Treat any inconsistent legacy mapping as a conflict, not "last write wins".
    pub async fn source_revision_conflicts(
        &self,
        tx: &mut Tx<'_>,
        document: Option<Uuid>,
        source: Option<&str>,
        label: &str,
        hash: &[u8],
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM corpus.document_revision
                 WHERE document_id=$1 AND source_revision=$3 AND content_hash<>$4
                 UNION ALL
                 SELECT 1 FROM corpus.import_revision_alias a
                 WHERE a.project_id=core.current_project()
                   AND a.source_id=COALESCE($2, (SELECT source_id FROM corpus.import_source
                       WHERE project_id=core.current_project() AND document_id=$1))
                   AND a.source_revision=$3 AND a.content_hash<>$4
            )",
        )
        .bind(document)
        .bind(source)
        .bind(label)
        .bind(hash)
        .fetch_one(&mut **tx)
        .await?)
    }

    /// SKIP may omit a second physical version, but never its source identity.
    pub async fn record_revision_alias(
        &self,
        tx: &mut Tx<'_>,
        document: Uuid,
        source: &str,
        label: &str,
        hash: &[u8],
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.import_revision_alias
             (project_id, document_id, source_id, source_revision, content_hash)
             VALUES (core.current_project(),$1,$2,$3,$4)
             ON CONFLICT (project_id,source_id,source_revision) DO NOTHING",
        )
        .bind(document)
        .bind(source)
        .bind(label)
        .bind(hash)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn record_import_line(
        &self,
        tx: &mut Tx<'_>,
        job: Uuid,
        line: i32,
        result: &ImportResult,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO corpus.import_line
            (project_id,job_id,line,status,document_id,revision_id,child_job_id,error)
            VALUES (core.current_project(),$1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(job)
        .bind(line)
        .bind(result.status)
        .bind(result.document)
        .bind(result.revision)
        .bind(result.child)
        .bind(&result.error)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn import_errors(
        &self,
        tx: &mut Tx<'_>,
        job: Uuid,
    ) -> Result<Vec<Value>, StoreError> {
        Ok(sqlx::query_scalar("SELECT error FROM corpus.import_line
            WHERE project_id=core.current_project() AND job_id=$1 AND error IS NOT NULL ORDER BY line")
            .bind(job).fetch_all(&mut **tx).await?)
    }
}

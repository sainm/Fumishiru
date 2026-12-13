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

    pub async fn known_source_revision(
        &self,
        tx: &mut Tx<'_>,
        document: Uuid,
        source_revision: &str,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(sqlx::query_scalar(
            "SELECT content_hash FROM corpus.document_revision
            WHERE document_id=$1 AND source_revision=$2 ORDER BY acquired_at DESC LIMIT 1",
        )
        .bind(document)
        .bind(source_revision)
        .fetch_optional(&mut **tx)
        .await?)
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

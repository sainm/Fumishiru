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
    /// Serialize owner revocation with this exceptional maintenance operation.
    pub async fn lock_rebind_owner(&self, tx: &mut Tx<'_>, user: Uuid) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar::<_, bool>(
            "SELECT true FROM core.app_user u JOIN core.project_member m ON m.user_id=u.id
             WHERE u.id=$1 AND u.is_active AND u.scim_deleted_at IS NULL
               AND m.project_id=core.current_project() AND m.role='OWNER'
             FOR SHARE OF u,m",
        )
        .bind(user)
        .fetch_optional(&mut **tx)
        .await?
        .is_some())
    }

    /// Caller holds the same source and live document locks as registration.
    /// Keep historical aliases even when the old document is no longer searchable.
    pub async fn rebind_deleted_source(
        &self,
        tx: &mut Tx<'_>,
        source: &str,
        prior: Uuid,
        target: Uuid,
    ) -> Result<bool, StoreError> {
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS (
               SELECT 1 FROM corpus.import_source s JOIN corpus.document old
                 ON old.project_id=s.project_id AND old.id=s.document_id AND old.deleted_at IS NOT NULL
               WHERE s.project_id=core.current_project() AND s.source_id=$1 AND s.document_id=$2
                 AND NOT EXISTS (SELECT 1 FROM corpus.import_source other
                                 WHERE other.project_id=s.project_id AND other.document_id=$3)
             ) AND NOT EXISTS (
               SELECT 1 FROM (
                  SELECT source_revision,content_hash FROM corpus.document_revision
                    WHERE document_id IN ($2,$3) AND NULLIF(btrim(source_revision),'') IS NOT NULL
                  UNION ALL
                  SELECT source_revision,content_hash FROM corpus.import_revision_alias
                    WHERE project_id=core.current_project() AND source_id=$1
               ) labels GROUP BY source_revision HAVING count(DISTINCT content_hash)>1
             )"
        ).bind(source).bind(prior).bind(target).fetch_one(&mut **tx).await?;
        if !eligible {
            return Ok(false);
        }
        sqlx::query(
            "INSERT INTO corpus.import_revision_alias(project_id,document_id,source_id,source_revision,content_hash)
             SELECT core.current_project(),$2,$1,source_revision,content_hash
             FROM corpus.document_revision WHERE document_id=$2 AND NULLIF(btrim(source_revision),'') IS NOT NULL
             ON CONFLICT (project_id,source_id,source_revision) DO NOTHING"
        ).bind(source).bind(prior).execute(&mut **tx).await?;
        let changed = sqlx::query(
            "UPDATE corpus.import_source SET document_id=$3
             WHERE project_id=core.current_project() AND source_id=$1 AND document_id=$2",
        )
        .bind(source)
        .bind(prior)
        .bind(target)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE corpus.document SET updated_at=GREATEST(updated_at,statement_timestamp())
                     WHERE id=$1 AND project_id=core.current_project() AND deleted_at IS NULL",
        )
        .bind(target)
        .execute(&mut **tx)
        .await?;
        Ok(changed.rows_affected() == 1)
    }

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

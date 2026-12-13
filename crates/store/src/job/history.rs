//! Receipts expose identifiers and progress, never request payloads or storage keys.
use super::*;

impl Store {
    pub async fn registration_receipt(
        &self,
        tx: &mut Tx<'_>,
        key: &str,
    ) -> Result<Option<(Vec<u8>, Value)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT r.request_digest,r.response FROM corpus.ingest_receipt r
           JOIN corpus.document d ON d.id=r.document_id AND d.project_id=r.project_id
           WHERE r.project_id=core.current_project() AND r.upload_key=$1 AND d.deleted_at IS NULL",
        )
        .bind(key)
        .fetch_optional(&mut **tx)
        .await?)
    }

    pub async fn save_registration_receipt(
        &self,
        tx: &mut Tx<'_>,
        key: &str,
        digest: &[u8],
        document: Uuid,
        job: Uuid,
        response: Value,
    ) -> Result<(), StoreError> {
        sqlx::query("INSERT INTO corpus.ingest_receipt(project_id,upload_key,request_digest,document_id,job_id,response)
            VALUES (core.current_project(),$1,$2,$3,$4,$5)")
            .bind(key).bind(digest).bind(document).bind(job).bind(response).execute(&mut **tx).await?;
        Ok(())
    }
}

pub struct HistoryRow {
    pub job: JobRow,
    pub title: Option<String>,
    pub retryable: bool,
    pub retry_job_id: Option<Uuid>,
}

pub struct ImportLineRow {
    pub line: i32,
    pub status: String,
    pub document_id: Option<Uuid>,
    pub revision_id: Option<Uuid>,
    pub child_job_id: Option<Uuid>,
    pub child_status: Option<String>,
    pub error: Option<Value>,
    pub retry_job_id: Option<Uuid>,
    pub effective_job_id: Option<Uuid>,
    pub effective_status: Option<String>,
    pub effective_error: Option<Value>,
    pub attempt_count: i32,
    pub coverage: Option<Value>,
    pub retryable: bool,
}

impl Store {
    pub async fn job_history(
        &self,
        tx: &mut Tx<'_>,
        cursor: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<HistoryRow>, StoreError> {
        let rows=sqlx::query(
            "WITH page AS MATERIALIZED (
                SELECT j.id,j.project_id,j.kind,j.status,j.input,j.progress,j.attempt,j.max_attempts,
                       CASE WHEN jsonb_typeof(j.error)='array' AND j.error->10 IS NOT NULL
                            THEN (SELECT jsonb_agg(v) FROM (SELECT value AS v FROM jsonb_array_elements(j.error) LIMIT 10) AS sample)
                            ELSE j.error END AS error,j.created_at,j.started_at,j.finished_at
                FROM core.job j
                WHERE j.project_id=core.current_project() AND j.kind=ANY($1::text[])
                AND ($2::uuid IS NULL OR (j.created_at,j.id)<(SELECT created_at,id FROM core.job WHERE id=$2 AND project_id=core.current_project() AND kind=ANY($1::text[])))
                ORDER BY j.created_at DESC,j.id DESC LIMIT $3
             )
             SELECT j.*,d.title,retry.id AS retry_job_id,
                COALESCE(d.id IS NOT NULL AND r.status IN ('CURRENT','PENDING') AND pr.parse_epoch=r.parse_epoch,false) AS retryable
             FROM page j
             LEFT JOIN corpus.document d ON d.project_id=j.project_id AND d.deleted_at IS NULL AND
                d.id=CASE WHEN (j.input->>'document_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (j.input->>'document_id')::uuid END
             LEFT JOIN corpus.document_revision r ON r.document_id=d.id AND
                r.id=CASE WHEN (j.input->>'revision_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (j.input->>'revision_id')::uuid END
             LEFT JOIN corpus.parse_run pr ON pr.revision_id=r.id AND
                pr.id=CASE WHEN (j.input->>'parse_run_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (j.input->>'parse_run_id')::uuid END
             LEFT JOIN core.job retry ON retry.project_id=j.project_id AND retry.idempotency_key='retry:'||j.id::text
                AND retry.kind='DOCUMENT_PARSE' AND retry.input->>'revision_id'=j.input->>'revision_id'
                AND retry.input->>'document_id'=j.input->>'document_id'
             ORDER BY j.created_at DESC,j.id DESC"
        ).bind(KNOWLEDGE_JOBS).bind(cursor).bind(limit).fetch_all(&mut **tx).await?;
        Ok(rows
            .iter()
            .map(|r| HistoryRow {
                job: job_row(r),
                title: r.get("title"),
                retryable: r.get("retryable"),
                retry_job_id: r.get("retry_job_id"),
            })
            .collect())
    }

    pub async fn import_lines(
        &self,
        tx: &mut Tx<'_>,
        job: Uuid,
        after: i32,
        limit: i64,
    ) -> Result<Vec<ImportLineRow>, StoreError> {
        let rows=sqlx::query(
            "WITH RECURSIVE page AS MATERIALIZED (
                SELECT line,status,project_id,document_id,revision_id,child_job_id,error
                FROM corpus.import_line WHERE project_id=core.current_project()
                    AND job_id=$1 AND line>$2 ORDER BY line LIMIT $3
             ), chain(line,project_id,document_id,revision_id,job_id,first_retry,attempt_count) AS (
                SELECT l.line,l.project_id,l.document_id,l.revision_id,j.id,NULL::uuid,1
                FROM page l JOIN core.job j ON j.project_id=l.project_id AND j.id=l.child_job_id
                    AND j.kind='DOCUMENT_PARSE'
                UNION ALL
                SELECT c.line,c.project_id,c.document_id,c.revision_id,j.id,
                       COALESCE(c.first_retry,j.id),c.attempt_count+1
                FROM chain c JOIN core.job j ON j.project_id=c.project_id AND j.kind='DOCUMENT_PARSE'
                    AND j.idempotency_key='retry:'||c.job_id::text
                    AND j.input->>'document_id'=c.document_id::text
                    AND j.input->>'revision_id'=c.revision_id::text
             ) CYCLE job_id SET repeated USING visited,
             last_attempt AS (
                SELECT DISTINCT ON (line) line,job_id,first_retry,attempt_count
                FROM chain WHERE NOT repeated ORDER BY line,attempt_count DESC
             )
             SELECT l.line,l.status,l.document_id,l.revision_id,l.child_job_id,j.status AS child_status,
                    COALESCE(l.error,CASE WHEN jsonb_typeof(j.error)='array' THEN j.error->0 ELSE j.error END) AS error,
                    a.first_retry AS retry_job_id,cur.id AS effective_job_id,cur.status AS effective_status,
                    CASE WHEN jsonb_typeof(cur.error)='array' THEN cur.error->0 ELSE cur.error END AS effective_error,
                    COALESCE(a.attempt_count,0) AS attempt_count,cur.progress->'coverage' AS coverage,
                    COALESCE(r.status IN ('CURRENT','PENDING') AND pr.parse_epoch=r.parse_epoch,false) AS retryable
             FROM page l
             LEFT JOIN last_attempt a ON a.line=l.line
             LEFT JOIN core.job j ON j.project_id=l.project_id AND j.id=l.child_job_id AND j.kind='DOCUMENT_PARSE'
             LEFT JOIN core.job cur ON cur.project_id=l.project_id AND cur.id=a.job_id
             LEFT JOIN corpus.document d ON d.id=l.document_id AND d.project_id=l.project_id AND d.deleted_at IS NULL
             LEFT JOIN corpus.document_revision r ON r.document_id=d.id AND r.id=l.revision_id
             LEFT JOIN corpus.parse_run pr ON pr.revision_id=r.id AND
                 pr.id=CASE WHEN (cur.input->>'parse_run_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (cur.input->>'parse_run_id')::uuid END
             ORDER BY l.line"
        ).bind(job).bind(after).bind(limit).fetch_all(&mut **tx).await?;
        Ok(rows
            .iter()
            .map(|r| ImportLineRow {
                line: r.get("line"),
                status: r.get("status"),
                document_id: r.get("document_id"),
                revision_id: r.get("revision_id"),
                child_job_id: r.get("child_job_id"),
                child_status: r.get("child_status"),
                error: r.get("error"),
                retry_job_id: r.get("retry_job_id"),
                effective_job_id: r.get("effective_job_id"),
                effective_status: r.get("effective_status"),
                effective_error: r.get("effective_error"),
                attempt_count: r.get("attempt_count"),
                coverage: r.get("coverage"),
                retryable: r.get("retryable"),
            })
            .collect())
    }

    pub async fn retryable_run(
        &self,
        tx: &mut Tx<'_>,
        run: Uuid,
        revision: Uuid,
    ) -> Result<bool, StoreError> {
        Ok(sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM corpus.parse_run pr JOIN corpus.document_revision r ON r.id=pr.revision_id
            WHERE pr.id=$1 AND r.id=$2 AND pr.parse_epoch=r.parse_epoch AND r.status IN ('CURRENT','PENDING'))")
            .bind(run).bind(revision).fetch_one(&mut **tx).await?)
    }
}

impl Store {
    pub async fn active_graph_rebuild(
        &self,
        tx: &mut Tx<'_>,
    ) -> Result<Option<(Uuid, String)>, StoreError> {
        Ok(sqlx::query_as(
            "SELECT id,status FROM core.job WHERE project_id=core.current_project()
          AND kind='GRAPH_REBUILD' AND status IN ('QUEUED','PENDING','RUNNING')
          ORDER BY created_at DESC LIMIT 1",
        )
        .fetch_optional(&mut **tx)
        .await?)
    }
}

impl Store {
    pub async fn pin_import_batch(
        &self,
        tx: &mut Tx<'_>,
        claim: JobClaim,
        batch: &str,
    ) -> Result<(), StoreError> {
        let updated=sqlx::query(
            "UPDATE core.job SET input=(input-'preflight_key')||jsonb_build_object('batch',$3::text)
             WHERE id=$1 AND attempt=$2 AND kind='BULK_IMPORT' AND project_id=core.current_project()
               AND status='RUNNING' AND cancel_requested_at IS NULL AND input ? 'preflight_key'"
        ).bind(claim.id).bind(claim.attempt).bind(batch).execute(&mut **tx).await?;
        if updated.rows_affected() != 1 {
            return Err(claim.lost());
        }
        Ok(())
    }
}

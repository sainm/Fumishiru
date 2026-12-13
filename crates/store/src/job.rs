pub mod bulk;
pub mod history;

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::pool::{Store, StoreError, Tx};

// Existing installations can contain jobs from retired modules. Keep their data
// intact, but do not expose them, dispatch them or requeue their stale attempts.
const KNOWLEDGE_JOBS: &[&str] = &[
    "DOCUMENT_PARSE",
    "BULK_IMPORT",
    "INDEX_BUILD",
    "GRAPH_REBUILD",
];

/// Direct document requests must not queue behind a bulk import or its children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobLane {
    Interactive,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelOutcome {
    Immediate,
    Flagged,
    AlreadyCancelled,
}

#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub kind: String,
    pub status: String,
    pub input: Value,
    pub progress: Value,
    pub attempt: i16,
    pub max_attempts: i16,
    pub error: Option<Value>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// A monotonically increasing attempt is a fencing token for one job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobClaim {
    pub id: Uuid,
    pub attempt: i16,
}

impl JobRow {
    pub fn claim(&self) -> JobClaim {
        JobClaim {
            id: self.id,
            attempt: self.attempt,
        }
    }
}

impl JobClaim {
    fn lost(self) -> StoreError {
        StoreError::JobClaimLost {
            job_id: self.id,
            attempt: self.attempt,
        }
    }
}

#[derive(Debug, Clone)]
pub struct NewJob {
    pub project_id: Uuid,
    pub kind: String,
    pub idempotency_key: String,
    pub input: Value,
}

#[derive(Debug, Clone)]
pub struct EnqueuedJob {
    pub job: JobRow,
    pub created: bool,
}

#[derive(Debug, Clone)]
pub struct JobEvent {
    pub id: i64,
    pub event: String,
    pub data: Value,
}

pub struct JobCompletion<'a> {
    pub status: &'a str,
    pub error: Option<&'a Value>,
    pub progress: &'a Value,
    pub event: &'a str,
    pub event_data: &'a Value,
}

impl Store {
    pub async fn enqueue_job(
        &self,
        tx: &mut Tx<'_>,
        job: &NewJob,
    ) -> Result<EnqueuedJob, StoreError> {
        if !KNOWLEDGE_JOBS.contains(&job.kind.as_str()) {
            return Err(sqlx::Error::Protocol("unsupported job kind".into()).into());
        }
        let inserted = sqlx::query(
            "INSERT INTO core.job (project_id, kind, idempotency_key, input, status)
             VALUES ($1, $2, $3, $4, 'QUEUED')
             ON CONFLICT (project_id, idempotency_key) DO NOTHING
             RETURNING id, project_id, kind, status, input, progress, attempt, max_attempts,
                       error, created_at, started_at, finished_at",
        )
        .bind(job.project_id)
        .bind(&job.kind)
        .bind(&job.idempotency_key)
        .bind(&job.input)
        .fetch_optional(&mut **tx)
        .await?;

        if let Some(row) = inserted {
            let created = job_row(&row);
            sqlx::query(
                "INSERT INTO core.job_event (job_id, event, data)
                 VALUES ($1, 'queued', jsonb_build_object('status', 'QUEUED'))",
            )
            .bind(created.id)
            .execute(&mut **tx)
            .await?;
            return Ok(EnqueuedJob {
                job: created,
                created: true,
            });
        }

        let row = sqlx::query(
            "SELECT id, project_id, kind, status, input, progress, attempt, max_attempts,
                    error, created_at, started_at, finished_at
               FROM core.job
              WHERE project_id = $1 AND idempotency_key = $2 AND kind = $3",
        )
        .bind(job.project_id)
        .bind(&job.idempotency_key)
        .bind(&job.kind)
        .fetch_one(&mut **tx)
        .await?;
        Ok(EnqueuedJob {
            job: job_row(&row),
            created: false,
        })
    }

    pub async fn lock_import_key(
        &self,
        tx: &mut Tx<'_>,
        project: Uuid,
        key: &str,
    ) -> Result<(), StoreError> {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("ingest:{project}:{key}"))
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    pub async fn find_job_by_idempotency(
        &self,
        tx: &mut Tx<'_>,
        project_id: Uuid,
        idempotency_key: &str,
    ) -> Result<Option<JobRow>, StoreError> {
        let row = sqlx::query(
            "SELECT id, project_id, kind, status, input, progress, attempt, max_attempts,
                    error, created_at, started_at, finished_at
               FROM core.job
              WHERE project_id = $1 AND idempotency_key = $2 AND kind = ANY($3::text[])",
        )
        .bind(project_id)
        .bind(idempotency_key)
        .bind(KNOWLEDGE_JOBS)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(job_row))
    }

    pub async fn find_job(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
    ) -> Result<Option<JobRow>, StoreError> {
        let row = sqlx::query(
            "SELECT id, project_id, kind, status, input, progress, attempt, max_attempts,
                    error, created_at, started_at, finished_at
               FROM core.job
              WHERE id = $1 AND kind = ANY($2::text[])",
        )
        .bind(job_id)
        .bind(KNOWLEDGE_JOBS)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.as_ref().map(job_row))
    }

    /// 心拍が途切れた `RUNNING` を回収する。
    ///
    /// 試行回数が残っていれば `QUEUED` に戻して再実行し、使い切っていれば
    /// **`FAILED` で止める**。止めないと、プロセスごと落とす job が
    /// 永久に再キューされ続ける（poison pill）。
    pub async fn requeue_stalled(
        &self,
        tx: &mut Tx<'_>,
        stale_seconds: i64,
    ) -> Result<(u64, Vec<JobRow>), StoreError> {
        // 回収は**静かに状態を書き換えない**。`core.job_event` に残す。
        // これが無いと /jobs/{id}/events は「RUNNING で始まって終わる」だけで、
        // なぜ FAILED になったのか・なぜ再キューされたのかが後から追えない。
        let terminal = sqlx::query(
            "WITH terminal AS (
                UPDATE core.job
                   SET status = CASE WHEN cancel_requested_at IS NOT NULL
                                     THEN 'CANCELLED' ELSE 'FAILED' END,
                       finished_at = now(),
                       progress = progress || jsonb_build_object('phase',
                           CASE WHEN cancel_requested_at IS NOT NULL THEN 'CANCELLED'
                                ELSE 'FAILED' END),
                       locked_by = NULL,
                       heartbeat_at = NULL,
                       error = CASE WHEN cancel_requested_at IS NOT NULL
                           THEN jsonb_build_array(jsonb_build_object(
                               'code', 'JOB_CANCELLED', 'message', 'cancelled by user'))
                           ELSE jsonb_build_object(
                               'code', 'WORKER_HEARTBEAT_LOST',
                               'detail', 'worker stopped heartbeating and attempts are exhausted')
                           END
                 WHERE status = 'RUNNING' AND kind = ANY($2::text[])
                   AND (cancel_requested_at IS NOT NULL OR attempt >= max_attempts)
                   AND COALESCE(heartbeat_at, started_at, created_at)
                       < now() - make_interval(secs => $1)
              RETURNING id, project_id, kind, status, input, progress, attempt, max_attempts,
                        error, created_at, started_at, finished_at
             ), events AS (
                INSERT INTO core.job_event (job_id, event, data)
                SELECT id, 'error', jsonb_build_object(
                    'status', status,
                    'code', CASE WHEN status = 'CANCELLED' THEN 'JOB_CANCELLED'
                                 ELSE 'WORKER_HEARTBEAT_LOST' END,
                    'reason', CASE WHEN status = 'CANCELLED' THEN 'cancel_requested'
                                   ELSE 'stalled_heartbeat' END,
                    'attempt', attempt,
                    'max_attempts', max_attempts
                ) FROM terminal
             )
             SELECT * FROM terminal",
        )
        .bind(stale_seconds as f64)
        .bind(KNOWLEDGE_JOBS)
        .fetch_all(&mut **tx)
        .await?;

        let requeued: i64 = sqlx::query(
            "WITH requeued AS (
                UPDATE core.job
                   SET status = 'QUEUED', locked_by = NULL, heartbeat_at = NULL
                 WHERE status = 'RUNNING' AND kind = ANY($2::text[])
                   AND attempt < max_attempts
                   AND COALESCE(heartbeat_at, started_at, created_at)
                       < now() - make_interval(secs => $1)
              RETURNING id, attempt, kind
             ), events AS (
                INSERT INTO core.job_event (job_id, event, data)
                SELECT id, 'progress', jsonb_build_object(
                    'status', 'QUEUED',
                    'phase', 'RECOVERED',
                    'reason', 'stalled_heartbeat',
                    'attempt', attempt,
                    'kind', kind
                ) FROM requeued
              RETURNING job_id
             )
             SELECT count(*) AS n FROM events",
        )
        .bind(stale_seconds as f64)
        .bind(KNOWLEDGE_JOBS)
        .fetch_one(&mut **tx)
        .await?
        .get("n");

        Ok((requeued as u64, terminal.iter().map(job_row).collect()))
    }

    pub async fn claim_job(
        &self,
        tx: &mut Tx<'_>,
        worker_id: &str,
    ) -> Result<Option<JobRow>, StoreError> {
        self.claim_job_in_lane(tx, worker_id, None).await
    }

    pub async fn claim_job_in_lane(
        &self,
        tx: &mut Tx<'_>,
        worker_id: &str,
        lane: Option<JobLane>,
    ) -> Result<Option<JobRow>, StoreError> {
        let row = sqlx::query(
            "UPDATE core.job
                SET status = 'RUNNING',
                    started_at = COALESCE(started_at, now()),
                    heartbeat_at = now(),
                    locked_by = $1,
                    attempt = attempt + 1
              WHERE id = (
                SELECT id FROM core.job
                 WHERE status IN ('PENDING', 'QUEUED') AND kind = ANY($2::text[])
                   AND ($3::boolean IS NULL OR
                        $3 = (kind='DOCUMENT_PARSE' AND NOT (input ? 'parent_job')))
                 ORDER BY priority DESC, created_at, id
                 LIMIT 1
                 FOR UPDATE SKIP LOCKED
              )
              RETURNING id, project_id, kind, status, input, progress, attempt, max_attempts,
                        error, created_at, started_at, finished_at",
        )
        .bind(worker_id)
        .bind(KNOWLEDGE_JOBS)
        .bind(lane.map(|lane| lane == JobLane::Interactive))
        .fetch_optional(&mut **tx)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let job = job_row(&row);
        sqlx::query(
            "INSERT INTO core.job_event (job_id, event, data)
             VALUES ($1, 'progress', jsonb_build_object('status', 'RUNNING', 'phase', 'START'))",
        )
        .bind(job.id)
        .execute(&mut **tx)
        .await?;
        Ok(Some(job))
    }

    /// Serialize domain writes against recovery and cancellation. A caller holding
    /// this lock can use the returned cancellation decision in the same transaction.
    pub async fn lock_job_claim(
        &self,
        tx: &mut Tx<'_>,
        claim: JobClaim,
    ) -> Result<bool, StoreError> {
        let row = sqlx::query(
            "SELECT cancel_requested_at IS NOT NULL AS cancelled FROM core.job
             WHERE id = $1 AND project_id = core.current_project()
               AND status = 'RUNNING' AND attempt = $2 AND locked_by IS NOT NULL AND kind = ANY($3::text[])
             FOR UPDATE",
        )
        .bind(claim.id)
        .bind(claim.attempt)
        .bind(KNOWLEDGE_JOBS)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| claim.lost())?;
        Ok(row.get("cancelled"))
    }

    pub async fn heartbeat(&self, tx: &mut Tx<'_>, claim: JobClaim) -> Result<(), StoreError> {
        let updated = sqlx::query(
            "UPDATE core.job SET heartbeat_at = clock_timestamp()
             WHERE id = $1 AND project_id = core.current_project()
               AND status = 'RUNNING' AND attempt = $2 AND locked_by IS NOT NULL AND kind = ANY($3::text[])",
        )
        .bind(claim.id)
        .bind(claim.attempt)
        .bind(KNOWLEDGE_JOBS)
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(claim.lost());
        }
        Ok(())
    }

    pub async fn update_progress(
        &self,
        tx: &mut Tx<'_>,
        claim: JobClaim,
        progress: &Value,
        event: &str,
    ) -> Result<i64, StoreError> {
        self.lock_job_claim(tx, claim).await?;
        sqlx::query(
            "UPDATE core.job SET progress = $2, heartbeat_at = clock_timestamp() WHERE id = $1",
        )
        .bind(claim.id)
        .bind(progress)
        .execute(&mut **tx)
        .await?;
        self.append_event(tx, claim.id, event, progress).await
    }

    pub async fn append_event(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
        event: &str,
        data: &Value,
    ) -> Result<i64, StoreError> {
        let row = sqlx::query(
            "INSERT INTO core.job_event (job_id, event, data)
             VALUES ($1, $2, $3)
             RETURNING id",
        )
        .bind(job_id)
        .bind(event)
        .bind(data)
        .fetch_one(&mut **tx)
        .await?;
        Ok(row.get("id"))
    }

    pub async fn request_job_cancel(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
    ) -> Result<Option<CancelOutcome>, StoreError> {
        let row = sqlx::query("SELECT core.request_job_cancel($1) AS outcome")
            .bind(job_id)
            .fetch_one(&mut **tx)
            .await?;
        let outcome: String = row.get("outcome");
        match outcome.as_str() {
            "IMMEDIATE" => {
                self.append_event(
                    tx,
                    job_id,
                    "error",
                    &json!({"status": "CANCELLED", "code": "JOB_CANCELLED", "reason": "cancel_requested"}),
                )
                .await?;
                Ok(Some(CancelOutcome::Immediate))
            }
            "FLAGGED" => {
                self.append_event(
                    tx,
                    job_id,
                    "progress",
                    &json!({"phase": "CANCELLING", "reason": "cancel_requested"}),
                )
                .await?;
                Ok(Some(CancelOutcome::Flagged))
            }
            "ALREADY_CANCELLED" => Ok(Some(CancelOutcome::AlreadyCancelled)),
            _ => Ok(None),
        }
    }

    pub async fn job_cancel_requested(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
    ) -> Result<bool, StoreError> {
        let row = sqlx::query("SELECT status, cancel_requested_at FROM core.job WHERE id = $1")
            .bind(job_id)
            .fetch_optional(&mut **tx)
            .await?;
        Ok(row
            .map(|r| {
                r.get::<Option<DateTime<Utc>>, _>("cancel_requested_at")
                    .is_some()
                    || r.get::<String, _>("status") == "CANCELLED"
            })
            .unwrap_or(false))
    }

    pub async fn finish_job(
        &self,
        tx: &mut Tx<'_>,
        claim: JobClaim,
        completion: &JobCompletion<'_>,
    ) -> Result<i64, StoreError> {
        let job_id = claim.id;
        let cancelled = self.lock_job_claim(tx, claim).await? || completion.status == "CANCELLED";
        let cancel_error = json!([{"code": "JOB_CANCELLED", "message": "cancelled by user"}]);
        let cancel_data = json!({
            "status": "CANCELLED",
            "code": "JOB_CANCELLED",
            "progress": completion.progress,
        });
        let (status, error, event, event_data) = if cancelled {
            ("CANCELLED", Some(&cancel_error), "error", &cancel_data)
        } else {
            (
                completion.status,
                completion.error,
                completion.event,
                completion.event_data,
            )
        };
        sqlx::query(
            "UPDATE core.job
                SET status = $2, finished_at = now(), error = $3, progress = $4,
                    locked_by = NULL, heartbeat_at = NULL
              WHERE id = $1",
        )
        .bind(job_id)
        .bind(status)
        .bind(error)
        .bind(completion.progress)
        .execute(&mut **tx)
        .await?;
        self.append_event(tx, job_id, event, event_data).await
    }

    pub async fn events_since(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<JobEvent>, StoreError> {
        let rows = sqlx::query(
            "SELECT id, event, data
               FROM core.job_event
              WHERE job_id = $1 AND id > $2
              ORDER BY id
              LIMIT $3",
        )
        .bind(job_id)
        .bind(after_id)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| JobEvent {
                id: r.get("id"),
                event: r.get("event"),
                data: r.get("data"),
            })
            .collect())
    }

    pub async fn last_event_id(&self, tx: &mut Tx<'_>, job_id: Uuid) -> Result<i64, StoreError> {
        let row =
            sqlx::query("SELECT COALESCE(max(id), 0) AS id FROM core.job_event WHERE job_id = $1")
                .bind(job_id)
                .fetch_one(&mut **tx)
                .await?;
        Ok(row.get("id"))
    }

    pub async fn put_checkpoint(
        &self,
        tx: &mut Tx<'_>,
        claim: JobClaim,
        seq: i32,
        cursor: &Value,
    ) -> Result<(), StoreError> {
        self.lock_job_claim(tx, claim).await?;
        sqlx::query(
            "INSERT INTO core.job_checkpoint (job_id, seq, cursor)
             VALUES ($1, $2, $3)
             ON CONFLICT (job_id, seq) DO UPDATE SET cursor = EXCLUDED.cursor",
        )
        .bind(claim.id)
        .bind(seq)
        .bind(cursor)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub async fn last_checkpoint(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
    ) -> Result<Option<(i32, Value)>, StoreError> {
        let row = sqlx::query(
            "SELECT seq, cursor FROM core.job_checkpoint
              WHERE job_id = $1
              ORDER BY seq DESC
              LIMIT 1",
        )
        .bind(job_id)
        .fetch_optional(&mut **tx)
        .await?;
        Ok(row.map(|r| (r.get("seq"), r.get("cursor"))))
    }

    pub async fn job_project(
        &self,
        tx: &mut Tx<'_>,
        job_id: Uuid,
    ) -> Result<Option<Uuid>, StoreError> {
        let row = sqlx::query("SELECT project_id FROM core.job WHERE id = $1")
            .bind(job_id)
            .fetch_optional(&mut **tx)
            .await?;
        Ok(row.map(|r| r.get("project_id")))
    }
}

fn job_row(row: &sqlx::postgres::PgRow) -> JobRow {
    JobRow {
        id: row.get("id"),
        project_id: row.get("project_id"),
        kind: row.get("kind"),
        status: row.get("status"),
        input: row.get("input"),
        progress: row.get("progress"),
        attempt: row.get("attempt"),
        max_attempts: row.get("max_attempts"),
        error: row.get("error"),
        created_at: row.get("created_at"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
    }
}

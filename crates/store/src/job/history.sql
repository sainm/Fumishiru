-- One MVCC snapshot for the badge, the selected page and its batch totals.
-- Restrict before paginating. Do not count a superseded, deleted or retried
-- edition, but retain each original receipt on the unfiltered history.
WITH RECURSIVE scope AS NOT MATERIALIZED (
    SELECT j.* FROM core.job j
    WHERE j.project_id = core.current_project() AND j.kind = ANY($1::text[])
      AND ($5::uuid IS NULL OR (j.kind='DOCUMENT_PARSE' AND j.input->>'revision_id'=$5::uuid::text))
), attention AS NOT MATERIALIZED (
    SELECT j.* FROM scope j
    WHERE j.status IN ('FAILED','TIMEOUT','SUCCEEDED_WITH_ERRORS')
       OR j.progress #>> '{coverage,needs_review}'='true'
), issues AS MATERIALIZED (
    SELECT id FROM attention WHERE kind <> 'DOCUMENT_PARSE'
    UNION ALL
    SELECT j.id FROM attention j
      JOIN corpus.document d ON d.project_id=j.project_id AND d.deleted_at IS NULL
           AND d.id=CASE WHEN (j.input->>'document_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                    THEN (j.input->>'document_id')::uuid END
      JOIN corpus.document_revision r ON r.document_id=d.id AND r.status IN ('CURRENT','PENDING')
           AND r.id=CASE WHEN (j.input->>'revision_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                    THEN (j.input->>'revision_id')::uuid END
      JOIN corpus.parse_run pr ON pr.revision_id=r.id AND pr.parse_epoch=r.parse_epoch
           AND pr.id=CASE WHEN (j.input->>'parse_run_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$'
                    THEN (j.input->>'parse_run_id')::uuid END
     WHERE j.kind='DOCUMENT_PARSE'
       AND NOT EXISTS (
           SELECT 1 FROM scope newer
            WHERE newer.kind='DOCUMENT_PARSE'
              AND newer.input->>'document_id'=j.input->>'document_id'
              AND newer.input->>'revision_id'=j.input->>'revision_id'
              AND ((newer.created_at,newer.id)>(j.created_at,j.id)
                   OR newer.idempotency_key='retry:'||j.id::text)
       )
), page AS MATERIALIZED (
    SELECT j.id,j.project_id,j.kind,j.status,j.input,j.progress,j.attempt,j.max_attempts,
           CASE WHEN jsonb_typeof(j.error)='array' AND j.error->10 IS NOT NULL
                THEN (SELECT jsonb_agg(v) FROM (SELECT value AS v FROM jsonb_array_elements(j.error) LIMIT 10) AS sample)
                ELSE j.error END AS error,j.created_at,j.started_at,j.finished_at,
           issues.id IS NOT NULL AS unresolved
      FROM scope j LEFT JOIN issues ON issues.id=j.id
     WHERE (NOT $4::boolean OR issues.id IS NOT NULL)
       AND ($2::uuid IS NULL OR (j.created_at,j.id)<(SELECT created_at,id FROM scope WHERE id=$2))
     ORDER BY j.created_at DESC,j.id DESC LIMIT $3
), lines AS MATERIALIZED (
    SELECT l.job_id AS parent,l.line,l.project_id,l.status,l.child_job_id,l.document_id,l.revision_id
    FROM page p JOIN corpus.import_line l ON l.project_id=p.project_id AND l.job_id=p.id
    WHERE p.kind='BULK_IMPORT'
), chain(parent,line,project_id,document_id,revision_id,job_id,status,attempt_count) AS (
    SELECT l.parent,l.line,l.project_id,l.document_id,l.revision_id,j.id,j.status,1
    FROM lines l JOIN core.job j ON j.project_id=l.project_id AND j.id=l.child_job_id
        AND j.kind='DOCUMENT_PARSE'
    UNION ALL
    SELECT c.parent,c.line,c.project_id,c.document_id,c.revision_id,j.id,j.status,c.attempt_count+1
    FROM chain c JOIN core.job j ON j.project_id=c.project_id AND j.kind='DOCUMENT_PARSE'
        AND j.idempotency_key='retry:'||c.job_id::text
        AND j.input->>'document_id'=c.document_id::text
        AND j.input->>'revision_id'=c.revision_id::text
) CYCLE job_id SET repeated USING visited,
last_attempt AS (
    SELECT DISTINCT ON (parent,line) parent,line,status
      FROM chain WHERE NOT repeated ORDER BY parent,line,attempt_count DESC
), totals AS (
    SELECT l.parent,
           count(*) FILTER (WHERE l.status='SKIPPED') AS skipped,
           count(*) FILTER (WHERE l.status='QUEUED' AND a.status='SUCCEEDED') AS parsed,
           count(*) FILTER (WHERE l.status='QUEUED' AND a.status IN ('PENDING','QUEUED','RUNNING','WAITING_APPROVAL')) AS processing,
           count(*) FILTER (WHERE l.status='FAILED' OR (l.status='QUEUED' AND
               (a.status IS NULL OR a.status IN ('FAILED','CANCELLED','TIMEOUT','SUCCEEDED_WITH_ERRORS')))) AS failed
      FROM lines l LEFT JOIN last_attempt a ON a.parent=l.parent AND a.line=l.line
     GROUP BY l.parent
)
SELECT j.*,n.unresolved_count,d.title,retry.id AS retry_job_id,
       COALESCE(d.id IS NOT NULL AND r.status IN ('CURRENT','PENDING') AND pr.parse_epoch=r.parse_epoch,false) AS retryable,
       COALESCE(totals.skipped,0) AS skipped, COALESCE(totals.parsed,0) AS parsed,
       COALESCE(totals.processing,0) AS processing, COALESCE(totals.failed,0) AS failed
  FROM (SELECT count(*) AS unresolved_count FROM issues) n
  LEFT JOIN page j ON true
  LEFT JOIN totals ON totals.parent=j.id
  LEFT JOIN corpus.document d ON d.project_id=j.project_id AND d.deleted_at IS NULL AND
       d.id=CASE WHEN (j.input->>'document_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (j.input->>'document_id')::uuid END
  LEFT JOIN corpus.document_revision r ON r.document_id=d.id AND
       r.id=CASE WHEN (j.input->>'revision_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (j.input->>'revision_id')::uuid END
  LEFT JOIN corpus.parse_run pr ON pr.revision_id=r.id AND
       pr.id=CASE WHEN (j.input->>'parse_run_id') ~ '^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$' THEN (j.input->>'parse_run_id')::uuid END
  LEFT JOIN core.job retry ON retry.project_id=j.project_id AND retry.idempotency_key='retry:'||j.id::text
       AND retry.kind='DOCUMENT_PARSE' AND retry.input->>'revision_id'=j.input->>'revision_id'
       AND retry.input->>'document_id'=j.input->>'document_id'
 ORDER BY j.created_at DESC,j.id DESC

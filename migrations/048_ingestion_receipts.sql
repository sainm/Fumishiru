-- Registration and its parse job are committed in the same project transaction.
CREATE TABLE corpus.ingest_receipt (
  project_id uuid NOT NULL REFERENCES core.project(id),
  upload_key text NOT NULL,
  request_digest bytea NOT NULL,
  document_id uuid NOT NULL REFERENCES corpus.document(id) ON DELETE CASCADE,
  job_id uuid NOT NULL REFERENCES core.job(id),
  response jsonb NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, upload_key)
);
ALTER TABLE corpus.ingest_receipt ENABLE ROW LEVEL SECURITY;
CREATE POLICY ingest_receipt_scope ON corpus.ingest_receipt FOR ALL
  USING (project_id = core.current_project()) WITH CHECK (project_id = core.current_project());
CREATE INDEX job_project_receipts ON core.job (project_id, created_at DESC, id DESC);

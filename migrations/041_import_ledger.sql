-- The BULK_IMPORT job is the batch identity. Children and line decisions commit together.
CREATE TABLE corpus.import_source (
  project_id uuid NOT NULL,
  source_id text NOT NULL,
  document_id uuid NOT NULL REFERENCES corpus.document(id) ON DELETE CASCADE,
  PRIMARY KEY (project_id, source_id),
  UNIQUE (project_id, document_id)
);
CREATE TABLE corpus.import_line (
  project_id uuid NOT NULL,
  job_id uuid NOT NULL REFERENCES core.job(id) ON DELETE CASCADE,
  line integer NOT NULL CHECK (line > 0),
  status text NOT NULL CHECK (status IN ('QUEUED','SKIPPED','FAILED')),
  document_id uuid,
  revision_id uuid,
  child_job_id uuid REFERENCES core.job(id) ON DELETE SET NULL,
  error jsonb,
  PRIMARY KEY (project_id, job_id, line),
  CHECK ((status = 'FAILED') = (error IS NOT NULL))
);
ALTER TABLE corpus.import_source ENABLE ROW LEVEL SECURITY;
CREATE POLICY import_source_scope ON corpus.import_source FOR ALL
  USING (project_id = core.current_project()) WITH CHECK (project_id = core.current_project());
ALTER TABLE corpus.import_line ENABLE ROW LEVEL SECURITY;
CREATE POLICY import_line_scope ON corpus.import_line FOR ALL
  USING (project_id = core.current_project()) WITH CHECK (project_id = core.current_project());

ALTER TABLE corpus.index_build ADD COLUMN target_chunks bigint;

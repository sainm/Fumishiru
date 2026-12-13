-- 解析途中は検索・Graph に公開しない。旧世代は同一版の再解析中も残す。
ALTER TABLE corpus.document_revision DROP CONSTRAINT document_revision_status_check;
ALTER TABLE corpus.document_revision ADD CONSTRAINT document_revision_status_check
  CHECK (status IN ('CURRENT','PENDING','SUPERSEDED','FAILED'));
CREATE UNIQUE INDEX document_one_pending ON corpus.document_revision (document_id)
  WHERE status = 'PENDING';
ALTER TABLE corpus.document_revision ADD COLUMN active_parse_id uuid;
CREATE TABLE corpus.parse_stage (
  project_id uuid NOT NULL,
  parse_run_id uuid NOT NULL REFERENCES corpus.parse_run(id) ON DELETE CASCADE,
  page integer NOT NULL CHECK (page > 0),
  payload jsonb NOT NULL,
  PRIMARY KEY (parse_run_id, page)
);
ALTER TABLE corpus.parse_stage ENABLE ROW LEVEL SECURITY;
CREATE POLICY parse_stage_scope ON corpus.parse_stage FOR ALL
  USING (project_id = core.current_project())
  WITH CHECK (project_id = core.current_project());

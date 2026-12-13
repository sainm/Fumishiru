-- 増分取込で実体の追加を省略した場合も、受け付けた版ラベルは別内容に再利用しない。
CREATE TABLE corpus.import_revision_alias (
  project_id uuid NOT NULL,
  document_id uuid NOT NULL REFERENCES corpus.document(id) ON DELETE CASCADE,
  source_id text NOT NULL,
  source_revision text NOT NULL,
  content_hash bytea NOT NULL,
  PRIMARY KEY (project_id, source_id, source_revision),
  FOREIGN KEY (document_id, content_hash)
    REFERENCES corpus.document_revision(document_id, content_hash) ON DELETE CASCADE
);
ALTER TABLE corpus.import_revision_alias ENABLE ROW LEVEL SECURITY;
CREATE POLICY import_revision_alias_scope ON corpus.import_revision_alias
  USING (project_id = core.current_project()) WITH CHECK (project_id = core.current_project());

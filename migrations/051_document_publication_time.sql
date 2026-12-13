-- Update order represents original registration or publication, not parse retries.
ALTER TABLE corpus.document ADD COLUMN updated_at timestamptz;
UPDATE corpus.document d SET updated_at = GREATEST(
  d.created_at, (SELECT r.parsed_at FROM corpus.document_revision r
                  WHERE r.id = d.current_revision_id AND r.document_id = d.id)
);
ALTER TABLE corpus.document ALTER COLUMN updated_at SET DEFAULT now();
ALTER TABLE corpus.document ALTER COLUMN updated_at SET NOT NULL;
CREATE INDEX document_project_updated_idx
  ON corpus.document (project_id, updated_at DESC, id DESC) WHERE deleted_at IS NULL;

-- Runtime support is not the same as a provider being configured. No external
-- model may be treated as the local hash encoder just because dimensions match.
CREATE VIEW corpus.eligible_embedding_model WITH (security_invoker = true) AS
SELECT id, name, revision, dim
  FROM corpus.embedding_model
 WHERE enabled AND provider = 'local' AND dim = 1024 AND distance = 'COSINE'
   AND (name, revision) IN (('local-hash-1024', '1'), ('local-hash-1024-v2', '2'));

-- One durable fence per project for optional Neo4j projection. Existing
-- projected/queued entries remain intact, and PG remains authoritative.
ALTER TABLE graph_meta.projection_state
  ADD COLUMN unprojected_generation bigint NOT NULL DEFAULT 0,
  ADD COLUMN rebuilt_generation bigint NOT NULL DEFAULT 0,
  ADD CONSTRAINT projection_generation_order
    CHECK (unprojected_generation >= rebuilt_generation AND rebuilt_generation >= 0);

-- 既存行は削除しない。文書の実体と、両端とも同じプロジェクトの
-- 有効な文書実体である辺だけを公開する。呼出元の RLS をそのまま使う。
CREATE VIEW graph_meta.kb_entity WITH (security_invoker = true) AS
  SELECT e.* FROM graph_meta.entity e
   WHERE e.deleted_at IS NULL
     AND e.entity_type IN ('Document', 'Sheet', 'Section', 'Region', 'Table')
     AND COALESCE(e.properties->>'source', '') NOT IN ('code', 'test')
     AND e.revision <> 'test';

CREATE VIEW graph_meta.kb_relationship WITH (security_invoker = true) AS
  SELECT r.* FROM graph_meta.relationship r
    JOIN graph_meta.kb_entity src ON src.id = r.src_id AND src.project_id = r.project_id
    JOIN graph_meta.kb_entity dst ON dst.id = r.dst_id AND dst.project_id = r.project_id
   WHERE r.valid_to IS NULL AND r.fact_id IS NULL;

-- scheduler の横断取得時は業務表を読めない。旧イベントは型名だけでは
-- 識別できないため、文書ノード固有の自然キーと、包含関係の両端も検査する。
CREATE FUNCTION graph_meta.is_kb_event(kind text, body jsonb) RETURNS boolean
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT COALESCE(CASE kind
      WHEN 'DocumentNodeUpserted' THEN body->>'entity_type' IN
          ('Document', 'Sheet', 'Section', 'Region', 'Table')
        AND body->>'natural_key' = body->>'entity_id'
      WHEN 'RelationshipUpserted' THEN body->>'rel_type' = 'CONTAINS'
        AND body->>'src_type' IN ('Document', 'Sheet', 'Section', 'Region', 'Table')
        AND body->>'dst_type' IN ('Document', 'Sheet', 'Section', 'Region', 'Table')
      WHEN 'ProjectionTombstone' THEN true
      WHEN 'DocumentRevisionSuperseded' THEN true
      ELSE false
    END, false)
$$;

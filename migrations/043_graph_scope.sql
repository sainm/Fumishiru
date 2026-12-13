-- 旧グローバル版は帰属不明のため履歴として保存する。公開・複製の対象は
-- 読取専用の標準版と、呼び出し側プロジェクトの版だけ。
ALTER TABLE graph_meta.ontology_version
    ADD COLUMN project_id uuid,
    ADD COLUMN is_kb_template boolean NOT NULL DEFAULT false,
    DROP CONSTRAINT ontology_version_version_key,
    ADD CONSTRAINT ontology_project_version UNIQUE (project_id, version),
    ADD CONSTRAINT ontology_template_scope CHECK
       (NOT is_kb_template OR (project_id IS NULL AND status = 'PUBLISHED'));
CREATE UNIQUE INDEX ontology_template_only ON graph_meta.ontology_version (is_kb_template)
    WHERE is_kb_template;
CREATE UNIQUE INDEX ontology_active_per_project ON graph_meta.ontology_version (project_id, status)
    WHERE project_id IS NOT NULL AND status IN ('DRAFT','PUBLISHED');

INSERT INTO graph_meta.ontology_version (id, version, status, published_at, is_kb_template)
VALUES ('00000000-0000-4000-8000-000000000143','kb-1','PUBLISHED',now(),true);
INSERT INTO graph_meta.entity_type (ontology_version_id,name,display_name_ja)
SELECT '00000000-0000-4000-8000-000000000143', name, label
FROM (VALUES ('Document','文書'),('Sheet','シート'),('Section','節'),
             ('Region','領域'),('Table','表')) AS types(name,label);
INSERT INTO graph_meta.relation_type
    (ontology_version_id,name,display_name_ja,source_types,target_types)
VALUES ('00000000-0000-4000-8000-000000000143','CONTAINS','包含',
        '{Document,Sheet,Section,Region,Table}','{Sheet,Section,Region,Table}'),
       ('00000000-0000-4000-8000-000000000143','REFERENCES','参照',
        '{Document,Section}','{Document,Section}');

ALTER TABLE graph_meta.ontology_version ENABLE ROW LEVEL SECURITY;
CREATE POLICY ontology_read ON graph_meta.ontology_version FOR SELECT
    USING (is_kb_template OR project_id = core.current_project());
CREATE POLICY ontology_write ON graph_meta.ontology_version FOR ALL
    USING (project_id = core.current_project() AND NOT is_kb_template)
    WITH CHECK (project_id = core.current_project() AND NOT is_kb_template);

DO $$
DECLARE tbl text;
BEGIN
  FOREACH tbl IN ARRAY ARRAY['entity_type','relation_type'] LOOP
    EXECUTE format('ALTER TABLE graph_meta.%I ENABLE ROW LEVEL SECURITY', tbl);
    EXECUTE format('CREATE POLICY types_read ON graph_meta.%I FOR SELECT
      USING (EXISTS (SELECT 1 FROM graph_meta.ontology_version v
                     WHERE v.id = ontology_version_id AND
                       (v.is_kb_template OR v.project_id = core.current_project())))', tbl);
    -- FOR ALL の USING は WITH CHECK 省略時に書き込み後の検査にも使われる。
    EXECUTE format('CREATE POLICY types_draft ON graph_meta.%I FOR ALL
      USING (EXISTS (SELECT 1 FROM graph_meta.ontology_version v
                     WHERE v.id = ontology_version_id AND v.status = ''DRAFT''
                       AND v.project_id = core.current_project()))', tbl);
  END LOOP;
END $$;

-- 既存の投影用見出しから本文を除く。原本・チャンク・根拠・版は変えない。
UPDATE graph_meta.entity e
SET name = left(d.title, 80) || CASE
    WHEN e.properties->'locator'->>'page' IS NOT NULL
      THEN ' / p.' || left(e.properties->'locator'->>'page', 12)
    WHEN e.properties->'locator'->>'sheet' IS NOT NULL
      THEN ' / ' || left(e.properties->'locator'->>'sheet', 60)
        || coalesce('!' || left(e.properties->'locator'->>'range', 20), '')
    WHEN e.entity_type = 'Document' THEN ''
    ELSE ' / ' || e.entity_type || ' ' || left(e.id::text, 8) END
FROM corpus.document d
WHERE e.project_id=d.project_id AND e.properties->>'document_id'=d.id::text
  AND e.entity_type IN ('Document','Sheet','Section','Region','Table')
  AND coalesce(e.properties->>'source','') NOT IN ('code','test');
UPDATE core.outbox_event o SET payload=jsonb_set(o.payload,'{name}',to_jsonb(e.name))
FROM graph_meta.entity e
WHERE o.event_type='DocumentNodeUpserted' AND e.id=o.aggregate_id
  AND o.payload->>'project_id'=e.project_id::text
  AND graph_meta.is_kb_event(o.event_type,o.payload) AND e.properties ? 'document_id'
  AND o.payload->>'name' IS DISTINCT FROM e.name;

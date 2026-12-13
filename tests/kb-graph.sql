-- 使い捨て DB に migration 040 と roles.sql を適用後、管理者で実行する。
-- 旧データは保持するが、グラフ表示・再投影には含めない。
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL app.project_id = 'f1050000-0000-4000-8000-000000000001';
INSERT INTO graph_meta.entity
    (id, project_id, entity_type, natural_key, name, properties, ontology_version,
     revision, resolution, first_seen_rev, last_seen_rev)
SELECT gen_random_uuid(), core.current_project(), kind, k, k, props::jsonb,
       'v1', rev, 'RESOLVED', rev, rev
FROM (VALUES ('Document','doc','{}','rev'), ('Section','section','{}','rev'),
             ('Table','old-table','{"source":"code"}','rev'),
             ('TestCase','old-check','{}','test')) AS fixture(kind,k,props,rev);
INSERT INTO graph_meta.entity
    (project_id, entity_type, natural_key, name, ontology_version,
     revision, resolution, first_seen_rev, last_seen_rev)
VALUES ('f1050000-0000-4000-8000-000000000002','Document','other','other','v1',
        'rev','RESOLVED','rev','rev');
INSERT INTO graph_meta.relationship
    (project_id,src_id,dst_id,rel_type,resolution,confidence,revision)
SELECT src.project_id, src.id, dst.id, 'CONTAINS', 'RESOLVED', 1, 'rev'
  FROM graph_meta.entity src JOIN graph_meta.entity dst
    ON dst.project_id = src.project_id AND src.id <> dst.id
 WHERE src.project_id = core.current_project() AND src.natural_key = 'doc';
SET LOCAL ROLE systivra_app;
DO $$
BEGIN
  IF (SELECT count(*) FROM graph_meta.entity) <> 4
    OR (SELECT count(*) FROM graph_meta.kb_entity) <> 2
    OR (SELECT count(*) FROM graph_meta.kb_relationship) <> 1 THEN
    RAISE EXCEPTION 'scope or archival isolation failed';
  END IF;
  IF NOT graph_meta.is_kb_event('DocumentNodeUpserted',
       '{"entity_type":"Section","entity_id":"a","natural_key":"a"}')
    OR NOT graph_meta.is_kb_event('RelationshipUpserted',
       '{"rel_type":"CONTAINS","src_type":"Document","dst_type":"Section"}')
    OR graph_meta.is_kb_event('DocumentNodeUpserted',
       '{"entity_type":"Table","entity_id":"b","natural_key":"old_table"}')
    OR graph_meta.is_kb_event('RelationshipUpserted',
       '{"rel_type":"CONTAINS","src_type":"Class","dst_type":"Method"}')
    OR graph_meta.is_kb_event('EntityUpserted', '{}') THEN
    RAISE EXCEPTION 'outbox scope failed';
  END IF;
END $$;
ROLLBACK;

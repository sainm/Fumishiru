-- 全 migration と roles.sql の適用後、使い捨て DB 上で管理者が実行する。
\set ON_ERROR_STOP on
BEGIN;
SET LOCAL ROLE systivra_app;
SET LOCAL app.project_id = '65000000-0000-4000-8000-000000000001';
DO $$
DECLARE
    pid uuid;
    draft uuid;
    src uuid;
    label text;
BEGIN
    SELECT id INTO STRICT src FROM graph_meta.ontology_version WHERE is_kb_template;
    IF (SELECT count(*) FROM graph_meta.entity_type WHERE ontology_version_id=src) <> 5
       OR (SELECT count(*) FROM graph_meta.relation_type WHERE ontology_version_id=src) <> 2
       OR EXISTS(SELECT FROM graph_meta.ontology_version WHERE project_id IS NULL AND NOT is_kb_template)
    THEN RAISE EXCEPTION 'active KB template not isolated'; END IF;
    FOR i IN 1..2 LOOP
        pid := ('65000000-0000-4000-8000-00000000000'||i)::uuid;
        PERFORM set_config('app.project_id',pid::text,true);
        IF EXISTS(SELECT FROM graph_meta.ontology_version WHERE NOT is_kb_template)
        THEN RAISE EXCEPTION 'different project draft visible'; END IF;
        INSERT INTO graph_meta.ontology_version(project_id,version,status,based_on)
        VALUES(pid,'same-release','DRAFT',src) RETURNING id INTO draft;
        INSERT INTO graph_meta.entity_type(ontology_version_id,name,display_name_ja)
        SELECT draft,name,display_name_ja FROM graph_meta.entity_type WHERE ontology_version_id=src;
        INSERT INTO graph_meta.entity_type(ontology_version_id,name,display_name_ja)
        VALUES(draft,'LocalTerm','用語'||i);
    END LOOP;
    FOR i IN 1..2 LOOP
        pid := ('65000000-0000-4000-8000-00000000000'||i)::uuid;
        PERFORM set_config('app.project_id',pid::text,true);
        SELECT display_name_ja INTO STRICT label FROM graph_meta.entity_type WHERE name='LocalTerm';
        IF label <> '用語'||i THEN RAISE EXCEPTION 'wrong definition'; END IF;
        UPDATE graph_meta.ontology_version SET status='PUBLISHED', published_at=now()
        WHERE project_id=pid AND status='DRAFT' RETURNING id INTO STRICT draft;
        IF (SELECT count(*) FROM graph_meta.ontology_version WHERE status='PUBLISHED') <> 2
        THEN RAISE EXCEPTION 'expected project and standard template'; END IF;
    END LOOP;
END $$;
ROLLBACK;

-- API / worker / Compose 共通の互換性判定。実行者と判定結果を 1 行返す。
-- タイムアウト・権限エラー・未定義オブジェクト・NULL はいずれも起動不可。
SELECT current_user::text, COALESCE(
    current_setting('server_version_num')::int / 10000 = 16
    AND (SELECT count(*) FROM pg_extension WHERE extname IN ('vector','pg_trgm')) = 2
    AND to_regprocedure('graph_meta.is_kb_event(text,jsonb)') IS NOT NULL
    AND has_column_privilege('corpus.document_revision', 'active_parse_id', 'UPDATE')
    -- 052: 各表の読取・書込の両方にスコープが必要。単なるポリシー総数では判定しない。
    AND (SELECT count(*) = 3
           FROM pg_class c JOIN pg_policy p ON p.polrelid = c.oid
          WHERE c.relnamespace = 'corpus'::regnamespace
            AND c.relname IN ('retrieval_run','retrieval_stage','chunk_relation')
            AND c.relrowsecurity AND p.polname::text = c.relname::text || '_scope'
            AND p.polcmd = '*' AND p.polqual IS NOT NULL AND p.polwithcheck IS NOT NULL)
    AND has_table_privilege('corpus.retrieval_run', 'SELECT')
    AND has_table_privilege('corpus.retrieval_stage', 'SELECT')
    AND has_table_privilege('corpus.chunk_relation', 'SELECT')
    AND has_table_privilege('corpus.parse_stage', 'SELECT')
    AND has_table_privilege('corpus.import_line', 'SELECT')
    AND has_table_privilege('corpus.import_source', 'SELECT')
    AND has_table_privilege('corpus.import_revision_alias', 'SELECT')
    AND has_column_privilege('corpus.document', 'updated_at', 'UPDATE')
    AND has_column_privilege('corpus.index_build', 'target_chunks', 'SELECT')
    AND has_column_privilege('corpus.document_revision', 'parse_epoch', 'SELECT')
    AND has_column_privilege('corpus.parse_run', 'parse_epoch', 'SELECT')
    AND has_column_privilege('graph_meta.ontology_version', 'project_id', 'SELECT')
    AND has_column_privilege('graph_meta.ontology_version', 'is_kb_template', 'SELECT')
    AND has_table_privilege('corpus.eligible_embedding_model', 'SELECT')
    AND has_column_privilege('graph_meta.projection_state', 'rebuilt_generation', 'UPDATE')
    AND has_column_privilege('graph_meta.projection_state', 'unprojected_generation', 'UPDATE')
    AND has_table_privilege('graph_meta.kb_entity', 'SELECT')
    AND has_table_privilege('graph_meta.kb_relationship', 'SELECT')
    AND has_table_privilege('graph_meta.entity', 'SELECT')
    AND has_table_privilege('graph_meta.relationship', 'SELECT')
    AND has_table_privilege('core.job', 'SELECT')
    AND CASE current_user
        WHEN 'systivra_app' THEN
            has_column_privilege('core.app_user', 'scim_version', 'UPDATE')
            AND has_column_privilege('core.app_user', 'scim_deleted_at', 'SELECT')
            AND has_column_privilege('core.app_user', 'scim_deleted_at', 'UPDATE')
            AND has_table_privilege('core.external_identity', 'DELETE')
            AND has_table_privilege('core.external_group_member', 'DELETE')
            AND has_column_privilege('core.external_group', 'scim_version', 'UPDATE')
            AND has_table_privilege('core.session', 'INSERT')
            AND has_table_privilege('core.oidc_logout_receipt', 'INSERT')
            AND has_table_privilege('core.oidc_logout_receipt', 'SELECT')
            AND NOT has_table_privilege('core.oidc_logout_receipt', 'DELETE,UPDATE,TRUNCATE')
            AND has_table_privilege('corpus.ingest_receipt', 'SELECT')
            AND has_table_privilege('corpus.ingest_receipt', 'INSERT')
            AND has_table_privilege('core.job', 'INSERT')
            AND NOT has_table_privilege('core.job', 'UPDATE')
        WHEN 'systivra_scheduler' THEN
            has_table_privilege('core.job', 'UPDATE')
            AND has_table_privilege('core.oidc_logout_receipt', 'DELETE')
            AND has_table_privilege('core.oidc_logout_receipt', 'SELECT')
            AND has_table_privilege('corpus.parse_stage', 'INSERT')
            AND has_table_privilege('corpus.import_line', 'INSERT')
            AND has_table_privilege('corpus.import_source', 'INSERT')
            AND has_table_privilege('corpus.import_revision_alias', 'INSERT')
            AND has_table_privilege('corpus.parse_stage', 'DELETE')
            AND has_table_privilege('core.audit_delivery_receipt', 'INSERT')
            AND EXISTS (SELECT FROM pg_policies WHERE schemaname='core' AND tablename='job'
                    AND policyname='scheduler_scope' AND current_user = ANY(roles))
        ELSE false
    END, false);

-- 自動同期は対象プロジェクトが一意に定まる場合に限る。
-- 既存の呼び出し名と ACL は維持し、候補が複数なら先頭を選ばず NULL にする。
CREATE OR REPLACE FUNCTION core.first_project() RETURNS uuid
  LANGUAGE sql STABLE SECURITY DEFINER
  SET search_path = pg_catalog
  AS $$
    SELECT CASE WHEN count(*) = 1 THEN (array_agg(id))[1] END
    FROM (SELECT id FROM core.project WHERE deleted_at IS NULL LIMIT 2) AS candidates
  $$;

-- ユーザー属性とグループ（メンバー集合を含む）の楽観ロック。
ALTER TABLE core.app_user ADD COLUMN scim_version bigint NOT NULL DEFAULT 1;
ALTER TABLE core.external_group ADD COLUMN scim_version bigint NOT NULL DEFAULT 1;
